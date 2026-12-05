//! Grid derivation: nodes, links, layers, region rebuilds.

mod common;

use common::*;
use ludion_nav::{
    Clearance, CoarseScratch, ColumnSource, FloorSample, FlowField, NEIGHBORS, NavGrid, NavOverlay,
    NodeId, PathOptions, PathStatus, SectorGraph,
};

/// 8x1 strip: flat at 0 for i<2, a 30° ramp over i=2..6 rising 2.3 m total, flat at 2.3 for i>=6.
fn ramp_source() -> impl ludion_nav::ColumnSource {
    FnSource(|i, _j, out| {
        let rise = 2.3 / 4.0;
        match i {
            0 | 1 => out.push(flat(0.0)),
            2..=5 => out.push(tilted(0.0 + rise * (i - 1) as f32, 30.0)),
            _ => out.push(flat(2.3)),
        }
    })
}

#[test]
fn a_ramp_links_end_to_end() {
    let grid = NavGrid::build(params(8, 1), &ramp_source());
    let top = grid.node_at(at(7, 0, 2.3)).unwrap();
    let mut f = FlowField::default();
    f.compute(&grid, top, f32::INFINITY);
    let bottom = grid.node_at(at(0, 0, 0.0)).unwrap();
    assert!(f.distance(bottom).is_finite());
}

#[test]
fn a_ledge_does_not_link() {
    let src = FnSource(|i, _j, out| out.push(flat(if i < 2 { 0.0 } else { 1.0 })));
    let grid = NavGrid::build(params(4, 1), &src);
    let upper = grid.node_at(at(3, 0, 1.0)).unwrap();
    let mut f = FlowField::default();
    f.compute(&grid, upper, f32::INFINITY);
    assert!(!f.distance(grid.node_at(at(0, 0, 0.0)).unwrap()).is_finite());
    assert!(f.distance(grid.node_at(at(2, 0, 1.0)).unwrap()).is_finite());
}

fn overhang(headroom: f32) -> impl ludion_nav::ColumnSource {
    FnSource(move |i, _j, out| {
        let mut ground = flat(0.0);
        if i >= 2 {
            ground.headroom = headroom;
            out.push(flat(3.0));
        }
        out.push(ground);
    })
}

#[test]
fn an_overhang_keeps_both_layers() {
    let grid = NavGrid::build(params(4, 1), &overhang(3.0));
    assert_eq!(grid.node_count(), 6);
    let under = grid.node_at(at(2, 0, 0.0)).unwrap();
    let over = grid.node_at(at(2, 0, 3.0)).unwrap();
    assert_ne!(under, over);
    assert_eq!(grid.node_pos(under)[1], 0.0);
    assert_eq!(grid.node_pos(over)[1], 3.0);
}

#[test]
fn low_headroom_removes_the_ground_node() {
    let grid = NavGrid::build(params(4, 1), &overhang(1.0));
    assert_eq!(grid.node_count(), 4, "columns 2 and 3 keep only the bridge");
    assert_eq!(grid.node_at(at(2, 0, 0.0)), None);
}

#[test]
fn too_steep_a_slope_makes_no_node() {
    let src = FnSource(|_i, _j, out| out.push(tilted(0.0, 60.0)));
    assert_eq!(NavGrid::build(params(3, 3), &src).node_count(), 0);
}

#[test]
fn sample_order_does_not_change_the_grid() {
    let fwd = FnSource(|_i, _j, out| {
        out.push(flat(0.0));
        out.push(flat(3.0));
    });
    let rev = FnSource(|_i, _j, out| {
        out.push(flat(3.0));
        out.push(flat(0.0));
    });
    assert_same(
        &NavGrid::build(params(3, 3), &fwd),
        &NavGrid::build(params(3, 3), &rev),
    );
}

fn assert_same(a: &NavGrid, b: &NavGrid) {
    assert_eq!(a.node_count(), b.node_count());
    for n in 0..a.node_count() as u32 {
        let n = NodeId(n);
        assert_eq!(a.node_pos(n), b.node_pos(n));
        for dir in 0..NEIGHBORS.len() {
            assert_eq!(a.link(n, dir), b.link(n, dir));
            assert_eq!(
                a.link_cost(n, dir).map(f32::to_bits),
                b.link_cost(n, dir).map(f32::to_bits)
            );
        }
    }
}

