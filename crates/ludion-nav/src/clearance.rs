//! Per-node clearance: how far an agent can walk from a node before reaching one that misses a link.

use core::cmp::{Ordering, Reverse};
use std::collections::BinaryHeap;

use crate::grid::{GridChange, NEIGHBORS, NO_LINK, NavGrid, NodeId, dirty_boxes, old_count};

/// Each node's link-walk distance to the nearest node missing a link (a wall, a drop, the grid border, a
/// blocked neighbour), capped at `cap_cells` cells. Horizontal steps only: slope and overlay costs do not
/// count. Derived state, like the [`NavGrid`] it was computed from.
///
/// ```
/// use ludion_nav::{Clearance, ColumnSource, FloorSample, GridParams, NavGrid, NodeId};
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
///     nx: 9,
///     nz: 9,
///     agent_height: 1.8,
///     max_step: 0.3,
///     max_slope_deg: 45.0,
/// };
/// let grid = NavGrid::build(params, &Flat);
/// let clearance = Clearance::compute(&grid, 32);
/// assert_eq!(clearance.get(NodeId(0)), 0.0);
/// let centre = grid.node_at([4.5, 0.0, 4.5]).unwrap();
/// assert_eq!(clearance.get(centre), 4.0);
/// ```
#[derive(Clone, Debug, PartialEq)]
pub struct Clearance {
    dist: Vec<f32>,
    nx: u32,
    nz: u32,
    cap_cells: u32,
    cap: f32,
    generation: u64,
    stamp: u64,
}

/// A Dijkstra open entry ordered by `(dist, node)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Entry {
    pub(crate) dist: f32,
    pub(crate) node: u32,
}
impl Eq for Entry {}
impl Ord for Entry {
    fn cmp(&self, other: &Self) -> Ordering {
        self.dist
            .total_cmp(&other.dist)
            .then(self.node.cmp(&other.node))
    }
}
impl PartialOrd for Entry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// An inclusive cell box.
pub(crate) type Box2 = ([u32; 2], [u32; 2]);

pub(crate) fn in_box(b: Box2, (i, j): (u32, u32)) -> bool {
    i >= b.0[0] && i <= b.0[1] && j >= b.1[0] && j <= b.1[1]
}

fn in_any(boxes: &[Box2], cell: (u32, u32)) -> bool {
    boxes.iter().any(|&b| in_box(b, cell))
}

/// The capped multi-source Dijkstra over every node, or only over the nodes inside the union of `window`'s
/// boxes (links leaving it are not followed). Nodes outside the window, or unreached, hold `cap`.
fn capped_dijkstra(grid: &NavGrid, cap: f32, window: Option<&[Box2]>) -> Vec<f32> {
    let n = grid.node_count();
    let cs = grid.params().cell_size;
    let mut dist = vec![cap; n];
    let mut heap = BinaryHeap::new();
    let mut seed = |node: u32, dist: &mut Vec<f32>| {
        if grid.raw_links(node).contains(&NO_LINK) {
            dist[node as usize] = 0.0;
            heap.push(Reverse(Entry { dist: 0.0, node }));
        }
    };
    match window {
        None => (0..n as u32).for_each(|node| seed(node, &mut dist)),
        Some(boxes) => {
            for (k, w) in boxes.iter().enumerate() {
                for j in w.1[0]..=w.1[1] {
                    for i in w.0[0]..=w.0[1] {
                        if !in_any(&boxes[..k], (i, j)) {
                            grid.column_nodes(i, j)
                                .for_each(|node| seed(node, &mut dist));
                        }
                    }
                }
            }
        }
    }
    while let Some(Reverse(e)) = heap.pop() {
        if e.dist > dist[e.node as usize] {
            continue;
        }
        let steps = grid.raw_links(e.node);
        for (dir, &l) in steps.iter().enumerate() {
            if l == NO_LINK || window.is_some_and(|w| !in_any(w, grid.node_column(l))) {
                continue;
            }
            let nd = e.dist + NEIGHBORS[dir].1 * cs;
            if nd > cap || nd >= dist[l as usize] {
                continue;
            }
            dist[l as usize] = nd;
            heap.push(Reverse(Entry { dist: nd, node: l }));
        }
    }
    dist
}

