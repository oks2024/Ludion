//! The sector graph: regions split decks from the bank below, one-way links make one-way portals and region
//! edges, portal lists agree across every edge, intra costs match A*, a partial rebuild equals a full one,
//! and the build does not depend on the thread count.

mod common;

use common::*;
use ludion_core::par;
use ludion_nav::{
    ColumnSource, NavGrid, NavOverlay, NodeId, PathOptions, PathStatus, SectorGraph, find_path,
};

fn open() -> impl ColumnSource {
    FnSource(|_i, _j, out| out.push(flat(0.0)))
}

/// Open ground with a deck at y 3.0 over columns `i 10..=40, j 20..=23`.
fn deck_and_bank() -> impl ColumnSource {
    FnSource(|i, j, out| {
        out.push(flat(0.0));
        if (10..=40).contains(&i) && (20..=23).contains(&j) {
            out.push(flat(3.0));
        }
    })
}

fn ground(grid: &NavGrid, i: u32, j: u32) -> NodeId {
    grid.node_at(at(i, j, 0.0)).unwrap()
}

fn deck(grid: &NavGrid, i: u32, j: u32) -> NodeId {
    grid.node_at(at(i, j, 3.0)).unwrap()
}

/// The 8-connected neighbour sectors of `s`.
fn neighbours(graph: &SectorGraph, s: u32) -> Vec<u32> {
    let (sx, sz) = (graph.sectors_x() as i32, graph.sectors_z() as i32);
    let (si, sj) = (s as i32 % sx, s as i32 / sx);
    let mut out = Vec::new();
    for dj in -1..=1 {
        for di in -1..=1 {
            let (ni, nj) = (si + di, sj + dj);
            if (di, dj) != (0, 0) && ni >= 0 && nj >= 0 && ni < sx && nj < sz {
                out.push((nj * sx + ni) as u32);
            }
        }
    }
    out
}

#[test]
fn a_deck_and_the_bank_below_are_different_regions_with_their_own_portals() {
    let grid = NavGrid::build(params(64, 64), &deck_and_bank());
    let graph = SectorGraph::build(&grid, 16);
    let (left, right) = (graph.sector_of_cell(15, 21), graph.sector_of_cell(16, 21));
    assert_ne!(left, right);

    let (deck_r, bank_r) = (
        graph.region_of(&grid, deck(&grid, 16, 21)),
        graph.region_of(&grid, ground(&grid, 16, 21)),
    );
    assert_eq!(deck_r.0, right);
    assert_eq!(bank_r.0, right);
    assert_ne!(deck_r.1, bank_r.1, "deck and bank share a region");

    for (a, b) in [(left, right), (right, left)] {
        let (ai, bi) = if a == left { (15, 16) } else { (16, 15) };
        let deck_from = graph.region_of(&grid, deck(&grid, ai, 21)).1;
        let deck_to = graph.region_of(&grid, deck(&grid, bi, 21)).1;
        let bank_from = graph.region_of(&grid, ground(&grid, ai, 21)).1;
        let bank_to = graph.region_of(&grid, ground(&grid, bi, 21)).1;
        let portals: Vec<_> = graph
            .sector(a)
            .out_portals()
            .iter()
            .filter(|p| p.to_sector == b)
            .collect();
        assert!(
            portals
                .iter()
                .any(|p| (p.from_region, p.to_region) == (deck_from, deck_to)),
            "no deck portal {a} -> {b}"
        );
        assert!(
            portals
                .iter()
                .any(|p| (p.from_region, p.to_region) == (bank_from, bank_to)),
            "no bank portal {a} -> {b}"
        );
        for p in &portals {
            assert_eq!(
                p.from_region == deck_from,
                p.to_region == deck_to,
                "a portal joins deck and bank: {p:?}"
            );
        }
    }
}

