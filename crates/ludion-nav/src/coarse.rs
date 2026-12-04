//! A group route over the sector graph: A* across portals, then one window of the route refined to cells.

use core::cmp::{Ordering, Reverse};
use std::collections::BinaryHeap;

use crate::clearance::{Box2, Entry};
use crate::grid::{NO_LINK, NavGrid, NodeId};
use crate::path::{Open, PathOptions, PathStatus, PulledPath, octile};
use crate::sector::{Local, SectorGraph, id_of, sector_dijkstra};
use crate::window::{
    CellRect, WindowPath, WindowQuery, WindowScratch, find_path_window, string_pull_window,
};

/// The arrays of [`SectorGraph::plan`], kept between searches so a warm search does not allocate.
#[derive(Debug, Default)]
pub struct CoarseScratch {
    fwd: Vec<f32>,
    fwd_local: Local,
    rev: Vec<f32>,
    rev_local: Local,
    dijkstra: BinaryHeap<Reverse<Entry>>,
    g: Vec<f32>,
    parent: Vec<u32>,
    heap: BinaryHeap<Reverse<Open>>,
    portals: Vec<u32>,
}

impl CoarseScratch {
    /// The last plan's crossed portal ids, in order; empty for a route inside one sector or none.
    pub fn portals(&self) -> &[u32] {
        &self.portals
    }
}

/// The outcome of [`SectorGraph::plan`]; the route is in [`CoarseScratch::portals`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CoarsePlan {
    /// How the search ended.
    pub status: PathStatus,
    /// The route's cost through the portals' representative links, never below the cell path's;
    /// infinite when [`PathStatus::Unreachable`].
    pub cost: f32,
    /// Portals expanded by the search.
    pub expanded: u32,
}

/// One refined window of a coarse route, from [`SectorGraph::refine_window`].
#[derive(Clone, Debug, PartialEq)]
pub struct WindowPlan {
    /// The cells the window search used.
    pub rect: CellRect,
    /// Where the window ends: the goal, or the source of the first portal leaving the window.
    pub goal: NodeId,
    /// Coarse portals the window covers; the next window starts at `goal` with `portals[consumed..]`.
    pub consumed: usize,
    /// The window search's outcome; its node path is in [`WindowScratch::path`].
    pub path: WindowPath,
    /// The node path pulled to waypoints, split at stop regions.
    pub pulled: PulledPath,
}

/// The id of the goal pseudo-node, one past the last portal.
fn goal_id(graph: &SectorGraph) -> u32 {
    graph.portal_count()
}

