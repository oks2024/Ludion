//! A* restricted to a cell rectangle, over arrays reused across searches, with an optional cost for
//! squeezing below a clearance.

use core::cmp::{Ordering, Reverse};
use std::collections::BinaryHeap;

use crate::clearance::Clearance;
use crate::grid::{NEIGHBORS, NO_LINK, NavGrid, NodeId};
use crate::path::{Open, PathOptions, PathStatus, PulledPath, octile_cols, pull_split};

/// An inclusive rectangle of grid cells, the [`NavGrid::rebuild_region`] convention.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CellRect {
    /// Lowest `(i, j)` cell inside.
    pub min: [u32; 2],
    /// Highest `(i, j)` cell inside.
    pub max: [u32; 2],
}

impl CellRect {
    /// The rectangle covering the whole grid.
    pub fn whole(grid: &NavGrid) -> CellRect {
        let p = grid.params();
        CellRect {
            min: [0, 0],
            max: [p.nx.saturating_sub(1), p.nz.saturating_sub(1)],
        }
    }

    fn contains(&self, (i, j): (u32, u32)) -> bool {
        i >= self.min[0] && i <= self.max[0] && j >= self.min[1] && j <= self.max[1]
    }
}

/// One [`find_path_window`] search.
#[derive(Clone, Copy, Debug)]
pub struct WindowQuery<'a> {
    /// The cells the search may use.
    pub rect: CellRect,
    /// Clearance for the deficit cost; `None` charges none.
    pub clearance: Option<&'a Clearance>,
    /// The clearance the walker wants, in metres; at or below 0 charges none.
    pub clearance_need: f32,
    /// Metres of path charged per metre of clearance deficit per cell stepped.
    pub deficit_cost: f32,
    /// Cost and expansion limits, as for [`find_path`](crate::find_path).
    pub opts: PathOptions,
}

/// The arrays of [`find_path_window`], kept between searches so a warm search does not allocate.
#[derive(Debug, Default)]
pub struct WindowScratch {
    g: Vec<f32>,
    parent: Vec<u32>,
    heap: BinaryHeap<Reverse<Open>>,
    row_first: Vec<u32>,
    row_base: Vec<u32>,
    path: Vec<NodeId>,
}

impl WindowScratch {
    /// The last search's node path, start to end; empty when it was unreachable.
    pub fn path(&self) -> &[NodeId] {
        &self.path
    }

    /// The rect-local index of node `n`, whose column lies in the rect starting at row `j0`.
    fn local(&self, grid: &NavGrid, j0: u32, n: u32) -> usize {
        self.local_in_row(grid.node_column(n).1 - j0, n)
    }

    /// The rect-local index of node `n`, whose column lies on rect row `r` (`j - j0`).
    fn local_in_row(&self, r: u32, n: u32) -> usize {
        let r = r as usize;
        (self.row_base[r] + (n - self.row_first[r])) as usize
    }
}

/// The outcome of [`find_path_window`]; the node path is in [`WindowScratch::path`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowPath {
    /// How the search ended.
    pub status: PathStatus,
    /// Path cost, the deficit cost included; infinite when [`PathStatus::Unreachable`].
    pub cost: f32,
    /// Nodes expanded by the search.
    pub expanded: u32,
}

