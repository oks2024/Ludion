//! The window search: equal to `find_path` over the whole grid, bounded by its rect, steered off walls by
//! the clearance deficit, and a pull that keeps the clearance.

mod common;

use common::*;
use ludion_nav::{
    CellRect, Clearance, ColumnSource, FloorSample, NavGrid, NavOverlay, NodeId, PathOptions,
    PathStatus, WindowQuery, WindowScratch, find_path, find_path_window, string_pull,
    string_pull_marked, string_pull_window,
};

/// 32x32 ground with two walls, an unreachable ledge, and a deck at y=1.5 reached by a ramp (the
/// `tests/path.rs` fixture).
fn world() -> impl ColumnSource {
    FnSource(|i, j, out| match (i, j) {
        (10, 0..=23) => {}
        (12..=27, 20) => {}
        (2..=5, 26..=29) => out.push(flat(3.0)),
        (22, 2..=5) => out.push(tilted(0.345, 30.0)),
        (23, 2..=5) => out.push(tilted(0.9226, 30.0)),
        (24..=27, 2..=5) => out.push(flat(1.5)),
        _ => out.push(flat(0.0)),
    })
}

fn open() -> impl ColumnSource {
    FnSource(|_i, _j, out| out.push(flat(0.0)))
}

fn lcg(state: &mut u64) -> u32 {
    *state = state
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    (*state >> 33) as u32
}

fn strict() -> PathOptions {
    PathOptions {
        partial: false,
        ..PathOptions::default()
    }
}

fn query(rect: CellRect, opts: PathOptions) -> WindowQuery<'static> {
    WindowQuery {
        rect,
        clearance: None,
        clearance_need: 0.0,
        deficit_cost: 0.0,
        opts,
    }
}

fn node(grid: &NavGrid, i: u32, j: u32) -> NodeId {
    grid.node_at(at(i, j, 0.0)).unwrap()
}

fn assert_same(
    grid: &NavGrid,
    q: &WindowQuery,
    from: NodeId,
    to: NodeId,
    scratch: &mut WindowScratch,
) {
    let want = find_path(grid, from, to, &q.opts);
    let got = find_path_window(grid, from, to, q, scratch);
    assert_eq!(got.status, want.status, "{from:?} -> {to:?}");
    assert_eq!(
        got.cost.to_bits(),
        want.cost.to_bits(),
        "{from:?} -> {to:?}"
    );
    assert_eq!(got.expanded, want.expanded, "{from:?} -> {to:?}");
    assert_eq!(scratch.path(), want.nodes.as_slice(), "{from:?} -> {to:?}");
}

#[test]
fn over_the_whole_grid_it_equals_find_path() {
    let grid = NavGrid::build(params(32, 32), &world());
    let n = grid.node_count() as u32;
    let mut scratch = WindowScratch::default();
    for opts in [strict(), PathOptions::default()] {
        let q = query(CellRect::whole(&grid), opts);
        let mut state = 11u64;
        for _ in 0..500 {
            let (from, to) = (NodeId(lcg(&mut state) % n), NodeId(lcg(&mut state) % n));
            assert_same(&grid, &q, from, to, &mut scratch);
        }
    }
}