#[test]
fn a_blocked_node_on_a_sector_edge_makes_a_one_way_portal() {
    let mut grid = NavGrid::build(params(32, 32), &open());
    let blocked = ground(&grid, 15, 5);
    let mut overlay = NavOverlay::new(grid.node_count());
    overlay.block(blocked.0);
    assert!(grid.set_overlay(Some(overlay)));
    let graph = SectorGraph::build(&grid, 16);

    let (s, region) = graph.region_of(&grid, blocked);
    assert_eq!(s, 0);
    let east = graph.sector_of_cell(16, 5);
    assert!(
        graph
            .sector(0)
            .out_portals()
            .iter()
            .any(|p| p.to_sector == east && p.from_region == region)
    );
    assert!(
        !graph
            .sector(east)
            .out_portals()
            .iter()
            .any(|p| p.to_sector == 0 && p.to_region == region),
        "a portal enters the blocked node"
    );
}

#[test]
fn a_blocked_node_inside_a_sector_has_a_one_way_region_edge() {
    let mut grid = NavGrid::build(params(32, 32), &open());
    let blocked = ground(&grid, 5, 5);
    let mut overlay = NavOverlay::new(grid.node_count());
    overlay.block(blocked.0);
    assert!(grid.set_overlay(Some(overlay)));
    let graph = SectorGraph::build(&grid, 16);

    let (s, region) = graph.region_of(&grid, blocked);
    let around = graph.region_of(&grid, ground(&grid, 6, 5)).1;
    assert_ne!(region, around);
    let sector = graph.sector(s);
    assert_eq!(sector.regions().len(), 2);
    let edges = sector.region_edges();
    assert!(
        edges
            .iter()
            .any(|e| (e.from_region, e.to_region) == (region, around))
    );
    assert!(!edges.iter().any(|e| e.to_region == region));
}

#[test]
fn every_out_portal_list_matches_the_neighbours_in_portal_list() {
    let grid = NavGrid::build(params(64, 64), &deck_and_bank());
    let graph = SectorGraph::build(&grid, 16);
    for s in 0..graph.sector_count() {
        for t in neighbours(&graph, s) {
            let out: Vec<_> = graph
                .sector(s)
                .out_portals()
                .iter()
                .filter(|p| p.to_sector == t)
                .collect();
            let into: Vec<_> = graph
                .sector(t)
                .in_portals()
                .iter()
                .filter(|p| p.from_sector == s)
                .collect();
            assert!(!out.is_empty());
            assert_eq!(out, into, "sectors {s} -> {t}");
        }
    }
}

#[test]
fn intra_costs_equal_find_path_on_open_ground() {
    let grid = NavGrid::build(params(32, 32), &open());
    let graph = SectorGraph::build(&grid, 16);
    let opts = PathOptions::default();
    let mut checked = 0;
    for s in 0..graph.sector_count() {
        let sector = graph.sector(s);
        for (pi, p) in sector.in_portals().iter().enumerate() {
            for (qi, q) in sector.out_portals().iter().enumerate() {
                let cost = sector.intra_cost(pi, qi);
                assert!(cost.is_finite(), "sector {s}: {pi} -> {qi} unreachable");
                let from = graph.node_of(&grid, p.target).unwrap();
                let to = graph.node_of(&grid, q.source).unwrap();
                let path = find_path(&grid, from, to, &opts);
                assert_eq!(path.status, PathStatus::Complete);
                assert!(
                    (cost - path.cost).abs() < 1e-4,
                    "sector {s}: {pi} -> {qi}: intra {cost}, find_path {}",
                    path.cost
                );
                checked += 1;
            }
        }
    }
    assert!(checked > 0);
}

const MIN: [u32; 2] = [28, 44];
const MAX: [u32; 2] = [37, 52];

fn in_box(i: u32, j: u32) -> bool {
    (MIN[0]..=MAX[0]).contains(&i) && (MIN[1]..=MAX[1]).contains(&j)
}

#[test]
fn a_partial_rebuild_equals_a_full_build_after_a_wall() {
    let mut grid = NavGrid::build(params(96, 96), &open());
    let mut graph = SectorGraph::build(&grid, 16);
    let walled = FnSource(|i, j, out| {
        if !in_box(i, j) {
            out.push(flat(0.0));
        }
    });
    grid.rebuild_region(&walled, MIN, MAX);
    graph.update(&grid);
    assert_eq!(graph, SectorGraph::build(&grid, 16));
    assert_eq!(graph.generation(), grid.generation());
}