/// [`find_path`](crate::find_path) that only steps into nodes inside `q.rect`, keeps its arrays in
/// `scratch`, and charges `q.deficit_cost * max(0, need - clearance) * cells` on entering a node short of
/// `q.clearance_need`. Over the whole grid with no clearance it equals `find_path` bit for bit. `from` or
/// `to` out of range or outside the rect, or a rect empty or past the grid, is [`PathStatus::Unreachable`].
///
/// ```
/// use ludion_nav::{
///     CellRect, ColumnSource, FloorSample, GridParams, NavGrid, PathOptions, PathStatus, WindowQuery,
///     WindowScratch, find_path_window,
/// };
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
/// let q = WindowQuery {
///     rect: CellRect::whole(&grid),
///     clearance: None,
///     clearance_need: 0.0,
///     deficit_cost: 0.0,
///     opts: PathOptions::default(),
/// };
/// let mut scratch = WindowScratch::default();
/// let path = find_path_window(&grid, a, b, &q, &mut scratch);
/// assert_eq!(path.status, PathStatus::Complete);
/// assert_eq!(path.cost, 3.0);
/// assert_eq!(scratch.path().len(), 4);
/// ```
pub fn find_path_window(
    grid: &NavGrid,
    from: NodeId,
    to: NodeId,
    q: &WindowQuery,
    scratch: &mut WindowScratch,
) -> WindowPath {
    let opts = &q.opts;
    let rect = q.rect;
    let p = grid.params();
    let n = grid.node_count();
    scratch.path.clear();
    scratch.heap.clear();
    let unreachable = |expanded| WindowPath {
        status: PathStatus::Unreachable,
        cost: f32::INFINITY,
        expanded,
    };
    if rect.min[0] > rect.max[0]
        || rect.min[1] > rect.max[1]
        || rect.max[0] >= p.nx
        || rect.max[1] >= p.nz
        || from.0 as usize >= n
        || to.0 as usize >= n
        || !rect.contains(grid.node_column(from.0))
        || !rect.contains(grid.node_column(to.0))
    {
        return unreachable(0);
    }
    if from == to {
        scratch.path.push(from);
        return WindowPath {
            status: PathStatus::Complete,
            cost: 0.0,
            expanded: 0,
        };
    }

    let ([i0, j0], [i1, j1]) = (rect.min, rect.max);
    scratch.row_first.clear();
    scratch.row_base.clear();
    let mut total = 0u32;
    for j in j0..=j1 {
        let (first, end) = (grid.column_nodes(i0, j).start, grid.column_nodes(i1, j).end);
        scratch.row_first.push(first);
        scratch.row_base.push(total);
        total += end - first;
    }
    scratch.g.clear();
    scratch.g.resize(total as usize, f32::INFINITY);
    scratch.parent.clear();
    scratch.parent.resize(total as usize, NO_LINK);

    let deficit = q
        .clearance
        .filter(|_| q.clearance_need > 0.0)
        .map(|c| (c, q.clearance_need, q.deficit_cost));
    let to_col = grid.node_column(to.0);
    let cell = p.cell_size;
    let from_local = scratch.local(grid, j0, from.0);
    scratch.g[from_local] = 0.0;
    scratch.heap.push(Reverse(Open {
        f: octile_cols(grid.node_column(from.0), to_col, cell),
        g: 0.0,
        node: from.0,
    }));
    let mut expanded = 0u32;
    // (heuristic to goal, g, node) of the best expanded node so far.
    let mut best = (f32::INFINITY, f32::INFINITY, from.0);
    let mut reached = false;
    // Grid links never leave the neighbouring column, so a neighbour's column is the popped node's
    // plus the step: one column lookup per pop instead of one per neighbour.
    let (si0, sj0, si1, sj1) = (i0 as i32, j0 as i32, i1 as i32, j1 as i32);
    while let Some(Reverse(open)) = scratch.heap.pop() {
        let (ci, cj) = grid.node_column(open.node);
        if open.g > scratch.g[scratch.local_in_row(cj - j0, open.node)] {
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
        let h = octile_cols((ci, cj), to_col, cell);
        if (h, open.g, open.node)
            .partial_cmp(&best)
            .is_some_and(|o| o == Ordering::Less)
        {
            best = (h, open.g, open.node);
        }
        let (steps, costs) = (grid.raw_links(open.node), grid.raw_costs(open.node));
        for (dir, &((di, dj), w)) in NEIGHBORS.iter().enumerate() {
            let l = steps[dir];
            if l == NO_LINK {
                continue;
            }
            let (ni, nj) = (ci as i32 + di, cj as i32 + dj);
            if ni < si0 || ni > si1 || nj < sj0 || nj > sj1 {
                continue;
            }
            let (ni, nj) = (ni as u32, nj as u32);
            debug_assert_eq!(grid.node_column(l), (ni, nj));
            let mut ng = open.g + costs[dir];
            if let Some((clearance, need, per_metre)) = deficit {
                let short = (need - clearance.get(NodeId(l))).max(0.0);
                ng += per_metre * short * w;
            }
            let ll = scratch.local_in_row(nj - j0, l);
            if ng > opts.max_cost || ng >= scratch.g[ll] {
                continue;
            }
            scratch.g[ll] = ng;
            scratch.parent[ll] = open.node;
            scratch.heap.push(Reverse(Open {
                f: ng + octile_cols((ni, nj), to_col, cell),
                g: ng,
                node: l,
            }));
        }
    }

    let end = if reached {
        to.0
    } else if opts.partial {
        best.2
    } else {
        return unreachable(expanded);
    };
    let mut at = end;
    scratch.path.push(NodeId(at));
    loop {
        let parent = scratch.parent[scratch.local(grid, j0, at)];
        if parent == NO_LINK {
            break;
        }
        at = parent;
        scratch.path.push(NodeId(at));
    }
    scratch.path.reverse();
    WindowPath {
        status: if reached {
            PathStatus::Complete
        } else {
            PathStatus::Partial
        },
        cost: scratch.g[scratch.local(grid, j0, end)],
        expanded,
    }
}

/// [`string_pull_marked`](crate::string_pull_marked) for a window path (no off-mesh links): splits at each
/// entry into a stop region and pulls every run. With `clearance = Some((c, need))` a leg is also refused
/// where it would step into a node of clearance below `min(need, the raw path's minimum over the leg)`, so
/// the pull never cuts closer to a wall than the raw path did, nor than the walker needs.
pub fn string_pull_window(
    grid: &NavGrid,
    nodes: &[NodeId],
    clearance: Option<(&Clearance, f32)>,
) -> PulledPath {
    pull_split(grid, nodes, &[], clearance)
}
