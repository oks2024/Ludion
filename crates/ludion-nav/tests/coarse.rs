//! The coarse query: a same-sector route needs no portal, a wall's one gap routes the group through its
//! sector, a blocked node's portal is one-way, a deck is reached only by its ramps, successive windows walk
//! within a stated tolerance of full A*, and a window over a stop band reports the stop.

mod common;

use common::*;
use ludion_nav::{
    CellRect, CoarseScratch, ColumnSource, NavGrid, NavOverlay, NodeId, PathOptions, PathStatus,
    SectorGraph, WindowQuery, WindowScratch, find_path,
};

fn strict() -> PathOptions {
    PathOptions {
        max_expanded: u32::MAX,
        partial: false,
        ..PathOptions::default()
    }
}

fn query(grid: &NavGrid) -> WindowQuery<'static> {
    WindowQuery {
        rect: CellRect::whole(grid),
        clearance: None,
        clearance_need: 0.0,
        deficit_cost: 0.0,
        opts: strict(),
    }
}

fn ground(grid: &NavGrid, i: u32, j: u32) -> NodeId {
    grid.node_at(at(i, j, 0.0)).unwrap()
}

/// The sectors a route enters, in order.
fn entered(graph: &SectorGraph, portals: &[u32]) -> Vec<u32> {
    portals.iter().map(|&p| graph.portal(p).to_sector).collect()
}

#[test]
fn a_route_inside_one_sector_crosses_no_portal_and_costs_what_find_path_does() {
    let grid = NavGrid::build(params(64, 64), &FnSource(|_, _, out| out.push(flat(0.0))));
    let graph = SectorGraph::build(&grid, 16);
    let (from, to) = (ground(&grid, 2, 2), ground(&grid, 10, 12));
    let mut scratch = CoarseScratch::default();
    let plan = graph.plan(&grid, from, to, &strict(), &mut scratch);
    assert_eq!(plan.status, PathStatus::Complete);
    assert!(scratch.portals().is_empty());
    let full = find_path(&grid, from, to, &strict());
    assert!(
        (plan.cost - full.cost).abs() < 1e-4,
        "{} vs {}",
        plan.cost,
        full.cost
    );
}

/// A wall at column 40 with a gap at rows 50..=52 unless `closed`.
fn walled(closed: bool) -> impl ColumnSource {
    FnSource(move |i, j, out| {
        let gap = !closed && (50..=52).contains(&j);
        if i != 40 || gap {
            out.push(flat(0.0));
        }
    })
}

#[test]
fn a_route_around_a_wall_crosses_the_gaps_sector_and_none_once_it_closes() {
    let grid = NavGrid::build(params(64, 64), &walled(false));
    let graph = SectorGraph::build(&grid, 16);
    let (from, to) = (ground(&grid, 5, 5), ground(&grid, 60, 5));
    let mut scratch = CoarseScratch::default();
    let plan = graph.plan(&grid, from, to, &strict(), &mut scratch);
    assert_eq!(plan.status, PathStatus::Complete);
    let gap = graph.sector_of_cell(40, 51);
    assert!(
        entered(&graph, scratch.portals()).contains(&gap),
        "route {:?} misses the gap's sector {gap}",
        entered(&graph, scratch.portals())
    );
    let full = find_path(&grid, from, to, &strict());
    assert!(plan.cost >= full.cost - 1e-3);

    let grid = NavGrid::build(params(64, 64), &walled(true));
    let graph = SectorGraph::build(&grid, 16);
    let (from, to) = (ground(&grid, 5, 5), ground(&grid, 60, 5));
    let plan = graph.plan(&grid, from, to, &strict(), &mut scratch);
    assert_eq!(plan.status, PathStatus::Unreachable);
    assert!(scratch.portals().is_empty());
}

#[test]
fn a_blocked_node_on_a_sector_edge_routes_out_of_it_and_never_back() {
    // Columns 15 and 16 are wall except row 5; the blocked node (15, 5) can be left, never entered.
    let mut grid = NavGrid::build(
        params(32, 32),
        &FnSource(|i, j, out| {
            if !(i == 15 || i == 16) || j == 5 {
                out.push(flat(0.0));
            }
        }),
    );
    let blocked = ground(&grid, 15, 5);
    let mut overlay = NavOverlay::new(grid.node_count());
    overlay.block(blocked.0);
    assert!(grid.set_overlay(Some(overlay)));
    let graph = SectorGraph::build(&grid, 16);
    let far = ground(&grid, 28, 20);
    let mut scratch = CoarseScratch::default();

    let out = graph.plan(&grid, blocked, far, &strict(), &mut scratch);
    assert_eq!(out.status, PathStatus::Complete);
    assert_eq!(
        entered(&graph, scratch.portals())[0],
        graph.sector_of_cell(16, 5)
    );
    let back = graph.plan(&grid, far, blocked, &strict(), &mut scratch);
    assert_eq!(back.status, PathStatus::Unreachable);
    let across = graph.plan(&grid, ground(&grid, 2, 5), far, &strict(), &mut scratch);
    assert_eq!(across.status, PathStatus::Unreachable);
}