#[test]
fn a_partial_rebuild_equals_a_full_build_after_a_deck_grows_the_node_count() {
    let mut grid = NavGrid::build(params(96, 96), &open());
    let mut graph = SectorGraph::build(&grid, 16);
    let count = grid.node_count();
    let decked = FnSource(|i, j, out| {
        out.push(flat(0.0));
        if in_box(i, j) {
            out.push(flat(3.0));
        }
    });
    grid.rebuild_region(&decked, MIN, MAX);
    assert!(grid.node_count() > count);
    graph.update(&grid);
    assert_eq!(graph, SectorGraph::build(&grid, 16));
}

#[test]
fn a_partial_rebuild_equals_a_full_build_after_a_block_overlay() {
    let mut grid = NavGrid::build(params(96, 96), &open());
    let mut graph = SectorGraph::build(&grid, 16);
    let mut overlay = NavOverlay::new(grid.node_count());
    for j in MIN[1]..=MAX[1] {
        for i in MIN[0]..=MAX[0] {
            overlay.block(ground(&grid, i, j).0);
        }
    }
    assert!(grid.set_overlay(Some(overlay)));
    graph.update(&grid);
    assert_eq!(graph, SectorGraph::build(&grid, 16));
}

#[test]
fn the_build_does_not_depend_on_the_thread_count() {
    let grid = NavGrid::build(params(64, 64), &deck_and_bank());
    let one = par::with_threads(1, || SectorGraph::build(&grid, 16));
    let eight = par::with_threads(8, || SectorGraph::build(&grid, 16));
    assert_eq!(one, eight);
}

fn decked_box() -> impl ColumnSource {
    FnSource(|i, j, out| {
        out.push(flat(0.0));
        if in_box(i, j) {
            out.push(flat(3.0));
        }
    })
}

fn blocking(grid: &NavGrid, cells: &[(u32, u32)]) -> NavOverlay {
    let mut overlay = NavOverlay::new(grid.node_count());
    for &(i, j) in cells {
        overlay.block(ground(grid, i, j).0);
    }
    overlay
}

#[test]
fn an_update_after_a_rebuild_and_an_overlay_is_partial_and_equals_a_full_build() {
    let mut grid = NavGrid::build(params(96, 96), &open());
    let mut graph = SectorGraph::build(&grid, 16);
    grid.rebuild_region(&decked_box(), MIN, MAX);
    let overlay = blocking(&grid, &[(70, 10)]);
    assert!(grid.set_overlay(Some(overlay)));
    assert!(graph.update(&grid));
    assert_eq!(graph, SectorGraph::build(&grid, 16));
    assert_eq!(graph.generation(), grid.generation());
}

#[test]
fn an_update_after_one_overlay_blocking_two_far_doors_is_partial_and_equals_a_full_build() {
    let mut grid = NavGrid::build(params(96, 96), &open());
    let mut graph = SectorGraph::build(&grid, 16);
    let overlay = blocking(&grid, &[(16, 5), (80, 90)]);
    assert!(grid.set_overlay(Some(overlay)));
    assert!(graph.update(&grid));
    assert_eq!(graph, SectorGraph::build(&grid, 16));
}

#[test]
fn an_update_after_seventeen_changes_falls_back_to_a_full_build() {
    let mut grid = NavGrid::build(params(96, 96), &open());
    let mut graph = SectorGraph::build(&grid, 16);
    for k in 0..17 {
        let overlay = blocking(&grid, &[(40 + k, 20)]);
        assert!(grid.set_overlay(Some(overlay)));
    }
    assert!(!graph.update(&grid));
    assert_eq!(graph, SectorGraph::build(&grid, 16));
}

#[test]
fn an_update_after_a_rebuild_that_drops_the_overlay_equals_a_full_build() {
    let mut grid = NavGrid::build(params(96, 96), &open());
    let overlay = blocking(&grid, &[(4, 90), (90, 4)]);
    assert!(grid.set_overlay(Some(overlay)));
    let mut graph = SectorGraph::build(&grid, 16);
    let before = grid.node_count();
    grid.rebuild_region(&decked_box(), MIN, MAX);
    assert!(grid.node_count() > before && !grid.has_overlay());
    graph.update(&grid);
    assert_eq!(graph, SectorGraph::build(&grid, 16));
}
