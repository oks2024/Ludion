//! Chokepoints: the narrow passages of one agent class, derived from [`Clearance`].

use std::collections::VecDeque;

use crate::clearance::Clearance;
use crate::grid::{NEIGHBORS, NO_LINK, NavGrid, NodeId, OPPOSITE};
use crate::sector::{NodeKey, key_of};

const UNSET: u32 = u32::MAX;

/// One narrow passage with two ends.
#[derive(Clone, Debug, PartialEq)]
pub struct Chokepoint {
    /// The lowest key among its nodes; survives renumbering elsewhere in the grid.
    pub id: NodeKey,
    /// Its end nodes, lower key first.
    pub ends: [NodeKey; 2],
    /// The positions of `ends`.
    pub end_points: [[f32; 3]; 2],
    /// Nodes on its centre line.
    pub nodes: u32,
    /// The lowest clearance on its centre line, in metres.
    pub min_clearance: f32,
}

/// The chokepoints of a grid for agents needing `width` metres, sorted by id. Derived state: recompute it
/// in full after any grid or clearance change.
///
/// With `half = width / 2`, a node is *narrow* when its clearance is below `half`, and *medial* when no
/// node it links to is clearer by half a cell or more: that tolerates the √2 diagonal bump at junctions
/// and corridor mouths, and still rejects wall and bank slopes, which rise one cell per cell. Connected medial narrow nodes form a set (links count in either
/// direction). A *contact* is a set node linked to a node `m` outside the set, no less clear than it, from
/// which a walk of at most `ceil(half / cell_size) + 2` link steps outside the set reaches a node of
/// clearance at least `half`: the mouth onto the wide side. Connected contacts form the set's exits. A set
/// with two exits is one chokepoint; one with more is split at the junction, each exit's share (claimed
/// breadth-first from every exit) a chokepoint ending at its exit and where it meets another share. Each
/// end is the lowest node of its contact group. The clearance cap must be at least `half`, or every capped
/// node reads as wide.
///
/// ```
/// use ludion_nav::{Chokepoints, Clearance, ColumnSource, FloorSample, GridParams, NavGrid};
///
/// // Two open rooms joined by a strip 4 cells wide.
/// struct Rooms;
/// impl ColumnSource for Rooms {
///     fn column(&self, i: u32, j: u32, _c: [f32; 2], out: &mut Vec<FloorSample>) {
///         if !(14..=25).contains(&i) || (6..=9).contains(&j) {
///             out.push(FloorSample { y: 0.0, normal: [0.0, 1.0, 0.0], headroom: f32::INFINITY });
///         }
///     }
/// }
/// let params = GridParams {
///     origin: [0.0, 0.0],
///     cell_size: 1.0,
///     nx: 40,
///     nz: 16,
///     agent_height: 1.8,
///     max_step: 0.3,
///     max_slope_deg: 45.0,
/// };
/// let grid = NavGrid::build(params, &Rooms);
/// let clearance = Clearance::compute(&grid, 32);
/// let chokepoints = Chokepoints::compute(&grid, &clearance, 8.0);
/// assert_eq!(chokepoints.list().len(), 1);
/// let mid = grid.node_at([20.5, 0.0, 7.5]).unwrap();
/// assert_eq!(chokepoints.chokepoint_at(&grid, mid), Some(0));
/// // A node at the strip's edge is off the centre line, but in the chokepoint's corridor.
/// let edge = grid.node_at([20.5, 0.0, 6.5]).unwrap();
/// assert_eq!(chokepoints.chokepoint_at(&grid, edge), None);
/// assert_eq!(chokepoints.span_at(&grid, edge), Some(0));
/// ```
#[derive(Clone, Debug, PartialEq)]
pub struct Chokepoints {
    list: Vec<Chokepoint>,
    lookup: Vec<(NodeKey, u32)>,
    /// The narrow nodes off the centre lines, each with the chokepoint whose span holds it.
    corridor: Vec<(NodeKey, u32)>,
    width: f32,
    generation: u64,
    stamp: u64,
}