/// Open ground with a deck at y 3.0 over `i 10..=40, j 20..=23` and a ramp down to the ground over
/// `i 41..=50` (no ground under the ramp).
fn deck_with_ramp() -> impl ColumnSource {
    FnSource(|i, j, out| {
        let row = (20..=23).contains(&j);
        if row && (41..=50).contains(&i) {
            out.push(flat(3.0 - 0.3 * (i - 40) as f32));
            return;
        }
        out.push(flat(0.0));
        if row && (10..=40).contains(&i) {
            out.push(flat(3.0));
        }
    })
}

#[test]
fn a_goal_on_a_deck_is_reached_through_its_ramp_never_the_bank_below() {
    let grid = NavGrid::build(params(64, 64), &deck_with_ramp());
    let graph = SectorGraph::build(&grid, 16);
    let from = ground(&grid, 5, 40);
    let to = grid.node_at(at(12, 21, 3.0)).unwrap();
    let mut scratch = CoarseScratch::default();
    let plan = graph.plan(&grid, from, to, &strict(), &mut scratch);
    assert_eq!(plan.status, PathStatus::Complete);

    let route = entered(&graph, scratch.portals());
    assert!(
        route.contains(&graph.sector_of_cell(45, 21)),
        "route {route:?} skips the ramp"
    );
    let (goal_sector, deck_region) = graph.region_of(&grid, to);
    let last = graph.portal(*scratch.portals().last().unwrap());
    assert_eq!((last.to_sector, last.to_region), (goal_sector, deck_region));
    let full = find_path(&grid, from, to, &strict());
    assert_eq!(full.status, PathStatus::Complete);
    assert!(plan.cost >= full.cost - 1e-3);
}

struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> u32 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 33) as u32
    }
    fn below(&mut self, n: u32) -> u32 {
        self.next() % n
    }
}

#[test]
fn successive_windows_walk_within_the_stated_tolerance_of_full_a_star() {
    const N: u32 = 128;
    let mut wall = vec![false; (N * N) as usize];
    let mut rng = Lcg(7);
    while wall.iter().filter(|&&w| w).count() < (N * N) as usize * 15 / 100 {
        let (i0, j0) = (rng.below(N - 2), rng.below(N - 2));
        for j in j0..j0 + 3 {
            for i in i0..i0 + 3 {
                wall[(j * N + i) as usize] = true;
            }
        }
    }
    let grid = NavGrid::build(
        params(N, N),
        &FnSource(|i, j, out| {
            if !wall[(j * N + i) as usize] {
                out.push(flat(0.0));
            }
        }),
    );
    let graph = SectorGraph::build(&grid, 16);
    let mut coarse = CoarseScratch::default();
    let mut window = WindowScratch::default();
    let q = query(&grid);
    let (mut pairs, mut worst) = (0, 0.0f32);
    while pairs < 200 {
        let a = NodeId(rng.below(grid.node_count() as u32));
        let b = NodeId(rng.below(grid.node_count() as u32));
        let full = find_path(&grid, a, b, &strict());
        if full.status != PathStatus::Complete || a == b {
            continue;
        }
        pairs += 1;
        let c = full.cost;
        let plan = graph.plan(&grid, a, b, &strict(), &mut coarse);
        assert_eq!(plan.status, PathStatus::Complete, "{a:?} -> {b:?}");
        assert!(plan.cost >= c - 1e-3, "coarse {} below A* {c}", plan.cost);

        let portals = coarse.portals().to_vec();
        let (mut at, mut next, mut walked) = (a, 0, 0.0f32);
        for _ in 0..=portals.len() {
            let w = graph.refine_window(&grid, at, b, &portals[next..], 3, &q, &mut window);
            assert_eq!(
                w.path.status,
                PathStatus::Complete,
                "{a:?} -> {b:?} at {at:?}"
            );
            walked += w.path.cost;
            (at, next) = (w.goal, next + w.consumed);
            if at == b {
                break;
            }
        }
        assert_eq!(at, b, "the windows never reached the goal");
        assert!(
            walked <= 1.2 * c + 2.0,
            "{a:?} -> {b:?}: windows walk {walked}, A* {c}"
        );
        worst = worst.max(walked / c);
    }
    println!("worst window/A* ratio over {pairs} pairs: {worst:.4}");
}

#[test]
fn a_stop_band_across_the_only_corridor_is_one_stop_in_the_pulled_window() {
    // Row 20 is wall except the gap i 5..=7, marked as a stop band.
    let mut grid = NavGrid::build(
        params(64, 64),
        &FnSource(|i, j, out| {
            if j != 20 || (5..=7).contains(&i) {
                out.push(flat(0.0));
            }
        }),
    );
    let mut overlay = NavOverlay::new(grid.node_count());
    for i in 5..=7 {
        overlay.stop(ground(&grid, i, 20).0, 7);
    }
    assert!(grid.set_overlay(Some(overlay)));
    let graph = SectorGraph::build(&grid, 16);
    let (from, to) = (ground(&grid, 5, 5), ground(&grid, 5, 40));
    let mut coarse = CoarseScratch::default();
    let plan = graph.plan(&grid, from, to, &strict(), &mut coarse);
    assert_eq!(plan.status, PathStatus::Complete);
    let mut scratch = WindowScratch::default();
    let w = graph.refine_window(
        &grid,
        from,
        to,
        coarse.portals(),
        3,
        &query(&grid),
        &mut scratch,
    );
    assert_eq!((w.goal, w.path.status), (to, PathStatus::Complete));
    assert_eq!(w.pulled.stops.len(), 1, "{:?}", w.pulled);
    assert_eq!(w.pulled.stops[0].1, 7);
}