#[test]
fn a_window_path_stays_inside_its_rect() {
    // A wall at column 8 with a gap on rows 14..=15.
    let src = FnSource(|i, j, out: &mut Vec<FloorSample>| {
        if !(i == 8 && j <= 13) {
            out.push(flat(0.0));
        }
    });
    let grid = NavGrid::build(params(16, 16), &src);
    let mut scratch = WindowScratch::default();

    let rect = CellRect {
        min: [2, 2],
        max: [7, 12],
    };
    let got = find_path_window(
        &grid,
        node(&grid, 2, 3),
        node(&grid, 7, 11),
        &query(rect, strict()),
        &mut scratch,
    );
    assert_eq!(got.status, PathStatus::Complete);
    for &n in scratch.path() {
        let (i, j) = grid.cell_of(grid.node_pos(n)).unwrap();
        assert!((2..=7).contains(&i) && (2..=12).contains(&j), "({i}, {j})");
    }

    let (a, b) = (node(&grid, 2, 2), node(&grid, 13, 2));
    let whole = find_path_window(
        &grid,
        a,
        b,
        &query(CellRect::whole(&grid), strict()),
        &mut scratch,
    );
    assert_eq!(whole.status, PathStatus::Complete);
    let rect = CellRect {
        min: [0, 0],
        max: [15, 12],
    };
    let got = find_path_window(&grid, a, b, &query(rect, strict()), &mut scratch);
    assert_eq!(got.status, PathStatus::Unreachable);
    assert!(scratch.path().is_empty());

    // An endpoint outside the rect, or a rect past the grid.
    let outside = node(&grid, 14, 14);
    assert_eq!(
        find_path_window(&grid, a, outside, &query(rect, strict()), &mut scratch).status,
        PathStatus::Unreachable
    );
    let past = CellRect {
        min: [0, 0],
        max: [16, 15],
    };
    assert_eq!(
        find_path_window(
            &grid,
            a,
            node(&grid, 3, 3),
            &query(past, strict()),
            &mut scratch
        )
        .status,
        PathStatus::Unreachable
    );
}

/// An L of two 9-wide corridors: along x on rows 1..=9 (columns 1..=30), then along z on columns 22..=30
/// (rows 1..=44).
fn corridor_l() -> impl ColumnSource {
    FnSource(|i, j, out: &mut Vec<FloorSample>| {
        let along_x = (1..=30).contains(&i) && (1..=9).contains(&j);
        let along_z = (22..=30).contains(&i) && (1..=44).contains(&j);
        if along_x || along_z {
            out.push(flat(0.0));
        }
    })
}

#[test]
fn the_deficit_cost_keeps_a_path_on_the_corridor_centre() {
    let grid = NavGrid::build(params(48, 48), &corridor_l());
    let clearance = Clearance::compute(&grid, 16);
    let (a, b) = (node(&grid, 6, 5), node(&grid, 26, 38));
    let mut scratch = WindowScratch::default();
    let rect = CellRect::whole(&grid);

    let plain = find_path_window(&grid, a, b, &query(rect, strict()), &mut scratch);
    assert_eq!(plain.status, PathStatus::Complete);
    let hug = scratch
        .path()
        .iter()
        .map(|&n| clearance.get(n))
        .fold(f32::INFINITY, f32::min);
    assert!(hug <= 1.0, "the raw path cuts the inner corner: {hug}");

    let need = 4.0;
    let q = WindowQuery {
        rect,
        clearance: Some(&clearance),
        clearance_need: need,
        deficit_cost: 10.0,
        opts: strict(),
    };
    let kept = find_path_window(&grid, a, b, &q, &mut scratch);
    assert_eq!(kept.status, PathStatus::Complete);
    assert!(kept.cost >= plain.cost);
    let nodes = scratch.path().to_vec();
    let raw_min = nodes
        .iter()
        .map(|&n| clearance.get(n))
        .fold(f32::INFINITY, f32::min);
    assert!(raw_min >= 3.0, "{raw_min}");

    let pulled = string_pull_window(&grid, &nodes, Some((&clearance, need)));
    assert!(pulled.stops.is_empty() && pulled.links.is_empty());
    assert_eq!(pulled.points.first(), Some(&grid.node_pos(a)));
    assert_eq!(pulled.points.last(), Some(&grid.node_pos(b)));
    let floor = raw_min.min(need);
    for leg in pulled.points.windows(2) {
        let (p, q) = (leg[0], leg[1]);
        let len = ((q[0] - p[0]).abs() + (q[2] - p[2]).abs()).max(0.1);
        let steps = (len / 0.1) as u32 + 1;
        for s in 0..=steps {
            let t = s as f32 / steps as f32;
            let x = [p[0] + t * (q[0] - p[0]), 0.0, p[2] + t * (q[2] - p[2])];
            let n = grid.node_at(x).unwrap();
            assert!(
                clearance.get(n) >= floor,
                "{x:?}: {} < {floor}",
                clearance.get(n)
            );
        }
    }
    assert!(pulled.points.len() >= string_pull(&grid, &nodes).len());
    // Without a clearance the window pull is the plain pull.
    assert_eq!(
        string_pull_window(&grid, &nodes, None).points,
        string_pull(&grid, &nodes)
    );
}