/// The nodes linked to `a` in either direction, ascending and deduplicated.
fn adjacent(grid: &NavGrid, a: u32, out: &mut Vec<u32>) {
    out.clear();
    out.extend(grid.raw_links(a).iter().copied().filter(|&l| l != NO_LINK));
    let (ui, uj) = grid.node_column(a);
    let p = grid.params();
    for (dir, ((di, dj), _)) in NEIGHBORS.into_iter().enumerate() {
        let (xi, xj) = (ui as i32 + di, uj as i32 + dj);
        if xi < 0 || xj < 0 || xi >= p.nx as i32 || xj >= p.nz as i32 {
            continue;
        }
        for x in grid.column_nodes(xi as u32, xj as u32) {
            if grid.raw_links(x)[OPPOSITE[dir]] == a {
                out.push(x);
            }
        }
    }
    out.sort_unstable();
    out.dedup();
}

/// Reusable bounded-walk state: the step bound, the wide threshold and a visit stamp per node.
struct Reach {
    steps: u32,
    half: f32,
    stamp: Vec<u32>,
    now: u32,
    queue: VecDeque<(u32, u32)>,
    adj: Vec<u32>,
}

impl Reach {
    /// Whether a walk of at most `steps` links from `m`, over nodes outside set `s`, reaches clearance
    /// `half`.
    fn reaches_wide(
        &mut self,
        grid: &NavGrid,
        clr: &impl Fn(u32) -> f32,
        set_of: &[u32],
        s: u32,
        m: u32,
    ) -> bool {
        self.now += 1;
        self.queue.clear();
        self.stamp[m as usize] = self.now;
        self.queue.push_back((m, 0));
        while let Some((a, d)) = self.queue.pop_front() {
            if clr(a) >= self.half {
                return true;
            }
            if d == self.steps {
                continue;
            }
            adjacent(grid, a, &mut self.adj);
            for &b in &self.adj {
                if set_of[b as usize] != s && self.stamp[b as usize] != self.now {
                    self.stamp[b as usize] = self.now;
                    self.queue.push_back((b, d + 1));
                }
            }
        }
        false
    }
}

/// Connected components of `members` (ascending) under either-direction links, each ascending, seeded in
/// ascending id.
fn components(grid: &NavGrid, members: &[u32], adj: &mut Vec<u32>) -> Vec<Vec<u32>> {
    let mut seen = vec![false; members.len()];
    let mut out = Vec::new();
    let mut stack = Vec::new();
    for k in 0..members.len() {
        if seen[k] {
            continue;
        }
        seen[k] = true;
        let mut comp = vec![members[k]];
        stack.push(members[k]);
        while let Some(a) = stack.pop() {
            adjacent(grid, a, adj);
            for &b in adj.iter() {
                if let Ok(kb) = members.binary_search(&b)
                    && !seen[kb]
                {
                    seen[kb] = true;
                    comp.push(b);
                    stack.push(b);
                }
            }
        }
        comp.sort_unstable();
        out.push(comp);
    }
    out
}

