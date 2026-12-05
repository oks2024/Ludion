//! `find_path_window` returns exactly what its previous, per-neighbour-column-lookup form returned: status,
//! cost bits, expansion count and node path, over random grids, rects, deficit costs and cutoffs.

mod common;

use core::cmp::{Ordering, Reverse};
use core::f32::consts::SQRT_2;
use std::collections::BinaryHeap;

use common::*;
use ludion_nav::{
    CellRect, Clearance, ColumnSource, FloorSample, NO_LINK, NavGrid, NodeId, PathOptions,
    PathStatus, WindowPath, WindowQuery, WindowScratch, find_path_window,
};

/// The open-set entry of the previous search, ordered by `(f, node, g)`.
#[derive(Clone, Copy, PartialEq)]
struct Open {
    f: f32,
    g: f32,
    node: u32,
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

/// Each node's `(i, j)` column.
fn columns(grid: &NavGrid) -> Vec<(u32, u32)> {
    (0..grid.node_count() as u32)
        .map(|n| grid.cell_of(grid.node_pos(NodeId(n))).unwrap())
        .collect()
}

fn octile(cols: &[(u32, u32)], a: u32, b: u32, cell_size: f32) -> f32 {
    let ((ai, aj), (bi, bj)) = (cols[a as usize], cols[b as usize]);
    let dx = ai.abs_diff(bi) as f32;
    let dz = aj.abs_diff(bj) as f32;
    let (hi, lo) = if dx > dz { (dx, dz) } else { (dz, dx) };
    (hi + (SQRT_2 - 1.0) * lo) * cell_size
}

fn contains(rect: &CellRect, (i, j): (u32, u32)) -> bool {
    i >= rect.min[0] && i <= rect.max[0] && j >= rect.min[1] && j <= rect.max[1]
}

/// The previous `find_path_window`, over the public API.
fn old_window(
    grid: &NavGrid,
    cols: &[(u32, u32)],
    from: NodeId,
    to: NodeId,
    q: &WindowQuery,
) -> (WindowPath, Vec<NodeId>) {
    let opts = &q.opts;
    let rect = q.rect;
    let p = grid.params();
    let n = grid.node_count();
    let unreachable = |expanded| {
        (
            WindowPath {
                status: PathStatus::Unreachable,
                cost: f32::INFINITY,
                expanded,
            },
            Vec::new(),
        )
    };
    if rect.min[0] > rect.max[0]
        || rect.min[1] > rect.max[1]
        || rect.max[0] >= p.nx
        || rect.max[1] >= p.nz
        || from.0 as usize >= n
        || to.0 as usize >= n
        || !contains(&rect, cols[from.0 as usize])
        || !contains(&rect, cols[to.0 as usize])
    {
        return unreachable(0);
    }
    if from == to {
        return (
            WindowPath {
                status: PathStatus::Complete,
                cost: 0.0,
                expanded: 0,
            },
            vec![from],
        );
    }

    let ([i0, j0], [i1, j1]) = (rect.min, rect.max);
    let (mut row_first, mut row_base) = (Vec::new(), Vec::new());
    let mut total = 0u32;
    for j in j0..=j1 {
        let (first, end) = (grid.column_nodes(i0, j).start, grid.column_nodes(i1, j).end);
        row_first.push(first);
        row_base.push(total);
        total += end - first;
    }
    let local = |n: u32| {
        let r = (cols[n as usize].1 - j0) as usize;
        (row_base[r] + (n - row_first[r])) as usize
    };
    let mut g = vec![f32::INFINITY; total as usize];
    let mut parent = vec![NO_LINK; total as usize];
    let mut heap = BinaryHeap::new();

    let deficit = q
        .clearance
        .filter(|_| q.clearance_need > 0.0)
        .map(|c| (c, q.clearance_need, q.deficit_cost));
    g[local(from.0)] = 0.0;
    heap.push(Reverse(Open {
        f: octile(cols, from.0, to.0, p.cell_size),
        g: 0.0,
        node: from.0,
    }));
    let mut expanded = 0u32;
    let mut best = (f32::INFINITY, f32::INFINITY, from.0);
    let mut reached = false;
    while let Some(Reverse(open)) = heap.pop() {
        if open.g > g[local(open.node)] {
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
        let h = octile(cols, open.node, to.0, p.cell_size);
        if (h, open.g, open.node)
            .partial_cmp(&best)
            .is_some_and(|o| o == Ordering::Less)
        {
            best = (h, open.g, open.node);
        }
        for (dir, &(_, w)) in ludion_nav::NEIGHBORS.iter().enumerate() {
            let Some(NodeId(l)) = grid.link(NodeId(open.node), dir) else {
                continue;
            };
            if !contains(&rect, cols[l as usize]) {
                continue;
            }
            let mut ng = open.g + grid.link_cost(NodeId(open.node), dir).unwrap();
            if let Some((clearance, need, per_metre)) = deficit {
                let short = (need - clearance.get(NodeId(l))).max(0.0);
                ng += per_metre * short * w;
            }
            let ll = local(l);
            if ng > opts.max_cost || ng >= g[ll] {
                continue;
            }
            g[ll] = ng;
            parent[ll] = open.node;
            heap.push(Reverse(Open {
                f: ng + octile(cols, l, to.0, p.cell_size),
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
    let mut path = vec![NodeId(end)];
    let mut at = end;
    while parent[local(at)] != NO_LINK {
        at = parent[local(at)];
        path.push(NodeId(at));
    }
    path.reverse();
    (
        WindowPath {
            status: if reached {
                PathStatus::Complete
            } else {
                PathStatus::Partial
            },
            cost: g[local(end)],
            expanded,
        },
        path,
    )
}

fn lcg(state: &mut u64) -> u32 {
    *state = state
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    (*state >> 33) as u32
}

/// Walls, an unreachable ledge, a deck reached by a ramp (the `tests/window.rs` fixture), plus pillars
/// placed by `seed` (none for 0).
fn world(seed: u64) -> impl ColumnSource {
    FnSource(move |i, j, out: &mut Vec<FloorSample>| {
        let pillar = seed != 0 && {
            let mut s = seed ^ ((i as u64) << 32 | j as u64);
            lcg(&mut s);
            lcg(&mut s).is_multiple_of(9)
        };
        match (i, j) {
            (10, 0..=23) => {}
            (12..=27, 20) => {}
            (2..=5, 26..=29) => out.push(flat(3.0)),
            (22, 2..=5) => out.push(tilted(0.345, 30.0)),
            (23, 2..=5) => out.push(tilted(0.9226, 30.0)),
            (24..=27, 2..=5) => out.push(flat(1.5)),
            _ if pillar => {}
            _ => out.push(flat(0.0)),
        }
    })
}

fn random_rect(state: &mut u64, grid: &NavGrid, cols: &[(u32, u32)], a: u32, b: u32) -> CellRect {
    let (nx, nz) = (grid.params().nx, grid.params().nz);
    let ((ai, aj), (bi, bj)) = (cols[a as usize], cols[b as usize]);
    let tight = CellRect {
        min: [ai.min(bi), aj.min(bj)],
        max: [ai.max(bi), aj.max(bj)],
    };
    match lcg(state) % 5 {
        0 => CellRect::whole(grid),
        // Tight: from and to on its edge.
        1 => tight,
        // Tight plus a random margin.
        2 => {
            let m = lcg(state) % 6;
            CellRect {
                min: [
                    tight.min[0].saturating_sub(m),
                    tight.min[1].saturating_sub(m),
                ],
                max: [
                    (tight.max[0] + m).min(nx - 1),
                    (tight.max[1] + m).min(nz - 1),
                ],
            }
        }
        // Anywhere: from or to may be outside.
        _ => {
            let (x0, x1) = (lcg(state) % nx, lcg(state) % nx);
            let (z0, z1) = (lcg(state) % nz, lcg(state) % nz);
            CellRect {
                min: [x0.min(x1), z0.min(z1)],
                max: [x0.max(x1), z0.max(z1)],
            }
        }
    }
}

#[test]
fn the_window_search_equals_its_previous_form() {
    let mut cases = 0;
    let mut by_status = [0u32; 3];
    for seed in [0u64, 7, 31, 92] {
        let grid = NavGrid::build(params(32, 32), &world(seed));
        let cols = columns(&grid);
        let clearance = Clearance::compute(&grid, 16);
        let n = grid.node_count() as u32;
        let mut scratch = WindowScratch::default();
        let mut state = seed.wrapping_add(3);
        for _ in 0..150 {
            let (from, to) = (lcg(&mut state) % n, lcg(&mut state) % n);
            let rect = random_rect(&mut state, &grid, &cols, from, to);
            let need = [0.0, 1.5, 3.0][(lcg(&mut state) % 3) as usize];
            let per_metre = [0.0, 1.0, 4.0][(lcg(&mut state) % 3) as usize];
            let opts = PathOptions {
                partial: lcg(&mut state).is_multiple_of(2),
                max_expanded: if lcg(&mut state).is_multiple_of(4) {
                    lcg(&mut state) % 60
                } else {
                    u32::MAX
                },
                max_cost: if lcg(&mut state).is_multiple_of(4) {
                    (lcg(&mut state) % 20) as f32
                } else {
                    f32::INFINITY
                },
            };
            let q = WindowQuery {
                rect,
                clearance: (!lcg(&mut state).is_multiple_of(4)).then_some(&clearance),
                clearance_need: need,
                deficit_cost: per_metre,
                opts,
            };
            let (want, want_path) = old_window(&grid, &cols, NodeId(from), NodeId(to), &q);
            let got = find_path_window(&grid, NodeId(from), NodeId(to), &q, &mut scratch);
            let at = format!("seed {seed}: {from} -> {to}, {q:?}");
            assert_eq!(got.status, want.status, "{at}");
            assert_eq!(got.cost.to_bits(), want.cost.to_bits(), "{at}");
            assert_eq!(got.expanded, want.expanded, "{at}");
            assert_eq!(scratch.path(), want_path.as_slice(), "{at}");
            by_status[match want.status {
                PathStatus::Complete => 0,
                PathStatus::Partial => 1,
                PathStatus::Unreachable => 2,
            }] += 1;
            cases += 1;
        }
    }
    assert!(cases >= 400);
    // Every outcome is exercised, cutoffs included.
    assert!(by_status.iter().all(|&c| c >= 20), "{by_status:?}");
}
