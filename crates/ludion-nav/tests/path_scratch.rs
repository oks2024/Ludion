//! A reused `PathScratch` gives exactly the result of a fresh search: random queries over walls, links and an
//! overlay, and one scratch carried between grids of different sizes.

mod common;

use common::*;
use ludion_nav::{
    ColumnSource, NavGrid, NavLinks, NavOverlay, NodeId, OffMeshLink, PathOptions, PathScratch,
    find_path_linked, find_path_linked_with,
};

fn lcg(state: &mut u64) -> u32 {
    *state = state
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    (*state >> 33) as u32
}

/// 48x24: ground with a wall at column 16 (gap in row 20) and a wall at row 12 for `i > 30`, plus an
/// unramped deck at y = 3 for `i >= 40`, reachable only over a one-way link.
fn maze() -> impl ColumnSource {
    FnSource(|i, j, out| {
        if (i == 16 && j != 20) || (j == 12 && i > 30 && i < 40) {
            return;
        }
        out.push(flat(if i >= 40 { 3.0 } else { 0.0 }));
    })
}

fn link(
    grid: &NavGrid,
    a: (u32, u32, f32),
    b: (u32, u32, f32),
    cost: f32,
    bi: bool,
    tag: u32,
) -> OffMeshLink {
    OffMeshLink {
        from: grid.node_at(at(a.0, a.1, a.2)).unwrap(),
        to: grid.node_at(at(b.0, b.1, b.2)).unwrap(),
        cost,
        bidirectional: bi,
        tag,
    }
}

fn marked_maze() -> (NavGrid, NavLinks) {
    let mut grid = NavGrid::build(params(48, 24), &maze());
    let mut overlay = NavOverlay::new(grid.node_count());
    for (i, j) in [(8, 4), (8, 5), (8, 6), (25, 18), (26, 18)] {
        overlay.block(grid.node_at(at(i, j, 0.0)).unwrap().0);
    }
    for (i, j) in [(20, 3), (21, 3), (22, 3), (5, 15)] {
        overlay.cost(grid.node_at(at(i, j, 0.0)).unwrap().0, 4.0);
    }
    assert!(grid.set_overlay(Some(overlay)));
    let links = NavLinks::new(vec![
        link(&grid, (15, 2, 0.0), (17, 2, 0.0), 2.5, true, 1),
        link(&grid, (38, 5, 0.0), (40, 5, 3.0), 5.0, false, 2),
        link(&grid, (10, 10, 0.0), (30, 22, 0.0), 30.0, false, 3),
    ]);
    (grid, links)
}

fn random_opts(state: &mut u64) -> PathOptions {
    PathOptions {
        max_cost: if lcg(state).is_multiple_of(4) {
            20.0
        } else {
            f32::INFINITY
        },
        max_expanded: if lcg(state).is_multiple_of(5) {
            40
        } else {
            20_000
        },
        partial: lcg(state).is_multiple_of(2),
    }
}

#[test]
fn a_reused_scratch_equals_fresh_searches() {
    let (grid, links) = marked_maze();
    let n = grid.node_count() as u32;
    let mut scratch = PathScratch::default();
    let mut state = 0x5C2A7Cu64;
    let (mut seen, mut crossed) = ([0u32; 3], 0u32);
    for _ in 0..400 {
        // Ids past the grid are part of the mix: they are unreachable.
        let from = NodeId(lcg(&mut state) % (n + 2));
        let to = NodeId(lcg(&mut state) % (n + 2));
        let opts = random_opts(&mut state);
        let want = find_path_linked(&grid, &links, from, to, &opts);
        let got = find_path_linked_with(&grid, &links, from, to, &opts, &mut scratch);
        assert_eq!(got, want, "{from:?} -> {to:?} {opts:?}");
        seen[got.status as usize] += 1;
        crossed += u32::from(!got.links.is_empty());
    }
    assert!(
        seen.iter().all(|&c| c > 0) && crossed > 0,
        "the mix covers every status and some links: {seen:?}, {crossed} crossing"
    );
}

#[test]
fn a_scratch_moves_between_grids_of_any_size() {
    let (big, links) = marked_maze();
    let small = NavGrid::build(
        params(12, 6),
        &FnSource(|i, j, out| {
            if i != 6 || j == 0 {
                out.push(flat(0.0))
            }
        }),
    );
    let empty = NavLinks::default();
    let mut scratch = PathScratch::default();
    let mut state = 77u64;
    for round in 0..60 {
        let (grid, links) = if round % 3 == 1 {
            (&small, &empty)
        } else {
            (&big, &links)
        };
        let n = grid.node_count() as u32;
        let from = NodeId(lcg(&mut state) % n);
        let to = NodeId(lcg(&mut state) % n);
        let opts = random_opts(&mut state);
        let want = find_path_linked(grid, links, from, to, &opts);
        let got = find_path_linked_with(grid, links, from, to, &opts, &mut scratch);
        assert_eq!(got, want, "round {round}: {from:?} -> {to:?} {opts:?}");
    }
}
