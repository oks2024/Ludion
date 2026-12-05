//! Chokepoints: the narrow passages of one agent class, derived from [`Clearance`].

use std::collections::VecDeque;

use crate::clearance::{Box2, Clearance, in_box};
use crate::grid::{GridChange, NEIGHBORS, NO_LINK, NavGrid, NodeId, OPPOSITE, dirty_boxes};
use crate::sector::{NodeKey, id_of, key_of};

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

/// The chokepoints of a grid for agents needing `width` metres, sorted by id. Derived state: after any
/// grid change, bring the clearance up to date and then call [`update`](Chokepoints::update).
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
    /// The grid's shape and the clearance's cap these were found on, for [`update`](Chokepoints::update).
    nx: u32,
    nz: u32,
    cap_cells: u32,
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

/// What one search for chokepoints reads: the grid, the clearance and the width.
struct Search<'a> {
    grid: &'a NavGrid,
    clearance: &'a Clearance,
    half: f32,
}

impl Search<'_> {
    fn clr(&self, x: u32) -> f32 {
        self.clearance.get(NodeId(x))
    }

    /// Narrow and medial.
    fn candidate(&self, a: u32) -> bool {
        let c = self.clr(a);
        c < self.half
            && self
                .grid
                .raw_links(a)
                .iter()
                .all(|&l| l == NO_LINK || self.clr(l) - c < 0.5 * self.grid.params().cell_size)
    }

    /// Floods the set of candidate `seed` (not yet in a set) as set `s`; its nodes, ascending.
    fn flood(&self, seed: u32, s: u32, set_of: &mut [u32], adj: &mut Vec<u32>) -> Vec<u32> {
        let mut nodes = vec![seed];
        let mut stack = vec![seed];
        set_of[seed as usize] = s;
        while let Some(a) = stack.pop() {
            adjacent(self.grid, a, adj);
            for &b in adj.iter() {
                if set_of[b as usize] == UNSET && self.candidate(b) {
                    set_of[b as usize] = s;
                    nodes.push(b);
                    stack.push(b);
                }
            }
        }
        nodes.sort_unstable();
        nodes
    }

    fn reach(&self) -> Reach {
        Reach {
            steps: self.steps(),
            half: self.half,
            stamp: vec![0; self.grid.node_count()],
            now: 0,
            queue: VecDeque::new(),
            adj: Vec::new(),
        }
    }

    /// The link steps a contact's walk may take outside its set.
    fn steps(&self) -> u32 {
        (self.half / self.grid.params().cell_size).ceil() as u32 + 2
    }

    /// The chokepoints of set `s` over `nodes`: its contacts, their exits, then one chokepoint for two
    /// exits or a junction split for more.
    fn set_chokepoints(
        &self,
        s: u32,
        nodes: &[u32],
        set_of: &[u32],
        reach: &mut Reach,
        adj: &mut Vec<u32>,
        found: &mut Vec<(Chokepoint, Vec<u32>)>,
    ) {
        let (grid, clr) = (self.grid, |x: u32| self.clr(x));
        let mut contacts = Vec::new();
        for &a in nodes {
            adjacent(grid, a, adj);
            let outside: Vec<u32> = adj
                .iter()
                .copied()
                .filter(|&m| set_of[m as usize] != s && clr(m) >= clr(a))
                .collect();
            if outside
                .into_iter()
                .any(|m| reach.reaches_wide(grid, &clr, set_of, s, m))
            {
                contacts.push(a);
            }
        }
        let exits = components(grid, &contacts, adj);
        match exits.len() {
            0 | 1 => {}
            2 => found.push(chokepoint(
                grid,
                &clr,
                nodes.to_vec(),
                [exits[0][0], exits[1][0]],
            )),
            _ => split_junction(grid, &clr, nodes, &exits, adj, found),
        }
    }

    /// The chokepoints of `found`, sorted by id, with their lookup and corridors.
    fn finish(
        &self,
        mut found: Vec<(Chokepoint, Vec<u32>)>,
        width: f32,
        adj: &mut Vec<u32>,
    ) -> Chokepoints {
        let grid = self.grid;
        found.sort_by_key(|(c, _)| c.id);
        let mut lookup = Vec::new();
        for (k, (_, nodes)) in found.iter().enumerate() {
            lookup.extend(nodes.iter().map(|&a| (key_of(grid, a), k as u32)));
        }
        lookup.sort_unstable();
        let corridor = corridor(grid, &|x: u32| self.clr(x), self.half, &found, adj);
        Chokepoints {
            list: found.into_iter().map(|(c, _)| c).collect(),
            lookup,
            corridor,
            width,
            nx: grid.params().nx,
            nz: grid.params().nz,
            cap_cells: self.clearance.cap_cells(),
            generation: grid.generation(),
            stamp: grid.stamp(),
        }
    }
}

