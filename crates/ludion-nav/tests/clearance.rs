//! Clearance: distances to the nearest node missing a link, the cap, overlays, and a partial rebuild that
//! equals a full compute.

mod common;

use common::*;
use ludion_nav::{Clearance, ColumnSource, FloorSample, NavGrid, NavOverlay};

fn open() -> impl ColumnSource {
    FnSource(|_i, _j, out| out.push(flat(0.0)))
}

fn value(grid: &NavGrid, c: &Clearance, i: u32, j: u32) -> f32 {
    c.get(grid.node_at(at(i, j, 0.0)).unwrap())
}

#[test]
fn an_open_floor_measures_the_distance_to_its_border() {
    let grid = NavGrid::build(params(20, 20), &open());
    let c = Clearance::compute(&grid, 32);
    assert_eq!(c.len(), grid.node_count());
    assert_eq!(c.generation(), grid.generation());
    for j in 0..20 {
        for i in 0..20 {
            let want = i.min(j).min(19 - i).min(19 - j) as f32;
            assert_eq!(value(&grid, &c, i, j), want, "({i}, {j})");
        }
    }

    let grid = NavGrid::build(params(64, 64), &open());
    let c = Clearance::compute(&grid, 8);
    assert_eq!((c.cap(), c.cap_cells()), (8.0, 8));
    assert_eq!(value(&grid, &c, 32, 32), 8.0, "capped");
}

#[test]
fn a_corridor_is_widest_on_its_middle_line() {
    // Floor on rows 1..=9 only: no-node walls on rows 0 and 10.
    let src = FnSource(|_i, j, out: &mut Vec<FloorSample>| {
        if (1..=9).contains(&j) {
            out.push(flat(0.0));
        }
    });
    let grid = NavGrid::build(params(40, 11), &src);
    let c = Clearance::compute(&grid, 32);
    for i in 10..30 {
        assert_eq!(value(&grid, &c, i, 1), 0.0);
        assert_eq!(value(&grid, &c, i, 9), 0.0);
        assert_eq!(value(&grid, &c, i, 5), 4.0);
    }
}

#[test]
fn a_blocked_node_zeroes_its_neighbours() {
    let mut grid = NavGrid::build(params(16, 16), &open());
    let mut overlay = NavOverlay::new(grid.node_count());
    overlay.block(grid.node_at(at(8, 8, 0.0)).unwrap().0);
    grid.set_overlay(Some(overlay));
    let c = Clearance::compute(&grid, 32);
    for (di, dj) in [
        (1, 0),
        (-1, 0),
        (0, 1),
        (0, -1),
        (1, 1),
        (1, -1),
        (-1, 1),
        (-1, -1),
    ] {
        let (i, j) = ((8 + di) as u32, (8 + dj) as u32);
        assert_eq!(value(&grid, &c, i, j), 0.0, "({i}, {j})");
    }
    assert_eq!(value(&grid, &c, 8, 12), 3.0);
}

/// The base map of the partial-rebuild cases, with an optional change per column.
fn base(i: u32, j: u32, out: &mut Vec<FloorSample>) {
    match (i, j) {
        (10, 5..=50) => {}
        (50..=53, 30..=33) => out.push(flat(2.0)),
        _ => out.push(flat(0.0)),
    }
}

/// Rebuilds the box under `edit` (which returns whether it wrote the column) on grid and clearance, checks
/// the clearance equals a full compute, and returns the node counts before and after.
fn check_partial(
    edit: impl Fn(u32, u32, &mut Vec<FloorSample>) -> bool,
    min: [u32; 2],
    max: [u32; 2],
) -> (usize, usize) {
    let mut grid = NavGrid::build(params(64, 64), &FnSource(base));
    let mut c = Clearance::compute(&grid, 8);
    let (old, before) = (c.clone(), grid.node_count());
    let src2 = FnSource(|i, j, out: &mut Vec<FloorSample>| {
        if !edit(i, j, out) {
            base(i, j, out);
        }
    });
    grid.rebuild_region(&src2, min, max);
    c.update(&grid);
    assert_ne!(c, old, "the edit moves the clearance");
    assert_eq!(c, Clearance::compute(&grid, 8));
    assert_eq!(c.generation(), grid.generation());
    (before, grid.node_count())
}