impl SectorGraph {
    /// A* from `from` to `to` over the portal graph: `from` reaches its sector's out-portals and the goal
    /// sector's in-portals reach `to` by walks inside one sector; crossing a portal then walking its sector
    /// to the next out-portal costs the sector's intra cost plus that portal's link. Out-of-range ids, or a
    /// graph whose [`generation`](SectorGraph::generation) or [`stamp`](SectorGraph::stamp) differs from
    /// the grid's, are
    /// [`PathStatus::Unreachable`] with `expanded` 0. A [`PathStatus::Partial`] route (when `opts.partial`)
    /// ends at the expanded portal whose target is nearest `to`, or has no portals when `from` is nearest.
    ///
    /// ```
    /// use ludion_nav::{
    ///     CoarseScratch, ColumnSource, FloorSample, GridParams, NavGrid, PathOptions, PathStatus,
    ///     SectorGraph,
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
    ///     nx: 32,
    ///     nz: 32,
    ///     agent_height: 1.8,
    ///     max_step: 0.3,
    ///     max_slope_deg: 45.0,
    /// };
    /// let grid = NavGrid::build(params, &Flat);
    /// let graph = SectorGraph::build(&grid, 8);
    /// let from = grid.node_at([1.5, 0.0, 1.5]).unwrap();
    /// let to = grid.node_at([30.5, 0.0, 1.5]).unwrap();
    /// let mut scratch = CoarseScratch::default();
    /// let plan = graph.plan(&grid, from, to, &PathOptions::default(), &mut scratch);
    /// assert_eq!(plan.status, PathStatus::Complete);
    /// assert_eq!(scratch.portals().len(), 3, "crosses into sectors 1, 2 and 3");
    /// assert!(plan.cost >= 29.0);
    /// ```
    pub fn plan(
        &self,
        grid: &NavGrid,
        from: NodeId,
        to: NodeId,
        opts: &PathOptions,
        scratch: &mut CoarseScratch,
    ) -> CoarsePlan {
        let n = grid.node_count();
        scratch.portals.clear();
        scratch.heap.clear();
        let unreachable = |expanded| CoarsePlan {
            status: PathStatus::Unreachable,
            cost: f32::INFINITY,
            expanded,
        };
        if from.0 as usize >= n
            || to.0 as usize >= n
            || self.generation() != grid.generation()
            || self.stamp() != grid.stamp()
        {
            return unreachable(0);
        }
        let (sf, st) = (self.region_of(grid, from).0, self.region_of(grid, to).0);
        let (fbox, tbox) = (self.sector_box(sf), self.sector_box(st));
        scratch.fwd_local.reset(grid, fbox);
        sector_dijkstra(
            grid,
            fbox,
            &scratch.fwd_local,
            from.0,
            false,
            &mut scratch.fwd,
            &mut scratch.dijkstra,
        );
        scratch.rev_local.reset(grid, tbox);
        sector_dijkstra(
            grid,
            tbox,
            &scratch.rev_local,
            to.0,
            true,
            &mut scratch.rev,
            &mut scratch.dijkstra,
        );

        let goal = goal_id(self);
        scratch.g.clear();
        scratch.g.resize(goal as usize + 1, f32::INFINITY);
        scratch.parent.clear();
        scratch.parent.resize(goal as usize + 1, NO_LINK);
        let h_of = |id: u32| {
            if id == goal {
                0.0
            } else {
                octile(grid, id_of(grid, self.portal(id).target), to.0)
            }
        };
        let CoarseScratch {
            fwd,
            fwd_local,
            rev,
            rev_local,
            g,
            parent,
            heap,
            portals,
            ..
        } = scratch;
        let push = |g: &mut [f32],
                    parent: &mut [u32],
                    heap: &mut BinaryHeap<Reverse<Open>>,
                    id: u32,
                    ng: f32,
                    from_id: u32| {
            if ng > opts.max_cost || ng >= g[id as usize] {
                return;
            }
            g[id as usize] = ng;
            parent[id as usize] = from_id;
            heap.push(Reverse(Open {
                f: ng + h_of(id),
                g: ng,
                node: id,
            }));
        };
        for (k, p) in self.sector(sf).out_portals().iter().enumerate() {
            let d = fwd[fwd_local.index(grid, id_of(grid, p.source))];
            if d.is_finite() {
                push(
                    g,
                    parent,
                    heap,
                    self.portal_id(sf, k),
                    d + p.link_cost,
                    NO_LINK,
                );
            }
        }
        if sf == st {
            let d = fwd[fwd_local.index(grid, to.0)];
            if d.is_finite() {
                push(g, parent, heap, goal, d, NO_LINK);
            }
        }

        let mut expanded = 0u32;
        // (heuristic to goal, g, portal) of the best expanded portal so far; `goal` stands for `from`.
        let mut best = (octile(grid, from.0, to.0), 0.0f32, goal);
        let mut reached = false;
        while let Some(Reverse(open)) = heap.pop() {
            if open.g > g[open.node as usize] {
                continue;
            }
            if open.node == goal {
                reached = true;
                break;
            }
            if expanded >= opts.max_expanded {
                break;
            }
            expanded += 1;
            let h = h_of(open.node);
            if (h, open.g, open.node)
                .partial_cmp(&best)
                .is_some_and(|o| o == Ordering::Less)
            {
                best = (h, open.g, open.node);
            }
            let p = *self.portal(open.node);
            let t = self.sector(p.to_sector);
            if p.to_sector == st {
                let d = rev[rev_local.index(grid, id_of(grid, p.target))];
                if d.is_finite() {
                    push(g, parent, heap, goal, open.g + d, open.node);
                }
            }
            let key = (p.from_sector, p.from_region, p.to_region, p.source);
            let Ok(i) = t.in_portals().binary_search_by_key(&key, |q| {
                (q.from_sector, q.from_region, q.to_region, q.source)
            }) else {
                continue;
            };
            for (k, q) in t.out_portals().iter().enumerate() {
                let c = t.intra_cost(i, k);
                if c.is_finite() {
                    push(
                        g,
                        parent,
                        heap,
                        self.portal_id(p.to_sector, k),
                        open.g + c + q.link_cost,
                        open.node,
                    );
                }
            }
        }

        // The route's last portal and its cost; `goal` unreached stands for `from`.
        let (last, cost) = if reached {
            (parent[goal as usize], g[goal as usize])
        } else if !opts.partial {
            return unreachable(expanded);
        } else if best.2 == goal {
            (NO_LINK, 0.0)
        } else {
            (best.2, g[best.2 as usize])
        };
        let mut at = last;
        while at != NO_LINK {
            portals.push(at);
            at = parent[at as usize];
        }
        portals.reverse();
        CoarsePlan {
            status: if reached {
                PathStatus::Complete
            } else {
                PathStatus::Partial
            },
            cost,
            expanded,
        }
    }