impl Chokepoints {
    /// Finds the chokepoints of `grid` for agents needing `chokepoint_width` metres, from `clearance`
    /// computed on the same grid with a cap of at least half the width.
    pub fn compute(grid: &NavGrid, clearance: &Clearance, chokepoint_width: f32) -> Chokepoints {
        let half = chokepoint_width / 2.0;
        debug_assert!(
            clearance.cap() >= half,
            "a clearance cap below half the width reads every capped node as wide"
        );
        let n = grid.node_count();
        let clr = |x: u32| clearance.get(NodeId(x));
        let steps = (half / grid.params().cell_size).ceil() as u32 + 2;

        let candidate = |a: u32| {
            let c = clr(a);
            c < half
                && grid
                    .raw_links(a)
                    .iter()
                    .all(|&l| l == NO_LINK || clr(l) - c < 0.5 * grid.params().cell_size)
        };
        let mut set_of = vec![UNSET; n];
        let mut sets: Vec<Vec<u32>> = Vec::new();
        let mut adj = Vec::new();
        let mut stack = Vec::new();
        for seed in 0..n as u32 {
            if set_of[seed as usize] != UNSET || !candidate(seed) {
                continue;
            }
            let s = sets.len() as u32;
            let mut nodes = vec![seed];
            set_of[seed as usize] = s;
            stack.push(seed);
            while let Some(a) = stack.pop() {
                adjacent(grid, a, &mut adj);
                for &b in &adj {
                    if set_of[b as usize] == UNSET && candidate(b) {
                        set_of[b as usize] = s;
                        nodes.push(b);
                        stack.push(b);
                    }
                }
            }
            nodes.sort_unstable();
            sets.push(nodes);
        }

        let mut reach = Reach {
            steps,
            half,
            stamp: vec![0; n],
            now: 0,
            queue: VecDeque::new(),
            adj: Vec::new(),
        };
        let mut found: Vec<(Chokepoint, Vec<u32>)> = Vec::new();
        for (s, nodes) in sets.iter().enumerate() {
            let s = s as u32;
            let mut contacts = Vec::new();
            for &a in nodes {
                adjacent(grid, a, &mut adj);
                let outside: Vec<u32> = adj
                    .iter()
                    .copied()
                    .filter(|&m| set_of[m as usize] != s && clr(m) >= clr(a))
                    .collect();
                if outside
                    .into_iter()
                    .any(|m| reach.reaches_wide(grid, &clr, &set_of, s, m))
                {
                    contacts.push(a);
                }
            }
            let exits = components(grid, &contacts, &mut adj);
            match exits.len() {
                0 | 1 => {}
                2 => found.push(chokepoint(
                    grid,
                    &clr,
                    nodes.clone(),
                    [exits[0][0], exits[1][0]],
                )),
                _ => split_junction(grid, &clr, nodes, &exits, &mut adj, &mut found),
            }
        }

        found.sort_by_key(|(c, _)| c.id);
        let mut lookup = Vec::new();
        for (k, (_, nodes)) in found.iter().enumerate() {
            lookup.extend(nodes.iter().map(|&a| (key_of(grid, a), k as u32)));
        }
        lookup.sort_unstable();
        let corridor = corridor(grid, &clr, half, &found, &mut adj);
        Chokepoints {
            list: found.into_iter().map(|(c, _)| c).collect(),
            lookup,
            corridor,
            width: chokepoint_width,
            generation: grid.generation(),
            stamp: grid.stamp(),
        }
    }

    /// The chokepoints, sorted by id.
    pub fn list(&self) -> &[Chokepoint] {
        &self.list
    }

    /// The index in [`list`](Chokepoints::list) of the chokepoint holding node `n`.
    pub fn chokepoint_at(&self, grid: &NavGrid, n: NodeId) -> Option<usize> {
        let key = key_of(grid, n.0);
        self.lookup
            .binary_search_by_key(&key, |&(k, _)| k)
            .ok()
            .map(|i| self.lookup[i].1 as usize)
    }

    /// The index of the chokepoint whose span holds node `n`: its centre line first, then the narrow
    /// nodes beside it (its corridor).
    pub fn span_at(&self, grid: &NavGrid, n: NodeId) -> Option<usize> {
        self.chokepoint_at(grid, n).or_else(|| {
            let key = key_of(grid, n.0);
            self.corridor
                .binary_search_by_key(&key, |&(k, _)| k)
                .ok()
                .map(|i| self.corridor[i].1 as usize)
        })
    }

    /// The agent width the chokepoints were found for, in metres.
    pub fn width(&self) -> f32 {
        self.width
    }

    /// The [`NavGrid::generation`] these chokepoints match.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// The [`NavGrid::stamp`] these chokepoints match; they are current for a grid only when both this
    /// and the generation agree.
    pub fn stamp(&self) -> u64 {
        self.stamp
    }

    /// Bytes held on the heap.
    pub fn heap_bytes(&self) -> usize {
        self.list.capacity() * size_of::<Chokepoint>()
            + self.lookup.capacity() * size_of::<(NodeKey, u32)>()
            + self.corridor.capacity() * size_of::<(NodeKey, u32)>()
    }
}