#[test]
fn rebuild_region_equals_a_fresh_build() {
    use std::cell::Cell;
    let wall = Cell::new(false);
    let src = FnSource(|i, j, out| {
        if !(wall.get() && i == 3 && j == 2) {
            out.push(flat(0.0));
        }
    });
    let mut grid = NavGrid::build(params(6, 6), &src);
    let before = grid.generation();
    wall.set(true);
    grid.rebuild_region(&src, [2, 1], [4, 3]);
    assert!(grid.generation() > before);
    assert_same(&grid, &NavGrid::build(params(6, 6), &src));
    assert_eq!(grid.node_count(), 35);
}

/// Map A of the build-stamp cases: open ground split by a wall with a gap.
fn map_a(i: u32, j: u32, out: &mut Vec<FloorSample>) {
    if !(i == 20 && j < 40) {
        out.push(flat(0.0));
    }
}

/// Map B: another wall, and a deck that changes the node count.
fn map_b(i: u32, j: u32, out: &mut Vec<FloorSample>) {
    if j == 30 && i > 8 {
        return;
    }
    out.push(flat(0.0));
    if (40..=45).contains(&i) && (5..=10).contains(&j) {
        out.push(flat(3.0));
    }
}

/// `src` with every column of `cells` emptied.
fn without(
    src: fn(u32, u32, &mut Vec<FloorSample>),
    cells: ([u32; 2], [u32; 2]),
) -> impl ColumnSource {
    FnSource(move |i, j, out| {
        let (min, max) = cells;
        if !(min[0] <= i && i <= max[0] && min[1] <= j && j <= max[1]) {
            src(i, j, out);
        }
    })
}

/// Updates clearance and sector graph built on another grid to `grid` and checks both equal a fresh
/// computation on `grid`, and that the stale graph refused to plan before the update.
fn check_layers_follow(c: &mut Clearance, g: &mut SectorGraph, grid: &NavGrid) {
    let from = grid.node_at(at(2, 2, 0.0)).unwrap();
    let to = grid.node_at(at(60, 60, 0.0)).unwrap();
    let (opts, mut scratch) = (PathOptions::default(), CoarseScratch::default());
    let stale = g.plan(grid, from, to, &opts, &mut scratch);
    assert_eq!((stale.status, stale.expanded), (PathStatus::Unreachable, 0));
    assert!(
        !c.update(grid),
        "another grid's clearance is recomputed in full"
    );
    assert!(!g.update(grid), "another grid's graph is rebuilt in full");
    assert_eq!(*c, Clearance::compute(grid, 8));
    assert_eq!(*g, SectorGraph::build(grid, 16));
    assert_eq!((c.stamp(), g.stamp()), (grid.stamp(), grid.stamp()));
    let plan = g.plan(grid, from, to, &opts, &mut scratch);
    assert_eq!(plan.status, PathStatus::Complete);
}

#[test]
fn layers_built_on_one_grid_recompute_in_full_on_a_freshly_built_other_grid() {
    let a = NavGrid::build(params(64, 64), &FnSource(map_a));
    let (mut c, mut g) = (Clearance::compute(&a, 8), SectorGraph::build(&a, 16));
    let b = NavGrid::build(params(64, 64), &FnSource(map_b));
    assert_eq!(a.generation(), b.generation());
    assert_ne!(a.stamp(), b.stamp());
    check_layers_follow(&mut c, &mut g, &b);
}

#[test]
fn layers_recompute_in_full_on_another_grid_edited_to_their_generation() {
    // Layers at generation 1 against a grid at 2, and at 2 against a grid at 2.
    for edits_on_a in [0, 1] {
        let mut a = NavGrid::build(params(64, 64), &FnSource(map_a));
        let (mut c, mut g) = (Clearance::compute(&a, 8), SectorGraph::build(&a, 16));
        if edits_on_a == 1 {
            let wall = ([30, 10], [30, 20]);
            a.rebuild_region(&without(map_a, wall), wall.0, wall.1);
            assert!(c.update(&a) && g.update(&a));
        }
        let mut b = NavGrid::build(params(64, 64), &FnSource(map_b));
        let wall = ([50, 40], [50, 50]);
        b.rebuild_region(&without(map_b, wall), wall.0, wall.1);
        assert_eq!(b.generation(), 2);
        assert_ne!(a.stamp(), b.stamp());
        check_layers_follow(&mut c, &mut g, &b);
    }
}

