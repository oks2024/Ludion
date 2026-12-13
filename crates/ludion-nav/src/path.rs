//! Point-to-point A* over a [`NavGrid`], plus the line-of-walk test and string pulling that turn a node
//! path into a few waypoints.

use core::cmp::{Ordering, Reverse};
use core::f32::consts::SQRT_2;
use std::collections::BinaryHeap;

use ludion_core::math::sqrt;

use crate::clearance::Clearance;
use crate::field::FlowField;
use crate::grid::{NEIGHBORS, NO_LINK, NavGrid, NodeId};
use crate::links::NavLinks;

/// How a [`find_path`] search ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathStatus {
    /// The path reaches the goal node.
    Complete,
    /// The goal was not reached; the path ends at the expanded node nearest to it.
    Partial,
    /// No path, and none was asked for (or the search saw no node at all).
    Unreachable,
}

/// Limits for one [`find_path`] search.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PathOptions {
    /// No node whose path cost exceeds this is expanded.
    pub max_cost: f32,
    /// Stop after this many node expansions.
    pub max_expanded: u32,
    /// Return the closest reached node's path instead of [`PathStatus::Unreachable`].
    pub partial: bool,
}

impl Default for PathOptions {
    fn default() -> Self {
        PathOptions {
            max_cost: f32::INFINITY,
            max_expanded: 20_000,
            partial: true,
        }
    }
}

/// The outcome of [`find_path`].
#[derive(Clone, Debug, PartialEq)]
pub struct PathResult {
    /// How the search ended.
    pub status: PathStatus,
    /// Path cost along the links; infinite when [`PathStatus::Unreachable`].
    pub cost: f32,
    /// The node path from start to end, both included; empty when unreachable.
    pub nodes: Vec<NodeId>,
    /// Nodes expanded by the search.
    pub expanded: u32,
    /// `(i, tag)` for each off-mesh link the path crosses: `nodes[i]` to `nodes[i + 1]` is link `tag`;
    /// ascending `i`. Empty for [`find_path`].
    pub links: Vec<(u32, u32)>,
}

/// An open-set entry ordered by `(f, node, g)` so pop order is fully pinned.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Open {
    pub(crate) f: f32,
    pub(crate) g: f32,
    pub(crate) node: u32,
}
impl Eq for Open {}
impl Ord for Open {
    fn cmp(&self, other: &Self) -> Ordering {
        self.f
            .total_cmp(&other.f)
            .then(self.node.cmp(&other.node))
            .then(self.g.total_cmp(&other.g))
    }
}
impl PartialOrd for Open {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Octile distance between two nodes' columns; never exceeds the cost of any link path between them.
pub(crate) fn octile(grid: &NavGrid, a: u32, b: u32) -> f32 {
    octile_cols(
        grid.node_column(a),
        grid.node_column(b),
        grid.params().cell_size,
    )
}

/// [`octile`] between two `(i, j)` columns.
pub(crate) fn octile_cols((ai, aj): (u32, u32), (bi, bj): (u32, u32), cell_size: f32) -> f32 {
    let dx = ai.abs_diff(bi) as f32;
    let dz = aj.abs_diff(bj) as f32;
    let (hi, lo) = if dx > dz { (dx, dz) } else { (dz, dx) };
    (hi + (SQRT_2 - 1.0) * lo) * cell_size
}

/// Horizontal distance between two nodes' column centres; admissible when off-mesh links cost at least the
/// distance between their ends.
fn column_dist(grid: &NavGrid, a: u32, b: u32) -> f32 {
    let ((ai, aj), (bi, bj)) = (grid.node_column(a), grid.node_column(b));
    let dx = ai.abs_diff(bi) as f32;
    let dz = aj.abs_diff(bj) as f32;
    sqrt(dx * dx + dz * dz) * grid.params().cell_size
}

/// A* from `from` to `to` over the links an agent walks. Out-of-range ids are [`PathStatus::Unreachable`].
///
/// ```
/// use ludion_nav::{ColumnSource, FloorSample, GridParams, NavGrid, PathOptions, PathStatus, find_path};
///
/// struct Flat;
/// impl ColumnSource for Flat {
///     fn column(&self, _i: u32, _j: u32, _c: [f32; 2], out: &mut Vec<FloorSample>) {
///         out.push(FloorSample { y: 0.0, normal: [0.0, 1.0, 0.0], headroom: f32::INFINITY });
///     }
/// }
/// let params = GridParams {
///     origin: [0.0, 0.0],
///     cell_size: 1.0,
///     nx: 4,
///     nz: 1,
///     agent_height: 1.8,
///     max_step: 0.3,
///     max_slope_deg: 45.0,
/// };
/// let grid = NavGrid::build(params, &Flat);
/// let a = grid.node_at([0.5, 0.0, 0.5]).unwrap();
/// let b = grid.node_at([3.5, 0.0, 0.5]).unwrap();
/// let path = find_path(&grid, a, b, &PathOptions::default());
/// assert_eq!(path.status, PathStatus::Complete);
/// assert_eq!(path.cost, 3.0);
/// ```
pub fn find_path(grid: &NavGrid, from: NodeId, to: NodeId, opts: &PathOptions) -> PathResult {
    find_path_linked(grid, &NavLinks::default(), from, to, opts)
}

/// [`find_path`] that also crosses the off-mesh edges of `links` (grid steps are relaxed first, then the
/// node's link edges in table order). With an empty table the result equals [`find_path`]'s.
///
/// ```
/// use ludion_nav::{
///     ColumnSource, FloorSample, GridParams, NavGrid, NavLinks, OffMeshLink, PathOptions, PathStatus,
///     find_path_linked,
/// };
///
/// struct Flat;
/// impl ColumnSource for Flat {
///     fn column(&self, i: u32, _j: u32, _c: [f32; 2], out: &mut Vec<FloorSample>) {
///         // A wall of no floor at column 2 splits the strip.
///         if i != 2 {
///             out.push(FloorSample { y: 0.0, normal: [0.0, 1.0, 0.0], headroom: f32::INFINITY });
///         }
///     }
/// }
/// let params = GridParams {
///     origin: [0.0, 0.0],
///     cell_size: 1.0,
///     nx: 5,
///     nz: 1,
///     agent_height: 1.8,
///     max_step: 0.3,
///     max_slope_deg: 45.0,
/// };
/// let grid = NavGrid::build(params, &Flat);
/// let a = grid.node_at([1.5, 0.0, 0.5]).unwrap();
/// let b = grid.node_at([3.5, 0.0, 0.5]).unwrap();
/// let opts = PathOptions { partial: false, ..PathOptions::default() };
/// assert_eq!(find_path_linked(&grid, &NavLinks::default(), a, b, &opts).status, PathStatus::Unreachable);
/// let links = NavLinks::new(vec![OffMeshLink { from: a, to: b, cost: 4.0, bidirectional: false, tag: 0 }]);
/// let path = find_path_linked(&grid, &links, a, b, &opts);
/// assert_eq!((path.status, path.cost, path.links), (PathStatus::Complete, 4.0, vec![(0, 0)]));
/// ```
pub fn find_path_linked(
    grid: &NavGrid,
    links: &NavLinks,
    from: NodeId,
    to: NodeId,
    opts: &PathOptions,
) -> PathResult {
    find_path_linked_with(grid, links, from, to, opts, &mut PathScratch::default())
}

/// The arrays of [`find_path_linked_with`], kept between searches so a warm search does not allocate. Each
/// node's entries count only when stamped with the current search's epoch, so a search touches only the
/// nodes it visits.
#[derive(Debug, Default)]
pub struct PathScratch {
    stamp: Vec<u32>,
    epoch: u32,
    g: Vec<f32>,
    parent: Vec<u32>,
    via: Vec<u32>,
    heap: BinaryHeap<Reverse<Open>>,
}

impl PathScratch {
    /// Starts a search over `n` nodes: grows the arrays if needed and invalidates every entry.
    fn begin(&mut self, n: usize) {
        if self.stamp.len() < n {
            self.stamp.resize(n, 0);
            self.g.resize(n, f32::INFINITY);
            self.parent.resize(n, NO_LINK);
            self.via.resize(n, NO_LINK);
        }
        self.epoch = self.epoch.wrapping_add(1);
        if self.epoch == 0 {
            self.stamp.fill(0);
            self.epoch = 1;
        }
        self.heap.clear();
    }

