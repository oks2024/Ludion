//! The sector bench: a 1024 x 1024 m map at 1 m cells, a 40 m river across it with two 8 m bridges, and
//! scattered hills and woods. Times the grid build, the clearance, the sector graph at the machine's thread
//! count and at one thread, 200 group routes across the river (coarse plan plus the first window), the
//! chokepoints, and one partial rebuild closing a bridge with the clearance and chokepoint updates after it
//! (the chokepoints also in full, which the update must equal); states the heap bytes of the graph, clearance and
//! chokepoints against decision 18's 16 MB. Prints a summary and writes
//! `target/sector-bench-<os>.json`. Times are observation-only (no assert); every route must be complete.
//! Ignored by default; run it explicitly, in release:
//!
//! ```text
//! cargo test -p ludion-nav --release --test sector_bench -- --ignored --nocapture
//! ```

mod common;

use std::path::Path;
use std::time::Instant;

use common::*;
use ludion_core::par;
use ludion_nav::{
    CellRect, Chokepoints, Clearance, CoarseScratch, FloorSample, NavGrid, NodeId, PathOptions,
    PathStatus, SectorGraph, WindowQuery, WindowScratch,
};

const N: u32 = 1024;
const SECTOR: u32 = 32;
/// River rows, no floor except the bridges.
const RIVER: [u32; 2] = [492, 531];
/// Ramp rows each side: eight 0.25 m steps up to the 2.0 m deck.
const RAMP: u32 = 8;
const BRIDGES: [u32; 2] = [300, 700];
const BRIDGE_WIDTH: u32 = 8;
const PLANS: usize = 200;
/// Chokepoint agent width: the 8 m bridges are narrower than it needs.
const CHOKE_WIDTH: f32 = 8.0;
/// Decision 18's ceiling for the sector graph, clearance and chokepoints together.
const HEAP_LIMIT_MB: f64 = 16.0;
/// The rebuild box: a 16 x 16 cells over the first bridge's deck.
const CLOSE_MIN: [u32; 2] = [296, 500];
const CLOSE_MAX: [u32; 2] = [311, 515];

#[allow(clippy::disallowed_methods)]
fn now() -> Instant {
    Instant::now()
}