impl Clearance {
    /// Computes every node's clearance, capped at `cap_cells` cells.
    pub fn compute(grid: &NavGrid, cap_cells: u32) -> Clearance {
        let p = grid.params();
        let cap = cap_cells as f32 * p.cell_size;
        Clearance {
            dist: capped_dijkstra(grid, cap, None),
            nx: p.nx,
            nz: p.nz,
            cap_cells,
            cap,
            generation: grid.generation(),
            stamp: grid.stamp(),
        }
    }

    /// Brings the clearance up to date with `grid` after any run of [`NavGrid::rebuild_region`] and
    /// [`NavGrid::set_overlay`] calls; equals [`compute`](Clearance::compute) on `grid`. Only the nodes
    /// within reach of the changed cells are recomputed; returns whether that partial path ran. The
    /// partial path needs `grid` to have stood at this clearance's generation and
    /// [`stamp`](NavGrid::stamp); any other grid (built afresh since, even of the same generation), a grid
    /// of another shape, or more changes than the grid keeps a log of, is computed afresh (`false`). An
    /// up-to-date clearance is left as is (`false`).
    pub fn update(&mut self, grid: &NavGrid) -> bool {
        if self.generation == grid.generation() && self.stamp == grid.stamp() {
            return false;
        }
        let p = grid.params();
        let changes: Option<Vec<&GridChange>> = grid
            .changes_since(self.generation, self.stamp)
            .map(Iterator::collect);
        let Some(changes) = changes.filter(|_| {
            p.nx == self.nx
                && p.nz == self.nz
                && self.cap_cells as f32 * p.cell_size == self.cap
                && p.nx > 0
                && p.nz > 0
        }) else {
            *self = Clearance::compute(grid, self.cap_cells);
            return false;
        };
        let boxes = dirty_boxes(&changes);
        let grow = |r: [u32; 2], by: u32, n: u32| {
            [
                r[0].saturating_sub(by).min(n - 1),
                r[1].saturating_add(by).min(n - 1),
            ]
        };
        let grown = |b: Box2, by: u32| -> Box2 { (grow(b.0, by, p.nx), grow(b.1, by, p.nz)) };
        // A link change reaches one cell past a box; a value depends only on nodes within `cap_cells`.
        let e: Vec<Box2> = boxes
            .iter()
            .map(|(min, max)| {
                grown(
                    ([min[0], max[0]], [min[1], max[1]]),
                    self.cap_cells.saturating_add(2),
                )
            })
            .collect();
        let w: Vec<Box2> = e
            .iter()
            .map(|&b| grown(b, self.cap_cells.saturating_add(1)))
            .collect();
        let fresh = capped_dijkstra(grid, self.cap, Some(&w));
        let mut dist = Vec::with_capacity(grid.node_count());
        let mut old_cursor = 0usize;
        for j in 0..p.nz {
            for i in 0..p.nx {
                let nodes = grid.column_nodes(i, j);
                if in_any(&e, (i, j)) {
                    dist.extend_from_slice(&fresh[nodes.start as usize..nodes.end as usize]);
                } else {
                    dist.extend_from_slice(&self.dist[old_cursor..old_cursor + nodes.len()]);
                }
                old_cursor += old_count(&changes, i, j, nodes.len() as u32) as usize;
            }
        }
        self.dist = dist;
        self.generation = grid.generation();
        self.stamp = grid.stamp();
        true
    }

    /// The clearance of node `n`, in metres.
    pub fn get(&self, n: NodeId) -> f32 {
        self.dist[n.0 as usize]
    }

    /// The cap in metres: no node's clearance exceeds it.
    pub fn cap(&self) -> f32 {
        self.cap
    }

    /// The cap in cells.
    pub fn cap_cells(&self) -> u32 {
        self.cap_cells
    }

    /// The [`NavGrid::generation`] this clearance matches.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// The [`NavGrid::stamp`] this clearance matches.
    pub fn stamp(&self) -> u64 {
        self.stamp
    }

    /// Bytes held on the heap by the clearance.
    pub fn heap_bytes(&self) -> usize {
        self.dist.capacity() * size_of::<f32>()
    }

    /// Number of nodes covered.
    pub fn len(&self) -> usize {
        self.dist.len()
    }

    /// Whether no node is covered.
    pub fn is_empty(&self) -> bool {
        self.dist.is_empty()
    }
}