    fn g(&self, i: u32) -> f32 {
        let i = i as usize;
        if self.stamp[i] == self.epoch {
            self.g[i]
        } else {
            f32::INFINITY
        }
    }

    fn parent(&self, i: u32) -> u32 {
        let i = i as usize;
        if self.stamp[i] == self.epoch {
            self.parent[i]
        } else {
            NO_LINK
        }
    }

    fn via(&self, i: u32) -> u32 {
        let i = i as usize;
        if self.stamp[i] == self.epoch {
            self.via[i]
        } else {
            NO_LINK
        }
    }

    fn set(&mut self, i: u32, g: f32, parent: u32, via: u32) {
        let i = i as usize;
        self.stamp[i] = self.epoch;
        self.g[i] = g;
        self.parent[i] = parent;
        self.via[i] = via;
    }

    #[cfg(test)]
    fn with_epoch(epoch: u32) -> PathScratch {
        PathScratch {
            epoch,
            ..PathScratch::default()
        }
    }
}

/// [`find_path_linked`] reusing `scratch`'s arrays; the result is identical whatever `scratch` held before.
pub fn find_path_linked_with(
    grid: &NavGrid,
    links: &NavLinks,
    from: NodeId,
    to: NodeId,
    opts: &PathOptions,
    scratch: &mut PathScratch,
) -> PathResult {
    let h_of = |a: u32, b: u32| {
        if links.is_empty() {
            octile(grid, a, b)
        } else {
            column_dist(grid, a, b)
        }
    };
    let n = grid.node_count();
    let unreachable = |expanded| PathResult {
        status: PathStatus::Unreachable,
        cost: f32::INFINITY,
        nodes: Vec::new(),
        expanded,
        links: Vec::new(),
    };
    if from.0 as usize >= n || to.0 as usize >= n {
        return unreachable(0);
    }
    if from == to {
        return PathResult {
            status: PathStatus::Complete,
            cost: 0.0,
            nodes: vec![from],
            expanded: 0,
            links: Vec::new(),
        };
    }

    let s = scratch;
    s.begin(n);
    s.set(from.0, 0.0, NO_LINK, NO_LINK);
    s.heap.push(Reverse(Open {
        f: h_of(from.0, to.0),
        g: 0.0,
        node: from.0,
    }));
    let mut expanded = 0u32;
    // (heuristic to goal, g, node) of the best expanded node so far.
    let mut best = (f32::INFINITY, f32::INFINITY, from.0);
    let mut reached = false;
    while let Some(Reverse(open)) = s.heap.pop() {
        if open.g > s.g(open.node) {
            continue;
        }
        if open.node == to.0 {
            reached = true;
            break;
        }
        if expanded >= opts.max_expanded {
            break;
        }
        expanded += 1;
        let h = h_of(open.node, to.0);
        if (h, open.g, open.node)
            .partial_cmp(&best)
            .is_some_and(|o| o == Ordering::Less)
        {
            best = (h, open.g, open.node);
        }
        relax(grid, links, open.node, open.g, |l, ng, via| {
            if ng > opts.max_cost || ng >= s.g(l) {
                return;
            }
            s.set(l, ng, open.node, via);
            s.heap.push(Reverse(Open {
                f: ng + h_of(l, to.0),
                g: ng,
                node: l,
            }));
        });
    }

    let end = if reached {
        to.0
    } else if opts.partial {
        best.2
    } else {
        return unreachable(expanded);
    };
    let mut nodes = vec![NodeId(end)];
    let mut tags = vec![s.via(end)];
    let mut at = end;
    while s.parent(at) != NO_LINK {
        at = s.parent(at);
        nodes.push(NodeId(at));
        tags.push(s.via(at));
    }
    nodes.reverse();
    tags.reverse();
    // `tags[k]` is how `nodes[k]` was reached; step `k - 1 -> k` is a link when it is not a grid step.
    let crossed: Vec<(u32, u32)> = tags
        .iter()
        .enumerate()
        .skip(1)
        .filter(|(_, t)| **t != NO_LINK)
        .map(|(k, t)| (k as u32 - 1, *t))
        .collect();
    PathResult {
        status: if reached {
            PathStatus::Complete
        } else {
            PathStatus::Partial
        },
        cost: s.g(end),
        nodes,
        expanded,
        links: crossed,
    }
}

/// How far a cell walk got: the last node reached, the segment parameter where the walk stopped (where
/// the failing step starts, or the end of the segment when it completed), and whether it reached `to`'s cell.
struct WalkTrace {
    node: NodeId,
    t: f32,
    complete: bool,
}

/// Walks the xz segment from `start` toward `to` cell by cell (Amanatides–Woo), following the current
/// node's link for each step. `None` when `from` is off the grid or a point is not finite; a `to` off the
/// grid is a walk that fails at the grid's edge.
fn walk_trace(grid: &NavGrid, start: NodeId, from: [f32; 3], to: [f32; 3]) -> Option<WalkTrace> {
    walk_trace_with(grid, start, from, to, |_| true)
}

/// [`walk_trace`] that also asks `accept` about each node it steps into; a `false` ends the walk like a
/// missing link.
fn walk_trace_with(
    grid: &NavGrid,
    start: NodeId,
    from: [f32; 3],
    to: [f32; 3],
    mut accept: impl FnMut(NodeId) -> bool,
) -> Option<WalkTrace> {
    if !from.iter().chain(to.iter()).all(|c| c.is_finite()) {
        return None;
    }
    let p = grid.params();
    let cs = p.cell_size;
    let (ux, uz) = ((from[0] - p.origin[0]) / cs, (from[2] - p.origin[1]) / cs);
    let (dx, dz) = ((to[0] - from[0]) / cs, (to[2] - from[2]) / cs);
    let (ei, ej) = (
        ((to[0] - p.origin[0]) / cs).floor() as i64,
        ((to[2] - p.origin[1]) / cs).floor() as i64,
    );
    let (ci, cj) = grid.cell_of(from)?;
    let (mut ci, mut cj) = (i64::from(ci), i64::from(cj));
    let step = |d: f32| if d > 0.0 { 1i64 } else { -1 };
    let (sx, sz) = (step(dx), step(dz));
    let t_max = |u: f32, c: i64, s: i64, d: f32| {
        if d == 0.0 {
            f32::INFINITY
        } else {
            let edge = if s > 0 { c as f32 + 1.0 } else { c as f32 };
            (edge - u) / d
        }
    };
    let (mut tx, mut tz) = (t_max(ux, ci, sx, dx), t_max(uz, cj, sz, dz));
    let (ddx, ddz) = (
        if dx == 0.0 {
            f32::INFINITY
        } else {
            1.0 / dx.abs()
        },
        if dz == 0.0 {
            f32::INFINITY
        } else {
            1.0 / dz.abs()
        },
    );
    let mut node = start;
    let limit = ci.abs_diff(ei) + cj.abs_diff(ej) + 1;
    for _ in 0..limit {
        if (ci, cj) == (ei, ej) {
            return Some(WalkTrace {
                node,
                t: 1.0,
                complete: true,
            });
        }
        let (mut mx, mut mz) = if tx == tz {
            (true, true)
        } else {
            (tx < tz, tz < tx)
        };
        // Never step an axis already at its target: a corner `to` puts both crossings at t = 1, and the
        // diagonal would skip the target cell.
        mx &= ci != ei;
        mz &= cj != ej;
        if !mx && !mz {
            mx = ci != ei;
            mz = !mx;
        }
        let t = match (mx, mz) {
            (true, false) => tx,
            (false, true) => tz,
            _ => tx.min(tz),
        };
        let (di, dj) = (if mx { sx } else { 0 }, if mz { sz } else { 0 });
        if mx {
            tx += ddx;
        }
        if mz {
            tz += ddz;
        }
        let next = NEIGHBORS
            .iter()
            .position(|(o, _)| *o == (di as i32, dj as i32))
            .and_then(|dir| grid.link(node, dir));
        let Some(next) = next else {
            return Some(WalkTrace {
                node,
                t: t.clamp(0.0, 1.0),
                complete: false,
            });
        };
        // A line never walks into an `interact` region from outside: the crossing is its own leg.
        if (grid.stop_tag(next).is_some() && grid.stop_tag(node).is_none()) || !accept(next) {
            return Some(WalkTrace {
                node,
                t: t.clamp(0.0, 1.0),
                complete: false,
            });
        }
        node = next;
        ci += di;
        cj += dj;
    }
    Some(WalkTrace {
        node,
        t: 1.0,
        complete: (ci, cj) == (ei, ej),
    })
}

/// Walks the xz segment from `start` toward `to`; returns the node reached in `to`'s column.
fn walk(grid: &NavGrid, start: NodeId, from: [f32; 3], to: [f32; 3]) -> Option<NodeId> {
    walk_trace(grid, start, from, to)
        .filter(|w| w.complete)
        .map(|w| w.node)
}

/// Where a straight walk from `from` toward `to` leaves the grid's walkable links: the point on the segment
/// where the first step that has no link begins, at the y of the last node reached. `Some(from)` when
/// `from` has no node; `None` when the whole line is walkable (exactly when [`walkable_line`] holds).
pub fn line_exit(grid: &NavGrid, from: [f32; 3], to: [f32; 3]) -> Option<[f32; 3]> {
    let Some(start) = grid.node_at(from) else {
        return Some(from);
    };
    let Some(trace) = walk_trace(grid, start, from, to) else {
        return Some(from);
    };
    if trace.complete {
        return None;
    }
    let y = grid.node_pos(trace.node)[1];
    Some([
        from[0] + trace.t * (to[0] - from[0]),
        y,
        from[2] + trace.t * (to[2] - from[2]),
    ])
}

/// The nodes within `radius` metres of path distance of `start` along the grid links (off-mesh links are not
/// followed), `start` included, ascending by node id. Distances count the links an agent walks to reach the
/// node from `start`.
pub fn reachable_within(grid: &NavGrid, start: NodeId, radius: f32) -> Vec<NodeId> {
    let mut field = FlowField::default();
    field.compute(grid, start, radius);
    let mut nodes: Vec<u32> = field
        .reached()
        .iter()
        .copied()
        .filter(|&n| field.distance(NodeId(n)) <= radius)
        .collect();
    nodes.sort_unstable();
    nodes.into_iter().map(NodeId).collect()
}

/// Whether an agent can walk the straight xz line from `from` to `to` along the grid's links: every
/// cell the segment crosses must be reachable from the previous one (a segment through a cell corner
/// takes the diagonal link). False when `from` has no node or `to` is off the grid.
pub fn walkable_line(grid: &NavGrid, from: [f32; 3], to: [f32; 3]) -> bool {
    line_node(grid, from, to).is_some()
}

/// The node a walk along the links from `from`'s node reaches in `to`'s column; `None` exactly when
/// [`walkable_line`] is false. `to.y` is ignored, so on stacked floors it is the floor walked to.
///
/// ```
/// use ludion_nav::{ColumnSource, FloorSample, GridParams, NavGrid, line_node};
///
/// struct Stairs;
/// impl ColumnSource for Stairs {
///     fn column(&self, i: u32, _j: u32, _c: [f32; 2], out: &mut Vec<FloorSample>) {
///         out.push(FloorSample { y: 0.25 * i as f32, normal: [0.0, 1.0, 0.0], headroom: f32::INFINITY });
///     }
/// }
/// let params = GridParams {
///     origin: [0.0, 0.0],
///     cell_size: 1.0,
///     nx: 4,
///     nz: 1,
///     agent_height: 1.8,
///     max_step: 0.3,
///     max_slope_deg: 45.0,
/// };
/// let grid = NavGrid::build(params, &Stairs);
/// let top = line_node(&grid, [0.5, 0.0, 0.5], [3.5, 0.0, 0.5]).unwrap();
/// assert_eq!(grid.node_pos(top)[1], 0.75);
/// ```
pub fn line_node(grid: &NavGrid, from: [f32; 3], to: [f32; 3]) -> Option<NodeId> {
    grid.node_at(from)
        .and_then(|start| line_node_from(grid, start, from, to))
}

/// [`line_node`] from a floor already known: `from` must lie in `start`'s column. On stacked floors
/// this walks from `start`, whatever `from.y` says.
///
/// ```
/// use ludion_nav::{ColumnSource, FloorSample, GridParams, NavGrid, floor_node, line_node_from};
///
/// struct Bridge;
/// impl ColumnSource for Bridge {
///     fn column(&self, _i: u32, _j: u32, _c: [f32; 2], out: &mut Vec<FloorSample>) {
///         for y in [0.0, 2.5] {
///             out.push(FloorSample { y, normal: [0.0, 1.0, 0.0], headroom: f32::INFINITY });
///         }
///     }
/// }
/// let params = GridParams {
///     origin: [0.0, 0.0],
///     cell_size: 1.0,
///     nx: 4,
///     nz: 1,
///     agent_height: 1.8,
///     max_step: 0.3,
///     max_slope_deg: 45.0,
/// };
/// let grid = NavGrid::build(params, &Bridge);
/// let from = [0.5, 2.5, 0.5];
/// let deck = floor_node(&grid, from).unwrap();
/// let end = line_node_from(&grid, deck, from, [3.5, 0.0, 0.5]).unwrap();
/// assert_eq!(grid.node_pos(end), [3.5, 2.5, 0.5]);
/// ```
pub fn line_node_from(
    grid: &NavGrid,
    start: NodeId,
    from: [f32; 3],
    to: [f32; 3],
) -> Option<NodeId> {
    walk(grid, start, from, to)
}

/// The node a point placed by [`NavGrid::node_pos`] stands on: the one in `p`'s column whose height
/// equals `p.y` exactly. `None` otherwise.
///
/// ```
/// use ludion_nav::{ColumnSource, FloorSample, GridParams, NavGrid, floor_node};
///
/// struct Flat;
/// impl ColumnSource for Flat {
///     fn column(&self, _i: u32, _j: u32, _c: [f32; 2], out: &mut Vec<FloorSample>) {
///         out.push(FloorSample { y: 0.0, normal: [0.0, 1.0, 0.0], headroom: f32::INFINITY });
///     }
/// }
/// let params = GridParams {
///     origin: [0.0, 0.0],
///     cell_size: 1.0,
///     nx: 1,
///     nz: 1,
///     agent_height: 1.8,
///     max_step: 0.3,
///     max_slope_deg: 45.0,
/// };
/// let grid = NavGrid::build(params, &Flat);
/// assert!(floor_node(&grid, [0.2, 0.0, 0.7]).is_some());
/// assert!(floor_node(&grid, [0.2, 0.1, 0.7]).is_none());
/// ```
pub fn floor_node(grid: &NavGrid, p: [f32; 3]) -> Option<NodeId> {
    let (i, j) = grid.cell_of(p)?;
    grid.column_nodes(i, j)
        .find(|&n| grid.node_y(n) == p[1])
        .map(NodeId)
}

/// The floor a point belongs to: the one it stands on ([`NavGrid::node_at`]), else, for a point sunk
/// under every floor of its column, the lowest one above it. `None` off the grid or in an empty
/// column.
///
/// ```
/// use ludion_nav::{ColumnSource, FloorSample, GridParams, NavGrid, column_node};
///
/// struct Flat;
/// impl ColumnSource for Flat {
///     fn column(&self, _i: u32, _j: u32, _c: [f32; 2], out: &mut Vec<FloorSample>) {
///         out.push(FloorSample { y: 0.0, normal: [0.0, 1.0, 0.0], headroom: f32::INFINITY });
///     }
/// }
/// let params = GridParams {
///     origin: [0.0, 0.0],
///     cell_size: 1.0,
///     nx: 1,
///     nz: 1,
///     agent_height: 1.8,
///     max_step: 0.3,
///     max_slope_deg: 45.0,
/// };
/// let grid = NavGrid::build(params, &Flat);
/// assert!(grid.node_at([0.5, -2.5, 0.5]).is_none());
/// let floor = column_node(&grid, [0.5, -2.5, 0.5]).unwrap();
/// assert_eq!(grid.node_pos(floor), [0.5, 0.0, 0.5]);
/// ```
pub fn column_node(grid: &NavGrid, p: [f32; 3]) -> Option<NodeId> {
    grid.node_at(p).or_else(|| {
        let (i, j) = grid.cell_of(p)?;
        grid.column_nodes(i, j).next().map(NodeId)
    })
}

/// Reduces a node path to the waypoints a straight-line walker needs: greedily extends each leg while
/// [`walkable_line`] holds, and always keeps the first and last node. Points are node positions.
pub fn string_pull(grid: &NavGrid, nodes: &[NodeId]) -> Vec<[f32; 3]> {
    pull_run(grid, nodes, None)
}

/// The greedy pull of [`string_pull`]. With `keep = Some((clearance, need))` a leg `anchor → j` is also
/// refused when it steps into a node whose clearance is below `min(need, the raw nodes' minimum over
/// anchor..=j)`, so a pulled leg never hugs a wall closer than the raw path did (or than `need`).
fn pull_run(grid: &NavGrid, nodes: &[NodeId], keep: Option<(&Clearance, f32)>) -> Vec<[f32; 3]> {
    let Some(&first) = nodes.first() else {
        return Vec::new();
    };
    let last = nodes.len() - 1;
    let mut out = vec![grid.node_pos(first)];
    let (mut anchor, mut j) = (0usize, 1usize);
    let mut raw_min = keep.map_or(0.0, |(c, _)| c.get(nodes[0]));
    while j <= last {
        let (a, b) = (grid.node_pos(nodes[anchor]), grid.node_pos(nodes[j]));
        let reached = match keep {
            None => walk(grid, nodes[anchor], a, b),
            Some((clearance, need)) => {
                raw_min = raw_min.min(clearance.get(nodes[j]));
                let threshold = raw_min.min(need);
                walk_trace_with(grid, nodes[anchor], a, b, |n| clearance.get(n) >= threshold)
                    .filter(|w| w.complete)
                    .map(|w| w.node)
            }
        };
        if reached == Some(nodes[j]) {
            j += 1;
            continue;
        }
        let k = (j - 1).max(anchor + 1);
        out.push(grid.node_pos(nodes[k]));
        anchor = k;
        j = k + 1;
        if let Some((clearance, _)) = keep {
            raw_min = clearance.get(nodes[k]);
        }
    }
    if anchor != last {
        out.push(grid.node_pos(nodes[last]));
    }
    out
}

/// [`string_pull`] across off-mesh links: the node path is split at each link step, every grid run is pulled
/// on its own and the runs are concatenated. Returns the waypoints and, per link, `(waypoint index of the
/// link start, tag)`; the link end is the next waypoint. With no links it equals `string_pull(grid, &path.nodes)`.
pub fn string_pull_linked(grid: &NavGrid, path: &PathResult) -> (Vec<[f32; 3]>, Vec<(u32, u32)>) {
    let pulled = string_pull_marked(grid, path);
    (pulled.points, pulled.links)
}

/// A node path pulled to waypoints, with where it must stop.
#[derive(Clone, Debug, PartialEq)]
pub struct PulledPath {
    /// The waypoints, start first.
    pub points: Vec<[f32; 3]>,
    /// `(waypoint index of the link start, tag)` per off-mesh link; the link end is the next waypoint.
    pub links: Vec<(u32, u32)>,
    /// `(waypoint index of the node before the region, tag)` per entry into a stop region (an `interact`
    /// blocker); the next waypoint is the first node inside it.
    pub stops: Vec<(u32, u32)>,
}

/// [`string_pull_linked`] that also splits the path where it steps from a non-stop node into a
/// [`NodeMark::Stop`](crate::NodeMark::Stop) node, so a pulled leg never crosses a stop region. A link step is
/// never also a stop. With no stop marks `links` and `points` equal [`string_pull_linked`]'s.
pub fn string_pull_marked(grid: &NavGrid, path: &PathResult) -> PulledPath {
    pull_split(grid, &path.nodes, &path.links, None)
}

/// Splits `nodes` at each link step of `links` and at each entry into a stop region, and pulls every run
/// with [`pull_run`].
pub(crate) fn pull_split(
    grid: &NavGrid,
    nodes: &[NodeId],
    links: &[(u32, u32)],
    keep: Option<(&Clearance, f32)>,
) -> PulledPath {
    let mut splits: Vec<(usize, Option<u32>, Option<u32>)> = links
        .iter()
        .map(|&(i, t)| (i as usize, Some(t), None))
        .collect();
    if grid.has_overlay() {
        for (k, pair) in nodes.windows(2).enumerate() {
            let is_link = links.iter().any(|&(i, _)| i as usize == k);
            if !is_link
                && grid.stop_tag(pair[0]).is_none()
                && let Some(tag) = grid.stop_tag(pair[1])
            {
                splits.push((k, None, Some(tag)));
            }
        }
        splits.sort_by_key(|s| s.0);
    }
    let mut out = PulledPath {
        points: Vec::new(),
        links: Vec::new(),
        stops: Vec::new(),
    };
    let mut from = 0usize;
    for (i, link, stop) in splits {
        out.points.extend(pull_run(grid, &nodes[from..=i], keep));
        let at = out.points.len() as u32 - 1;
        if let Some(tag) = link {
            out.links.push((at, tag));
        }
        if let Some(tag) = stop {
            out.stops.push((at, tag));
        }
        from = i + 1;
    }
    out.points.extend(pull_run(grid, &nodes[from..], keep));
    out
}

/// Every edge out of `node`, reached at cost `g`: the node it leads to, the cost there, and the tag
/// of the off-mesh link that carries it ([`NO_LINK`] for a grid step).
fn relax(
    grid: &NavGrid,
    links: &NavLinks,
    node: u32,
    g: f32,
    mut visit: impl FnMut(u32, f32, u32),
) {
    let (steps, costs) = (grid.raw_links(node), grid.raw_costs(node));
    for dir in 0..NEIGHBORS.len() {
        if steps[dir] != NO_LINK {
            visit(steps[dir], g + costs[dir], NO_LINK);
        }
    }
    for edge in links.out_edges(NodeId(node)) {
        let l = edge.to.0;
        if l as usize >= grid.node_count() || grid.is_blocked(NodeId(l)) {
            continue;
        }
        visit(l, g + edge.cost + grid.entry_cost(node, l), edge.tag);
    }
}

/// The arrays of [`route_costs`], kept between searches so a warm search does not allocate. Each node's
/// entries count only when stamped with the current search's epoch, so a search touches only the nodes it
/// reaches and its answer does not depend on what the scratch held before.
#[derive(Debug, Default)]
pub struct RouteScratch {
    stamp: Vec<u32>,
    epoch: u32,
    best: Vec<f32>,
    done: Vec<bool>,
    heap: BinaryHeap<Reverse<Open>>,
    settled: u32,
}

impl RouteScratch {
    /// How many nodes the last search settled.
    ///
    /// ```
    /// assert_eq!(ludion_nav::RouteScratch::default().settled(), 0);
    /// ```
    pub fn settled(&self) -> u32 {
        self.settled
    }