#[allow(clippy::disallowed_methods)]
fn ms(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1e3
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

/// The floor of column `(i, j)`: ground, a ramp, a bridge deck, or none (river, hill, wood).
fn floor(blocked: &[bool], closed: bool, i: u32, j: u32, out: &mut Vec<FloorSample>) {
    let on_bridge = BRIDGES
        .iter()
        .enumerate()
        .any(|(k, &b)| (b..b + BRIDGE_WIDTH).contains(&i) && !(closed && k == 0));
    let (lo, hi) = (RIVER[0] - RAMP, RIVER[1] + RAMP);
    if (lo..=hi).contains(&j) {
        let y = if j < RIVER[0] {
            0.25 * (j - lo + 1) as f32
        } else if j > RIVER[1] {
            2.0 - 0.25 * (j - RIVER[1]) as f32
        } else {
            2.0
        };
        if on_bridge {
            out.push(flat(y));
        } else if !(RIVER[0]..=RIVER[1]).contains(&j) {
            out.push(flat(0.0));
        }
        return;
    }
    if !blocked[(j * N + i) as usize] {
        out.push(flat(0.0));
    }
}

/// Hills and woods: 8 x 8 blocks covering about 10 % of the map, never near the river.
fn scatter(rng: &mut Lcg) -> Vec<bool> {
    let mut blocked = vec![false; (N * N) as usize];
    let (lo, hi) = (RIVER[0] - RAMP - 8, RIVER[1] + RAMP + 8);
    let mut count = 0usize;
    while count < (N * N) as usize / 10 {
        let (i0, j0) = (rng.below(N - 8), rng.below(N - 8));
        if j0 + 8 > lo && j0 < hi {
            continue;
        }
        for j in j0..j0 + 8 {
            for i in i0..i0 + 8 {
                let c = &mut blocked[(j * N + i) as usize];
                count += usize::from(!*c);
                *c = true;
            }
        }
    }
    blocked
}

fn ground_node(grid: &NavGrid, rng: &mut Lcg, rows: [u32; 2]) -> NodeId {
    loop {
        let (i, j) = (rng.below(N), rows[0] + rng.below(rows[1] - rows[0]));
        if let Some(n) = grid.node_at(at(i, j, 0.0)) {
            return n;
        }
    }
}

/// Nearest-rank percentile of sorted `v`.
fn pct(v: &[f64], p: f64) -> f64 {
    let rank = ((p / 100.0) * v.len() as f64).ceil().max(1.0) as usize;
    v[rank - 1]
}

#[test]
#[ignore = "release-mode benchmark; run explicitly"]
fn sector_bench() {
    let release = !cfg!(debug_assertions);
    let mut rng = Lcg(0x5EC7);
    let blocked = scatter(&mut rng);
    let open = FnSource(|i, j, out| floor(&blocked, false, i, j, out));

    let t = now();
    let mut grid = NavGrid::build(params(N, N), &open);
    let grid_ms = ms(t);
    let t = now();
    let mut clearance = Clearance::compute(&grid, 32);
    let clearance_ms = ms(t);
    let t = now();
    let mut chokepoints = Chokepoints::compute(&grid, &clearance, CHOKE_WIDTH);
    let choke_ms = ms(t);
    let threads = par::threads();
    let t = now();
    let mut graph = SectorGraph::build(&grid, SECTOR);
    let graph_ms = ms(t);
    let t = now();
    let one = par::with_threads(1, || SectorGraph::build(&grid, SECTOR));
    let graph_1t_ms = ms(t);
    assert_eq!(graph, one);
    let portals = graph.portal_count();

    let opts = PathOptions {
        partial: false,
        ..PathOptions::default()
    };
    let query = WindowQuery {
        rect: CellRect::whole(&grid),
        clearance: Some(&clearance),
        clearance_need: 2.0,
        deficit_cost: 4.0,
        opts,
    };
    let (mut coarse, mut window) = (CoarseScratch::default(), WindowScratch::default());
    let mut times = Vec::with_capacity(PLANS);
    let mut expanded = 0u64;
    for _ in 0..PLANS {
        let from = ground_node(&grid, &mut rng, [0, RIVER[0] - RAMP - 16]);
        let to = ground_node(&grid, &mut rng, [RIVER[1] + RAMP + 16, N]);
        let t = now();
        let plan = graph.plan(&grid, from, to, &opts, &mut coarse);
        let w = graph.refine_window(&grid, from, to, coarse.portals(), 3, &query, &mut window);
        times.push(ms(t));
        assert_eq!(plan.status, PathStatus::Complete, "{from:?} -> {to:?}");
        assert_eq!(w.path.status, PathStatus::Complete, "{from:?} -> {to:?}");
        expanded += plan.expanded as u64;
    }
    times.sort_by(f64::total_cmp);
    let (p50, p99, max) = (pct(&times, 50.0), pct(&times, 99.0), *times.last().unwrap());

    let closed = FnSource(|i, j, out| floor(&blocked, true, i, j, out));
    grid.rebuild_region(&closed, CLOSE_MIN, CLOSE_MAX);
    let t = now();
    graph.update(&grid);
    let rebuild_ms = ms(t);
    let t = now();
    clearance.update(&grid);
    let clearance_update_ms = ms(t);
    let t = now();
    let partial = chokepoints.update(&grid, &clearance);
    let choke_update_ms = ms(t);
    let t = now();
    let whole = Chokepoints::compute(&grid, &clearance, CHOKE_WIDTH);
    let choke_close_full_ms = ms(t);
    assert!(
        partial,
        "closing one bridge updates the chokepoints in part"
    );
    assert_eq!(chokepoints, whole);

    let (graph_bytes, clearance_bytes) = (graph.heap_bytes(), clearance.heap_bytes());
    let choke_bytes = chokepoints.heap_bytes();
    let total_bytes = graph_bytes + clearance_bytes + choke_bytes;
    let mb = |b: usize| b as f64 / (1024.0 * 1024.0);
    println!("sector bench, {N} x {N} cells, sector {SECTOR}, {portals} portals");
    println!(
        "  grid build           {grid_ms:>9.3} ms ({} nodes)",
        grid.node_count()
    );
    println!(
        "  clearance (cap 32)   {clearance_ms:>9.3} ms, {:.2} MB",
        mb(clearance_bytes)
    );
    println!(
        "  sector graph         {graph_ms:>9.3} ms at {threads} threads, {graph_1t_ms:.3} ms at 1, {:.2} MB",
        mb(graph_bytes)
    );
    println!(
        "  plan + window x{PLANS}   p50 {p50:.3} ms  p99 {p99:.3} ms  max {max:.3} ms  ({:.0} portals expanded on average)",
        expanded as f64 / PLANS as f64
    );
    println!(
        "  chokepoints (w {CHOKE_WIDTH})  {choke_ms:>9.3} ms, {} found, {:.2} MB",
        chokepoints.list().len(),
        mb(choke_bytes)
    );
    println!("  rebuild 16x16 bridge {rebuild_ms:>9.3} ms");
    println!("  clearance update     {clearance_update_ms:>9.3} ms after the close");
    println!(
        "  chokepoints update   {choke_update_ms:>9.3} ms after the close, {choke_close_full_ms:.3} ms in full"
    );
    println!(
        "  heap total           {:>9.2} MB of {HEAP_LIMIT_MB} MB (graph + clearance + chokepoints)",
        mb(total_bytes)
    );

    let os = std::env::consts::OS;
    let report = format!(
        r#"{{
  "schema_version": 1,
  "os": "{os}",
  "build": "{build}",
  "cells": [{N}, {N}],
  "sector_cells": {SECTOR},
  "nodes": {nodes},
  "portals": {portals},
  "threads": {threads},
  "grid_build_ms": {grid_ms},
  "clearance_ms": {clearance_ms},
  "sector_build_ms": {graph_ms},
  "sector_build_1_thread_ms": {graph_1t_ms},
  "sector_heap_bytes": {graph_bytes},
  "clearance_heap_bytes": {clearance_bytes},
  "chokepoint_ms": {choke_ms},
  "chokepoints": {chokes},
  "chokepoint_heap_bytes": {choke_bytes},
  "heap_total_bytes": {total_bytes},
  "plans": {PLANS},
  "timed": "SectorGraph::plan + the first refine_window (3 sectors, need 2.0, deficit 4.0)",
  "plan_p50_ms": {p50},
  "plan_p99_ms": {p99},
  "plan_max_ms": {max},
  "rebuild_region_16x16_ms": {rebuild_ms},
  "clearance_update_ms": {clearance_update_ms},
  "choke_update_ms": {choke_update_ms},
  "choke_close_full_ms": {choke_close_full_ms}
}}
"#,
        build = if release { "release" } else { "debug" },
        nodes = grid.node_count(),
        chokes = chokepoints.list().len(),
    );
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target")
        .join(format!("sector-bench-{os}.json"));
    std::fs::write(&path, report).expect("writes the bench report");
    println!("  wrote {}", path.display());
}