/// The corridor of every chokepoint in `found` (sorted by id): a breadth-first walk seeded with each
/// chokepoint's centre-line nodes, in chokepoint order then ascending node, over narrow nodes (clearance
/// below `half`) not yet claimed, at most `ceil(half / cell_size)` steps. The first chokepoint to reach a
/// node claims it. Returns the claimed off-centre nodes, sorted by key.
fn corridor(
    grid: &NavGrid,
    clr: &impl Fn(u32) -> f32,
    half: f32,
    found: &[(Chokepoint, Vec<u32>)],
    adj: &mut Vec<u32>,
) -> Vec<(NodeKey, u32)> {
    let steps = (half / grid.params().cell_size).ceil() as u32;
    let mut owner = vec![UNSET; grid.node_count()];
    let mut queue = VecDeque::new();
    for (k, (_, nodes)) in found.iter().enumerate() {
        let mut seeds = nodes.clone();
        seeds.sort_unstable();
        for a in seeds {
            if owner[a as usize] == UNSET {
                owner[a as usize] = k as u32;
                queue.push_back((a, 0u32));
            }
        }
    }
    let mut out = Vec::new();
    while let Some((a, d)) = queue.pop_front() {
        if d == steps {
            continue;
        }
        let k = owner[a as usize];
        adjacent(grid, a, adj);
        for &b in adj.iter() {
            if owner[b as usize] == UNSET && clr(b) < half {
                owner[b as usize] = k;
                out.push((key_of(grid, b), k));
                queue.push_back((b, d + 1));
            }
        }
    }
    out.sort_unstable();
    out
}

/// A chokepoint over `nodes` (ascending) with end nodes `ends`.
fn chokepoint(
    grid: &NavGrid,
    clr: &impl Fn(u32) -> f32,
    nodes: Vec<u32>,
    mut ends: [u32; 2],
) -> (Chokepoint, Vec<u32>) {
    ends.sort_unstable();
    let c = Chokepoint {
        id: key_of(grid, nodes[0]),
        ends: ends.map(|e| key_of(grid, e)),
        end_points: ends.map(|e| grid.node_pos(NodeId(e))),
        nodes: nodes.len() as u32,
        min_clearance: nodes.iter().map(|&a| clr(a)).fold(f32::INFINITY, f32::min),
    };
    (c, nodes)
}

/// Splits a set with three or more exits into one chokepoint per exit, claimed breadth-first from every
/// exit at once (exit order, then node id; first claim wins).
fn split_junction(
    grid: &NavGrid,
    clr: &impl Fn(u32) -> f32,
    nodes: &[u32],
    exits: &[Vec<u32>],
    adj: &mut Vec<u32>,
    found: &mut Vec<(Chokepoint, Vec<u32>)>,
) {
    let mut owner = vec![UNSET; nodes.len()];
    let mut queue = VecDeque::new();
    for (k, exit) in exits.iter().enumerate() {
        for &a in exit {
            owner[nodes.binary_search(&a).unwrap()] = k as u32;
            queue.push_back(a);
        }
    }
    while let Some(a) = queue.pop_front() {
        let k = owner[nodes.binary_search(&a).unwrap()];
        adjacent(grid, a, adj);
        for &b in adj.iter() {
            if let Ok(kb) = nodes.binary_search(&b)
                && owner[kb] == UNSET
            {
                owner[kb] = k;
                queue.push_back(b);
            }
        }
    }
    for (k, exit) in exits.iter().enumerate() {
        let piece: Vec<u32> = nodes
            .iter()
            .zip(&owner)
            .filter(|&(_, &o)| o == k as u32)
            .map(|(&a, _)| a)
            .collect();
        let junction = piece.iter().copied().find(|&a| {
            adjacent(grid, a, adj);
            adj.iter().any(|&b| {
                nodes
                    .binary_search(&b)
                    .is_ok_and(|kb| owner[kb] != k as u32 && owner[kb] != UNSET)
            })
        });
        if let Some(junction) = junction {
            found.push(chokepoint(grid, clr, piece, [exit[0], junction]));
        }
    }
}