#[test]
fn a_stop_region_splits_the_window_pull() {
    let mut grid = NavGrid::build(params(12, 1), &open());
    let mut door = NavOverlay::new(grid.node_count());
    for i in 5..=6 {
        door.stop(node(&grid, i, 0).0, 3);
    }
    grid.set_overlay(Some(door));
    let (a, b) = (node(&grid, 1, 0), node(&grid, 10, 0));
    let mut scratch = WindowScratch::default();
    let got = find_path_window(
        &grid,
        a,
        b,
        &query(CellRect::whole(&grid), strict()),
        &mut scratch,
    );
    assert_eq!(got.status, PathStatus::Complete);
    let pulled = string_pull_window(&grid, scratch.path(), None);
    let marked = string_pull_marked(&grid, &find_path(&grid, a, b, &strict()));
    assert_eq!(pulled.stops.len(), 1);
    assert_eq!(pulled, marked);
}

#[test]
fn a_rebuild_that_changes_the_node_count_reuses_the_scratch() {
    let mut grid = NavGrid::build(params(32, 32), &open());
    let mut clearance = Clearance::compute(&grid, 8);
    let mut scratch = WindowScratch::default();
    let q = |grid: &NavGrid| query(CellRect::whole(grid), PathOptions::default());
    let (from, to) = (node(&grid, 1, 1), node(&grid, 30, 30));
    assert_same(&grid, &q(&grid), from, to, &mut scratch);

    let deck = FnSource(|i, j, out: &mut Vec<FloorSample>| {
        out.push(flat(0.0));
        if (10..=20).contains(&i) && (10..=20).contains(&j) {
            out.push(flat(3.0));
        }
    });
    let before = grid.node_count();
    grid.rebuild_region(&deck, [10, 10], [20, 20]);
    assert!(grid.node_count() > before);
    clearance.update(&grid);
    assert_eq!(clearance, Clearance::compute(&grid, 8));

    let (from, to) = (node(&grid, 1, 1), node(&grid, 30, 30));
    let with_clearance = WindowQuery {
        clearance: Some(&clearance),
        ..q(&grid)
    };
    assert_same(&grid, &with_clearance, from, to, &mut scratch);
    let on_deck = grid.node_at(at(15, 15, 3.0)).unwrap();
    assert_same(&grid, &q(&grid), from, on_deck, &mut scratch);
}

#[test]
fn a_pull_needing_no_clearance_equals_string_pull() {
    let grid = NavGrid::build(params(32, 32), &world());
    let clearance = Clearance::compute(&grid, 8);
    let n = grid.node_count() as u32;
    let mut state = 0x9E37_79B9;
    let mut pulls = 0;
    for _ in 0..200 {
        let (from, to) = (lcg(&mut state) % n, lcg(&mut state) % n);
        let path = find_path(&grid, NodeId(from), NodeId(to), &PathOptions::default());
        if path.nodes.len() < 2 {
            continue;
        }
        pulls += 1;
        for need in [0.0, -1.0] {
            let pulled = string_pull_window(&grid, &path.nodes, Some((&clearance, need)));
            assert_eq!(
                pulled.points,
                string_pull(&grid, &path.nodes),
                "need {need}"
            );
        }
    }
    assert!(pulls > 100, "{pulls} pulls");
}