impl Chokepoints {
    /// Finds the chokepoints of `grid` for agents needing `chokepoint_width` metres, from `clearance`
    /// computed on the same grid with a cap of at least half the width.
    pub fn compute(grid: &NavGrid, clearance: &Clearance, chokepoint_width: f32) -> Chokepoints {
        let search = Search {
            grid,
            clearance,
            half: chokepoint_width / 2.0,
        };
        debug_assert!(
            clearance.cap() >= search.half,
            "a clearance cap below half the width reads every capped node as wide"
        );
        let n = grid.node_count();
        let mut set_of = vec![UNSET; n];
        let mut sets: Vec<Vec<u32>> = Vec::new();
        let mut adj = Vec::new();
        for seed in 0..n as u32 {
            if set_of[seed as usize] == UNSET && search.candidate(seed) {
                sets.push(search.flood(seed, sets.len() as u32, &mut set_of, &mut adj));
            }
        }
        let mut reach = search.reach();
        let mut found = Vec::new();
        for (s, nodes) in sets.iter().enumerate() {
            search.set_chokepoints(s as u32, nodes, &set_of, &mut reach, &mut adj, &mut found);
        }
        search.finish(found, chokepoint_width, &mut adj)
    }

    /// Brings the chokepoints up to date with `grid` and `clearance` after any run of
    /// [`NavGrid::rebuild_region`] and [`NavGrid::set_overlay`] calls; equals
    /// [`compute`](Chokepoints::compute) at the same width, ids, order, lookup and corridors included.
    /// Bring `clearance` up to date first ([`Clearance::update`]). Only the sets within reach of the
    /// changed cells are found again; every other chokepoint is kept. Returns whether that partial path
    /// ran. A clearance not current with `grid`, a clearance of another cap, a grid of another shape,
    /// any other grid, or more changes than the grid keeps a log of, is computed afresh (`false`). Up-to-
    /// date chokepoints are left as they are (`false`).
    pub fn update(&mut self, grid: &NavGrid, clearance: &Clearance) -> bool {
        if self.generation == grid.generation() && self.stamp == grid.stamp() {
            return false;
        }
        let p = grid.params();
        let current =
            clearance.generation() == grid.generation() && clearance.stamp() == grid.stamp();
        let changes: Option<Vec<&GridChange>> = grid
            .changes_since(self.generation, self.stamp)
            .map(Iterator::collect);
        let Some(changes) = changes.filter(|_| {
            current
                && p.nx == self.nx
                && p.nz == self.nz
                && clearance.cap_cells() == self.cap_cells
                && p.nx > 0
                && p.nz > 0
        }) else {
            *self = Chokepoints::compute(grid, clearance, self.width);
            return false;
        };
        let search = Search {
            grid,
            clearance,
            half: self.width / 2.0,
        };
        // Clearance moves within `cap_cells + 2` cells of a change and candidacy reads one link further;
        // a set with no node another `steps + 3` cells out walks, and so contacts, as before.
        let by = clearance
            .cap_cells()
            .saturating_add(search.steps())
            .saturating_add(6);
        let grow = |r: [u32; 2], n: u32| {
            [
                r[0].saturating_sub(by).min(n - 1),
                r[1].saturating_add(by).min(n - 1),
            ]
        };
        let region: Vec<Box2> = dirty_boxes(&changes)
            .iter()
            .map(|(min, max)| (grow([min[0], max[0]], p.nx), grow([min[1], max[1]], p.nz)))
            .collect();
        let in_region = |cell: (u32, u32)| region.iter().any(|&b| in_box(b, cell));

        let mut set_of = vec![UNSET; grid.node_count()];
        let mut sets: Vec<Vec<u32>> = Vec::new();
        let mut adj = Vec::new();
        for &([i0, i1], [j0, j1]) in &region {
            for j in j0..=j1 {
                for i in i0..=i1 {
                    for seed in grid.column_nodes(i, j) {
                        if set_of[seed as usize] == UNSET && search.candidate(seed) {
                            sets.push(search.flood(seed, sets.len() as u32, &mut set_of, &mut adj));
                        }
                    }
                }
            }
        }
        let mut reach = search.reach();
        let mut found = Vec::new();
        for (s, nodes) in sets.iter().enumerate() {
            search.set_chokepoints(s as u32, nodes, &set_of, &mut reach, &mut adj, &mut found);
        }

        // Keep every old chokepoint with no node in the region or in a set found again; outside the
        // region its columns are unchanged, so its keys still name its nodes.
        let mut old_nodes: Vec<Vec<NodeKey>> = vec![Vec::new(); self.list.len()];
        for &(key, k) in &self.lookup {
            old_nodes[k as usize].push(key);
        }
        for (old, keys) in std::mem::take(&mut self.list).into_iter().zip(old_nodes) {
            let column = |key: NodeKey| (key.cell % p.nx, key.cell / p.nx);
            if keys.iter().any(|&key| in_region(column(key))) {
                continue;
            }
            let nodes: Vec<u32> = keys.iter().map(|&key| id_of(grid, key)).collect();
            if nodes.iter().any(|&a| set_of[a as usize] != UNSET) {
                continue;
            }
            found.push((old, nodes));
        }
        *self = search.finish(found, self.width, &mut adj);
        true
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

    /// The keys of every node in a span — centre lines, then corridors — each list ascending.
    pub fn span_keys(&self) -> impl Iterator<Item = NodeKey> + '_ {
        self.lookup.iter().chain(&self.corridor).map(|&(k, _)| k)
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