    /// Starts a search over `n` nodes: grows the arrays if needed and invalidates every entry.
    fn begin(&mut self, n: usize) {
        if self.stamp.len() < n {
            self.stamp.resize(n, 0);
            self.best.resize(n, f32::INFINITY);
            self.done.resize(n, false);
        }
        self.epoch = self.epoch.wrapping_add(1);
        if self.epoch == 0 {
            self.stamp.fill(0);
            self.epoch = 1;
        }
        self.heap.clear();
        self.settled = 0;
    }

    /// The cheapest cost found to `i`, `INFINITY` when this search has not reached it or `i` is out of
    /// range.
    fn best(&self, i: usize) -> f32 {
        if self.stamp.get(i) == Some(&self.epoch) {
            self.best[i]
        } else {
            f32::INFINITY
        }
    }

    fn done(&self, i: usize) -> bool {
        self.stamp.get(i) == Some(&self.epoch) && self.done[i]
    }

    fn reach(&mut self, i: u32, cost: f32) {
        let i = i as usize;
        self.stamp[i] = self.epoch;
        self.best[i] = cost;
        self.done[i] = false;
    }
}

/// The cost of the cheapest route from `from` to each node of `to`, over the edges
/// [`find_path_linked`] walks, in the order of `to`: one Dijkstra search for all of them.
///
/// The search stops once the first `need` nodes of `to` that can be reached are known: every node
/// before the `need`-th of them is settled. It also stops when every node is settled or the frontier
/// passes `max_cost`. A node not settled by then is `INFINITY`; with `need = to.len()` that is exactly
/// the nodes with no route within `max_cost`. An id out of range is `INFINITY` and, like any node with
/// no route before the `need`-th, keeps the search going to the end of the flood.
///
/// The cut is exact because Dijkstra settles nodes in cost order and a settled cost is final: the nodes
/// left out come after the `need`-th reachable one in `to`, whatever they would cost.
///
/// ```
/// use ludion_nav::{ColumnSource, FloorSample, GridParams, NavGrid, NavLinks, RouteScratch, route_costs};
///
/// struct Flat;
/// impl ColumnSource for Flat {
///     fn column(&self, _i: u32, _j: u32, _c: [f32; 2], out: &mut Vec<FloorSample>) {
///         out.push(FloorSample { y: 0.0, normal: [0.0, 1.0, 0.0], headroom: f32::INFINITY });
///     }
/// }
/// let params = GridParams {
///     origin: [0.0, 0.0],
///     cell_size: 1.0,
///     nx: 4,
///     nz: 1,
///     agent_height: 1.8,
///     max_step: 0.3,
///     max_slope_deg: 45.0,
/// };
/// let grid = NavGrid::build(params, &Flat);
/// let a = grid.node_at([0.5, 0.0, 0.5]).unwrap();
/// let b = grid.node_at([3.5, 0.0, 0.5]).unwrap();
/// let links = NavLinks::default();
/// let mut scratch = RouteScratch::default();
/// assert_eq!(route_costs(&grid, &links, a, &[b, a], 2, 10.0, &mut scratch), [3.0, 0.0]);
/// assert_eq!(route_costs(&grid, &links, a, &[b], 1, 2.0, &mut scratch), [f32::INFINITY]);
/// // Only the first is needed: the search stops at it.
/// assert_eq!(route_costs(&grid, &links, a, &[a, b], 1, 10.0, &mut scratch), [0.0, f32::INFINITY]);
/// assert_eq!(scratch.settled(), 1);
/// ```
pub fn route_costs(
    grid: &NavGrid,
    links: &NavLinks,
    from: NodeId,
    to: &[NodeId],
    need: usize,
    max_cost: f32,
    scratch: &mut RouteScratch,
) -> Vec<f32> {
    let n = grid.node_count();
    let s = scratch;
    s.begin(n);
    // `to[..cursor]` are all settled.
    let mut cursor = 0;
    let advance = |s: &RouteScratch, cursor: &mut usize| {
        while to.get(*cursor).is_some_and(|node| s.done(node.0 as usize)) {
            *cursor += 1;
        }
        *cursor >= need || *cursor == to.len()
    };
    if (from.0 as usize) < n && !advance(s, &mut cursor) {
        s.reach(from.0, 0.0);
        s.heap.push(Reverse(Open {
            f: 0.0,
            g: 0.0,
            node: from.0,
        }));
    }
    while let Some(Reverse(open)) = s.heap.pop() {
        if open.g > s.best(open.node as usize) {
            continue;
        }
        s.done[open.node as usize] = true;
        s.settled += 1;
        if advance(s, &mut cursor) {
            break;
        }
        relax(grid, links, open.node, open.g, |l, ng, _| {
            if ng > max_cost || ng >= s.best(l as usize) {
                return;
            }
            s.reach(l, ng);
            s.heap.push(Reverse(Open {
                f: ng,
                g: ng,
                node: l,
            }));
        });
    }
    to.iter()
        .map(|node| {
            let i = node.0 as usize;
            if s.done(i) { s.best(i) } else { f32::INFINITY }
        })
        .collect()
}

/// The node nearest `p` within `max_dist` (3D distance to the node position): the node under `p` when
/// there is one, else the closest in the surrounding columns, ties by node id.
pub fn nearest_node(grid: &NavGrid, p: [f32; 3], max_dist: f32) -> Option<NodeId> {
    if let Some(n) = grid.node_at(p) {
        return Some(n);
    }
    let g = grid.params();
    let r = (max_dist / g.cell_size).ceil();
    let ci = ((p[0] - g.origin[0]) / g.cell_size).floor();
    let cj = ((p[2] - g.origin[1]) / g.cell_size).floor();
    if !(ci.is_finite() && cj.is_finite() && r.is_finite()) {
        return None;
    }
    let range =
        |c: f32, n: u32| (c - r).max(0.0) as u32..=((c + r).min(n as f32 - 1.0)).max(0.0) as u32;
    let limit = max_dist * max_dist;
    let mut best: Option<(f32, u32)> = None;
    for j in range(cj, g.nz) {
        for i in range(ci, g.nx) {
            for n in grid.column_nodes(i, j) {
                let q = grid.node_pos(NodeId(n));
                let (dx, dy, dz) = (q[0] - p[0], q[1] - p[1], q[2] - p[2]);
                let d = dx * dx + dy * dy + dz * dz;
                if d <= limit && best.is_none_or(|(b, _)| d < b) {
                    best = Some((d, n));
                }
            }
        }
    }
    best.map(|(_, n)| NodeId(n))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grid::{ColumnSource, FloorSample, GridParams};

    struct Walled;
    impl ColumnSource for Walled {
        fn column(&self, i: u32, j: u32, _c: [f32; 2], out: &mut Vec<FloorSample>) {
            if i != 5 || j == 7 {
                out.push(FloorSample {
                    y: 0.0,
                    normal: [0.0, 1.0, 0.0],
                    headroom: f32::INFINITY,
                });
            }
        }
    }

    fn floor(y: f32) -> FloorSample {
        FloorSample {
            y,
            normal: [0.0, 1.0, 0.0],
            headroom: f32::INFINITY,
        }
    }

    fn strip(source: &impl ColumnSource, nx: u32) -> NavGrid {
        let params = GridParams {
            origin: [0.0, 0.0],
            cell_size: 1.0,
            nx,
            nz: 1,
            agent_height: 1.8,
            max_step: 0.3,
            max_slope_deg: 45.0,
        };
        NavGrid::build(params, source)
    }

    /// A valley floor at 0 under a deck at 2.5.
    struct Stacked;
    impl ColumnSource for Stacked {
        fn column(&self, _i: u32, _j: u32, _c: [f32; 2], out: &mut Vec<FloorSample>) {
            out.push(floor(0.0));
            out.push(floor(2.5));
        }
    }

    #[test]
    fn a_point_belongs_to_the_floor_it_stands_on_else_the_one_above() {
        let grid = strip(&Stacked, 1);
        let at = |y: f32| column_node(&grid, [0.5, y, 0.5]).map(|n| grid.node_pos(n)[1]);
        assert_eq!(at(-2.4), Some(0.0));
        assert_eq!(at(0.5), Some(0.0), "it stands on the valley");
        assert_eq!(at(2.3), Some(2.5), "within max_step of the deck");
        assert_eq!(at(4.0), Some(2.5));
        assert_eq!(column_node(&grid, [1.5, 0.0, 0.5]), None, "off the grid");
    }

    #[test]
    fn a_floor_is_found_only_at_its_exact_height() {
        let grid = strip(&Stacked, 1);
        let at = |y: f32| floor_node(&grid, [0.5, y, 0.5]).map(|n| grid.node_pos(n)[1]);
        assert_eq!(at(0.0), Some(0.0));
        assert_eq!(at(2.5), Some(2.5));
        assert_eq!(at(2.4), None);
    }

    #[test]
    fn a_walk_from_a_known_floor_stays_on_it() {
        let grid = strip(&Stacked, 2);
        let (from, to) = ([0.5, 2.0, 0.5], [1.5, 2.0, 0.5]);
        let deck = floor_node(&grid, [0.5, 2.5, 0.5]).expect("the deck");
        let kept = line_node_from(&grid, deck, from, to).map(|n| grid.node_pos(n)[1]);
        assert_eq!(kept, Some(2.5));
        let by_height = line_node(&grid, from, to).map(|n| grid.node_pos(n)[1]);
        assert_eq!(by_height, Some(0.0), "0.5 m under the deck is the bed");
    }

    /// A ramp of 0.25 m steps up to a floor at 1, with a floor at 0 under its top, then a gap at 7.
    struct Ramp;
    impl ColumnSource for Ramp {
        fn column(&self, i: u32, _j: u32, _c: [f32; 2], out: &mut Vec<FloorSample>) {
            if i == 7 {
                return;
            }
            if i >= 6 {
                out.push(floor(-2.0));
            }
            out.push(floor(0.25 * i.min(4) as f32));
        }
    }

    #[test]
    fn a_line_reaches_the_floor_its_links_lead_to() {
        let grid = strip(&Ramp, 10);
        let from = [0.5, 0.0, 0.5];
        let top = line_node(&grid, from, [6.5, 0.0, 0.5]).expect("the ramp is walkable");
        assert_eq!(grid.node_pos(top), [6.5, 1.0, 0.5]);
        assert_eq!(line_node(&grid, from, [9.5, 0.0, 0.5]), None, "a wall");
        assert!(!walkable_line(&grid, from, [9.5, 0.0, 0.5]));
    }

    #[test]
    fn a_scratch_stays_exact_across_an_epoch_wrap() {
        let params = GridParams {
            origin: [0.0, 0.0],
            cell_size: 1.0,
            nx: 12,
            nz: 8,
            agent_height: 1.8,
            max_step: 0.3,
            max_slope_deg: 45.0,
        };
        let grid = NavGrid::build(params, &Walled);
        let links = NavLinks::default();
        let n = grid.node_count() as u32;
        let mut scratch = PathScratch::with_epoch(u32::MAX - 2);
        for k in 0..8u32 {
            let (from, to) = (NodeId((k * 7) % n), NodeId((n - 1 - k * 5) % n));
            let opts = PathOptions {
                partial: k.is_multiple_of(2),
                ..PathOptions::default()
            };
            let want = find_path_linked(&grid, &links, from, to, &opts);
            let got = find_path_linked_with(&grid, &links, from, to, &opts, &mut scratch);
            assert_eq!(got, want, "search {k}, epoch {}", scratch.epoch);
        }
        assert!(scratch.epoch < 8, "the epoch wrapped: {}", scratch.epoch);
    }

    /// Two nodes of the walled grid per round, and their costs from a third.
    fn walled_routes(grid: &NavGrid, k: u32, scratch: &mut RouteScratch) -> Vec<f32> {
        let n = grid.node_count() as u32;
        let from = NodeId((k * 7) % n);
        let to = [
            NodeId((4 * n - 1 - k * 5) % n),
            NodeId((k * 11 + 3) % n),
            NodeId(k % n),
        ];
        let need = 1 + (k as usize % to.len());
        let max_cost = if k.is_multiple_of(3) {
            6.0
        } else {
            f32::INFINITY
        };
        route_costs(
            grid,
            &NavLinks::default(),
            from,
            &to,
            need,
            max_cost,
            scratch,
        )
    }

    #[test]
    fn a_route_scratch_never_changes_an_answer() {
        let params = |nx, nz| GridParams {
            origin: [0.0, 0.0],
            cell_size: 1.0,
            nx,
            nz,
            agent_height: 1.8,
            max_step: 0.3,
            max_slope_deg: 45.0,
        };
        let grid = NavGrid::build(params(12, 8), &Walled);
        // Larger, so it leaves entries at every id of the small one.
        let other = NavGrid::build(params(20, 20), &Walled);
        let fresh: Vec<Vec<f32>> = (0..24)
            .map(|k| walled_routes(&grid, k, &mut RouteScratch::default()))
            .collect();
        let costs: Vec<f32> = fresh.iter().flatten().copied().collect();
        assert!(costs.iter().any(|c| c.is_finite() && *c > 0.0));
        assert!(costs.iter().any(|c| c.is_infinite()));

        let mut reused = RouteScratch::default();
        for (k, want) in fresh.iter().enumerate() {
            let k = k as u32;
            assert_eq!(&walled_routes(&grid, k, &mut reused), want, "reused, {k}");
            walled_routes(&other, k + 1, &mut reused);
            assert_eq!(&walled_routes(&grid, k, &mut reused), want, "dirtied, {k}");
        }

        // Entries stamped 1 are left behind, and the epoch comes back to 1 after the wrap.
        let mut wrapped = RouteScratch::default();
        walled_routes(&other, 1, &mut wrapped);
        wrapped.epoch = u32::MAX - 1;
        for (k, want) in fresh.iter().enumerate() {
            assert_eq!(
                &walled_routes(&grid, k as u32, &mut wrapped),
                want,
                "epoch {}, search {k}",
                wrapped.epoch
            );
        }
        assert!(wrapped.epoch < 24, "the epoch wrapped: {}", wrapped.epoch);
    }
}