    /// Refines the start of a coarse route: the window is the first `window_sectors` distinct sectors of
    /// `[sector of from, to_sector of each portal…]` (0 is taken as 1), its rect their bounding cell box.
    /// The window ends at the source of the first portal that leaves those sectors, or at `to` when none
    /// does (at the last portal's target when `to`'s sector is not among them, a partial route's end). It
    /// runs [`find_path_window`] with `query` over that rect, then [`string_pull_window`] with `query`'s
    /// clearance and need.
    ///
    /// ```
    /// use ludion_nav::{
    ///     CoarseScratch, ColumnSource, FloorSample, GridParams, NavGrid, PathOptions, PathStatus,
    ///     SectorGraph, WindowQuery, WindowScratch, CellRect,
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
    ///     nx: 32,
    ///     nz: 32,
    ///     agent_height: 1.8,
    ///     max_step: 0.3,
    ///     max_slope_deg: 45.0,
    /// };
    /// let grid = NavGrid::build(params, &Flat);
    /// let graph = SectorGraph::build(&grid, 8);
    /// let from = grid.node_at([1.5, 0.0, 1.5]).unwrap();
    /// let to = grid.node_at([30.5, 0.0, 1.5]).unwrap();
    /// let mut coarse = CoarseScratch::default();
    /// graph.plan(&grid, from, to, &PathOptions::default(), &mut coarse);
    /// let query = WindowQuery {
    ///     rect: CellRect::whole(&grid),
    ///     clearance: None,
    ///     clearance_need: 0.0,
    ///     deficit_cost: 0.0,
    ///     opts: PathOptions::default(),
    /// };
    /// let mut scratch = WindowScratch::default();
    /// let window = graph.refine_window(&grid, from, to, coarse.portals(), 2, &query, &mut scratch);
    /// assert_eq!(window.rect, CellRect { min: [0, 0], max: [15, 7] });
    /// assert_eq!((window.consumed, window.path.status), (1, PathStatus::Complete));
    /// assert_eq!(grid.node_pos(window.goal)[0], 15.5, "the window ends at the portal into sector 2");
    /// ```
    #[allow(clippy::too_many_arguments)]
    pub fn refine_window(
        &self,
        grid: &NavGrid,
        from: NodeId,
        to: NodeId,
        portals: &[u32],
        window_sectors: u32,
        query: &WindowQuery,
        scratch: &mut WindowScratch,
    ) -> WindowPlan {
        let limit = window_sectors.max(1) as usize;
        let mut chosen = vec![self.region_of(grid, from).0];
        let mut leave = None;
        for (k, &id) in portals.iter().enumerate() {
            let t = self.portal(id).to_sector;
            if chosen.contains(&t) {
                continue;
            }
            if chosen.len() == limit {
                leave = Some(k);
                break;
            }
            chosen.push(t);
        }
        let (goal, consumed) = match leave {
            Some(k) => (id_of(grid, self.portal(portals[k]).source), k),
            None if chosen.contains(&self.region_of(grid, to).0) => (to.0, portals.len()),
            None => match portals.last() {
                Some(&id) => (id_of(grid, self.portal(id).target), portals.len()),
                None => (from.0, 0),
            },
        };
        let rect = chosen
            .iter()
            .map(|&s| self.sector_box(s))
            .reduce(|a: Box2, b| {
                (
                    [a.0[0].min(b.0[0]), a.0[1].max(b.0[1])],
                    [a.1[0].min(b.1[0]), a.1[1].max(b.1[1])],
                )
            })
            .map(|b| CellRect {
                min: [b.0[0], b.1[0]],
                max: [b.0[1], b.1[1]],
            })
            .unwrap();
        let q = WindowQuery { rect, ..*query };
        let path = find_path_window(grid, from, NodeId(goal), &q, scratch);
        let pulled = string_pull_window(
            grid,
            scratch.path(),
            query.clearance.map(|c| (c, query.clearance_need)),
        );
        WindowPlan {
            rect,
            goal: NodeId(goal),
            consumed,
            path,
            pulled,
        }
    }
}