#[test]
fn a_box_rebuild_that_moves_nodes_between_columns_drops_the_overlay() {
    let ground = |_i: u32, _j: u32, out: &mut Vec<FloorSample>| out.push(flat(0.0));
    let mut grid = NavGrid::build(params(64, 64), &FnSource(ground));
    // Row-major, (30, 11) lies between the column that gains a node and the one that loses it.
    let mut overlay = NavOverlay::new(grid.node_count());
    overlay.block(grid.node_at(at(30, 11, 0.0)).unwrap().0);
    assert!(grid.set_overlay(Some(overlay)));
    let mut c = Clearance::compute(&grid, 8);
    let mut g = SectorGraph::build(&grid, 16);
    let before = (grid.node_count(), grid.generation());
    let edit = FnSource(|i, j, out: &mut Vec<FloorSample>| match (i, j) {
        (10, 10) => {
            out.push(flat(0.0));
            out.push(flat(3.0));
        }
        (12, 12) => {}
        _ => out.push(flat(0.0)),
    });
    grid.rebuild_region(&edit, [10, 10], [12, 12]);
    assert_eq!(grid.node_count(), before.0, "the total node count holds");
    assert!(
        !grid.has_overlay(),
        "renumbered marks are dropped, never shifted"
    );
    for (i, j) in [(29, 11), (30, 11), (31, 11)] {
        assert!(!grid.is_blocked(grid.node_at(at(i, j, 0.0)).unwrap()));
    }
    assert_eq!(grid.generation(), before.1 + 1);
    c.update(&grid);
    g.update(&grid);
    assert_eq!(c, Clearance::compute(&grid, 8));
    assert_eq!(g, SectorGraph::build(&grid, 16));
}

#[test]
fn a_box_rebuild_that_keeps_every_column_count_keeps_the_overlay() {
    let ground = |_i: u32, _j: u32, out: &mut Vec<FloorSample>| out.push(flat(0.0));
    let mut grid = NavGrid::build(params(64, 64), &FnSource(ground));
    let mut overlay = NavOverlay::new(grid.node_count());
    let marked = grid.node_at(at(30, 11, 0.0)).unwrap();
    overlay.block(marked.0);
    assert!(grid.set_overlay(Some(overlay)));
    let raised = FnSource(|i, j, out: &mut Vec<FloorSample>| {
        out.push(flat(if (10..=12).contains(&i) && (10..=12).contains(&j) {
            0.2
        } else {
            0.0
        }))
    });
    grid.rebuild_region(&raised, [10, 10], [12, 12]);
    assert!(grid.has_overlay() && grid.is_blocked(marked));
}

#[test]
fn two_builds_of_one_source_have_the_same_content() {
    let a = NavGrid::build(params(6, 6), &ramp_source());
    let b = NavGrid::build(params(6, 6), &ramp_source());
    assert!(a.same_content(&b));
}

#[test]
fn a_different_overlay_mark_is_different_content() {
    let src = FnSource(|_i, _j, out| out.push(flat(0.0)));
    let mut a = NavGrid::build(params(4, 4), &src);
    let mut b = NavGrid::build(params(4, 4), &src);
    let mut overlay = NavOverlay::new(a.node_count());
    overlay.cost(5, 2.0);
    assert!(a.set_overlay(Some(overlay.clone())));
    assert!(!a.same_content(&b), "an overlay against none");
    overlay.cost(5, 3.0);
    assert!(b.set_overlay(Some(overlay)));
    assert!(!a.same_content(&b), "cost 2 against cost 3");
}

#[test]
fn a_region_rebuild_that_restores_a_column_has_the_same_content() {
    use std::cell::Cell;
    let wall = Cell::new(false);
    let src = FnSource(|i, j, out| {
        if !(wall.get() && i == 3 && j == 2) {
            out.push(flat(0.0));
        }
    });
    let fresh = NavGrid::build(params(6, 6), &src);
    let mut grid = NavGrid::build(params(6, 6), &src);
    wall.set(true);
    grid.rebuild_region(&src, [2, 1], [4, 3]);
    assert!(!grid.same_content(&fresh));
    wall.set(false);
    grid.rebuild_region(&src, [2, 1], [4, 3]);
    assert!(grid.generation() != fresh.generation());
    assert!(grid.same_content(&fresh));
}

#[test]
fn a_negative_zero_height_is_different_content() {
    let pos = NavGrid::build(params(3, 3), &FnSource(|_i, _j, out| out.push(flat(0.0))));
    let neg = NavGrid::build(params(3, 3), &FnSource(|_i, _j, out| out.push(flat(-0.0))));
    assert!(!pos.same_content(&neg));
}