#[test]
fn a_partial_rebuild_equals_a_full_compute_when_a_wall_appears() {
    let wall = |i, j, _out: &mut Vec<FloorSample>| i == 30 && (28..=34).contains(&j);
    let (before, after) = check_partial(wall, [30, 28], [30, 34]);
    assert!(after < before);
}

#[test]
fn a_partial_rebuild_equals_a_full_compute_when_a_deck_appears() {
    let deck = |i, j, out: &mut Vec<FloorSample>| {
        if (20..=25).contains(&i) && (40..=45).contains(&j) {
            out.push(flat(0.0));
            out.push(flat(3.0));
            true
        } else {
            false
        }
    };
    let (before, after) = check_partial(deck, [20, 40], [25, 45]);
    assert!(after > before);
}

#[test]
fn a_partial_rebuild_equals_a_full_compute_when_the_node_count_holds() {
    let step = |i, j, out: &mut Vec<FloorSample>| {
        if (40..=44).contains(&i) && (10..=14).contains(&j) {
            out.push(flat(1.0));
            true
        } else {
            false
        }
    };
    let (before, after) = check_partial(step, [40, 10], [44, 14]);
    assert_eq!(after, before);
}

/// `base` with a deck at y 3.0 over columns `i 20..=25, j 40..=45`.
fn base_decked() -> impl ColumnSource {
    FnSource(|i, j, out: &mut Vec<FloorSample>| {
        base(i, j, out);
        if (20..=25).contains(&i) && (40..=45).contains(&j) {
            out.push(flat(3.0));
        }
    })
}

fn blocking(grid: &NavGrid, cells: &[(u32, u32)]) -> NavOverlay {
    let mut overlay = NavOverlay::new(grid.node_count());
    for &(i, j) in cells {
        overlay.block(grid.node_at(at(i, j, 0.0)).unwrap().0);
    }
    overlay
}

#[test]
fn an_update_after_a_rebuild_and_an_overlay_is_partial_and_equals_a_full_compute() {
    let mut grid = NavGrid::build(params(64, 64), &FnSource(base));
    let mut c = Clearance::compute(&grid, 8);
    grid.rebuild_region(&base_decked(), [20, 40], [25, 45]);
    let overlay = blocking(&grid, &[(40, 12)]);
    assert!(grid.set_overlay(Some(overlay)));
    assert!(c.update(&grid));
    assert_eq!(c, Clearance::compute(&grid, 8));
    assert_eq!(c.generation(), grid.generation());
}

#[test]
fn an_update_after_one_overlay_blocking_two_far_doors_is_partial_and_equals_a_full_compute() {
    let mut grid = NavGrid::build(params(64, 64), &FnSource(base));
    let mut c = Clearance::compute(&grid, 8);
    let overlay = blocking(&grid, &[(3, 3), (60, 58)]);
    assert!(grid.set_overlay(Some(overlay)));
    assert!(c.update(&grid));
    assert_eq!(c, Clearance::compute(&grid, 8));
}

#[test]
fn an_update_after_seventeen_changes_falls_back_to_a_full_compute() {
    let mut grid = NavGrid::build(params(64, 64), &FnSource(base));
    let mut c = Clearance::compute(&grid, 8);
    for k in 0..17 {
        let overlay = blocking(&grid, &[(30 + k, 20)]);
        assert!(grid.set_overlay(Some(overlay)));
    }
    assert!(!c.update(&grid));
    assert_eq!(c, Clearance::compute(&grid, 8));
}

#[test]
fn an_update_after_a_rebuild_that_drops_the_overlay_equals_a_full_compute() {
    let mut grid = NavGrid::build(params(64, 64), &FnSource(base));
    let overlay = blocking(&grid, &[(5, 60), (58, 4)]);
    assert!(grid.set_overlay(Some(overlay)));
    let mut c = Clearance::compute(&grid, 8);
    let before = grid.node_count();
    grid.rebuild_region(&base_decked(), [20, 40], [25, 45]);
    assert!(grid.node_count() > before && !grid.has_overlay());
    c.update(&grid);
    assert_eq!(c, Clearance::compute(&grid, 8));
}
