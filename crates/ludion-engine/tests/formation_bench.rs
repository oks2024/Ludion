//! The formation bench: the full 1024 x 1024 m river valley of `formation_scenario` (20 units of 100)
//! measured against `Plan/formations-and-group-movement.md` decision 18.
//!
//! It measures the coarse layer (built directly at the default thread count and at 1 thread, and as
//! paid in-engine at load and at restore, as the `nav_update` difference between the army's world and
//! a grid-only twin; heap bytes), the group plan cost (one plan a tick under a goal swapper, split
//! into river crossings and same-bank plans), the steady per-tick cost of `nav_group_step`,
//! `formation_step` and `nav_steer` at 1 thread and the default count (there in `STEP_LAPS` laps,
//! the step limit gating the median of their medians), the window searches of the sampled plans,
//! the slot solve at 100 and 256 members, a chokepoint recompute after a blocker change, the span
//! corridor's size and the largest hashed route.
//!
//! Decision 18's limits are inline asserted sub-budgets (release only). The plan limit gates the
//! plan's own cost: a planning tick's `nav_group_step` lap less the no-plan ticks' p50 (the anchor
//! walk), since the planner is private and the sim keeps no wall clock. A limit listed in `OWED`
//! prints its breach as owed instead of failing. The plan-cost engine's
//! `profile_engine` report is checked against `budgets/pinned-<box>-formations.toml` when the
//! platform is pinned and the file exists. Prints a table and writes `target/formation-bench-<os>.json`.
//! Ignored by default; run it explicitly, in release, on each pinned machine:
//!
//! ```text
//! cargo test -p ludion-engine --release --test it -- formation_bench::needs_gpu_formation_bench --ignored --nocapture
//! ```
//!
//! The wall-clock spans are observation-only and never feed sim state.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ludion_core::ids::EntityId;
use ludion_core::par;
use ludion_engine::components::{GroupRouteStatus, NavGroup, NavGroupRoute};
use ludion_engine::{
    Engine, Nav, NavConfig, ProfileReport, check_budget, formation, nav_group_step, nav_update,
    profile_engine,
};
use ludion_nav::{
    CellRect, Chokepoints, Clearance, CoarseScratch, NavGrid, NodeId, PathOptions, PathStatus,
    SectorGraph, WindowQuery, WindowScratch,
};
use ludion_protocol::Command;
use ludion_protocol::command::EngineRestoreParams;
use ludion_slots::{AssignScratch, Layout, assign, slot_offsets};
use serde_json::{Value, json};

use crate::bench_rows::platform_budget;
use crate::crowd_bench::adapter;
use crate::formation::SPACING;
use crate::formation_scenario::{Army, Lcg, Scale, SystemFn, scenario_nav, scenario_with, valley};
use crate::nav::{scene, snapshot_of};
use crate::nav_group::spawn_blocker;

/// Decision 18: the in-engine coarse build at load, in milliseconds.
const COARSE_BUILD_LIMIT_MS: f64 = 250.0;
/// Decision 18: the coarse layer's heap (clearance, sector graph and chokepoints), in MB.
const COARSE_HEAP_LIMIT_MB: f64 = 16.0;
/// Decision 18: one group plan's p99, in milliseconds.
const PLAN_LIMIT_MS: f64 = 1.5;
/// Decision 18: the median of `nav_group_step` + `formation_step` per tick at the default thread
/// count, in milliseconds.
const STEP_LIMIT_MS: f64 = 1.0;
/// Decision 18: one hashed `NavGroupRoute`, in KB.
const ROUTE_LIMIT_KB: f64 = 16.0;
/// Decision-18 limits the Driver parked as owed (`Plan/crowd-frame-cost.md`): a breach is printed
/// and does not fail, and a pass fails until the name is removed here.
const OWED: &[&str] = &["plan_p99"];

const SCHEMA_VERSION: u32 = 3;
const WARMUP: usize = 120;
const MEASURED: usize = 600;
/// Back-to-back laps of `MEASURED` ticks at the default thread count; the step limit gates the
/// median of their medians, so one noisy lap cannot flip it. Lap medians spread about ±3% within a
/// run on the pinned 3090; 11 laps hold the median's standard error near 1%, where 5 left it near
/// 1.5%.
const STEP_LAPS: usize = 11;
/// Fresh engines per in-engine coarse measurement.
const LOAD_RUNS: usize = 3;
const DIRECT_RUNS: usize = 5;
/// The goal swapper's period, in ticks.
const SWAP_EVERY: u64 = 90;
const PLAN_SAMPLES: usize = 200;
const SLOT_REPS: usize = 200;
const CHOKE_REPS: usize = 10;
const PROFILE_FRAMES: u64 = 600;
const PROFILE_WARMUP: u64 = 60;
const NOTES: &str = "The scenario's arrival time is set by bridge throughput, not by these costs: \
    one 8 m bridge per side carries its side's 100-member units one at a time, about 1,500 ticks a \
    unit (plan 24's measurement).";

#[allow(clippy::disallowed_methods)]
fn now() -> Instant {
    Instant::now()
}

#[allow(clippy::disallowed_methods)]
fn lap(start: Instant) -> Duration {
    start.elapsed()
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1_000.0
}

/// Nearest-rank percentile of `v`, sorted ascending.
fn pct(v: &[f64], p: f64) -> f64 {
    let rank = ((p / 100.0) * v.len() as f64).ceil().max(1.0) as usize;
    v[rank - 1]
}

/// p50, p99 and worst of one sample set, in milliseconds.
#[derive(Clone, Copy)]
struct Stats {
    p50: f64,
    p99: f64,
    max: f64,
}

impl Stats {
    fn of(samples: &[f64]) -> Self {
        assert!(!samples.is_empty(), "no samples");
        let mut s = samples.to_vec();
        s.sort_by(f64::total_cmp);
        Stats {
            p50: pct(&s, 50.0),
            p99: pct(&s, 99.0),
            max: s[s.len() - 1],
        }
    }

    fn json(self) -> Value {
        json!({ "p50_ms": self.p50, "p99_ms": self.p99, "max_ms": self.max })
    }
}

fn median(samples: &[f64]) -> f64 {
    Stats::of(samples).p50
}

type Laps = Arc<Mutex<Vec<Duration>>>;

fn timed(laps: &Laps, system: SystemFn) -> SystemFn {
    let laps = Arc::clone(laps);
    Box::new(move |world, ctx| {
        let t = now();
        system(world, ctx);
        laps.lock().unwrap().push(lap(t));
    })
}

/// One lap list per timed system.
#[derive(Clone, Default)]
struct Clock {
    nav_update: Laps,
    nav_group_step: Laps,
    formation_step: Laps,
    nav_steer: Laps,
}

impl Clock {
    fn laps(&self, name: &str) -> &Laps {
        match name {
            "nav_update" => &self.nav_update,
            "nav_group_step" => &self.nav_group_step,
            "formation_step" => &self.formation_step,
            "nav_steer" => &self.nav_steer,
            other => panic!("no clock for {other}"),
        }
    }

    fn wrap(&self) -> impl Fn(&'static str, SystemFn) -> SystemFn {
        let clock = self.clone();
        move |name, system| timed(clock.laps(name), system)
    }

    fn ms(&self, name: &str) -> Vec<f64> {
        self.laps(name)
            .lock()
            .unwrap()
            .iter()
            .map(|&d| ms(d))
            .collect()
    }

    fn last(&self, name: &str) -> f64 {
        ms(*self.laps(name).lock().unwrap().last().expect("a lap"))
    }

    fn clear(&self) {
        for name in [
            "nav_update",
            "nav_group_step",
            "formation_step",
            "nav_steer",
        ] {
            self.laps(name).lock().unwrap().clear();
        }
    }
}

fn nav(engine: &Engine) -> &Nav {
    engine.world().resource::<Nav>().unwrap()
}

fn grid(engine: &Engine) -> &NavGrid {
    nav(engine).grid().expect("a grid")
}

fn grid_state(engine: &Engine) -> (u64, u64) {
    let g = grid(engine);
    (g.generation(), g.stamp())
}

fn army_engine(scale: &Scale, clock: &Clock) -> (Engine, Army) {
    scenario_with(scale, scenario_nav(scale), None, clock.wrap())
}

/// The valley with no `NavGroup`: `nav_update` builds the grid only.
fn grid_only(scale: &Scale, clock: &Clock) -> Engine {
    let mut engine = Engine::builder()
        .components(formation::register)
        .nav(scenario_nav(scale))
        .system("nav_update", timed(&clock.nav_update, Box::new(nav_update)))
        .build()
        .expect("boots");
    engine
        .load_inline_scene(&scene(&valley(scale, scale.seed)))
        .unwrap();
    engine
}

// ---- coarse layer ----

struct Layers {
    clearance: Clearance,
    graph: SectorGraph,
    chokepoints: Chokepoints,
}

/// Builds the coarse layers as `Coarse::build` does; returns them with each layer's time.
fn build_layers(grid: &NavGrid, config: &NavConfig) -> (Layers, [f64; 3]) {
    let t = now();
    let clearance = Clearance::compute(grid, config.sector_cells);
    let clearance_ms = ms(lap(t));
    let t = now();
    let chokepoints = Chokepoints::compute(grid, &clearance, config.chokepoint_width);
    let choke_ms = ms(lap(t));
    let t = now();
    let graph = SectorGraph::build(grid, config.sector_cells);
    let graph_ms = ms(lap(t));
    (
        Layers {
            clearance,
            graph,
            chokepoints,
        },
        [clearance_ms, choke_ms, graph_ms],
    )
}

/// Median total and per-layer build times over `DIRECT_RUNS` builds.
fn direct(grid: &NavGrid, config: &NavConfig) -> Value {
    let runs: Vec<[f64; 3]> = (0..DIRECT_RUNS)
        .map(|_| build_layers(grid, config).1)
        .collect();
    let col = |i: usize| median(&runs.iter().map(|r| r[i]).collect::<Vec<_>>());
    let total = median(&runs.iter().map(|r| r.iter().sum()).collect::<Vec<_>>());
    json!({
        "total_ms": total,
        "clearance_ms": col(0),
        "chokepoints_ms": col(1),
        "sector_graph_ms": col(2),
    })
}

/// The building tick's `nav_update` at load (the grid is not built on the first tick, so the
/// worst lap until it exists), the restore (execute plus the first tick) and that tick's
/// `nav_update`, in milliseconds, for one fresh engine with or without the army.
fn load_and_restore(scale: &Scale, groups: bool) -> [f64; 3] {
    let clock = Clock::default();
    let mut engine = if groups {
        army_engine(scale, &clock).0
    } else {
        let mut engine = grid_only(scale, &clock);
        for _ in 0..10 {
            engine.advance_live();
            if nav(&engine).grid().is_some() {
                break;
            }
        }
        engine
    };
    assert!(
        nav(&engine).grid().is_some(),
        "the grid is built within 10 ticks"
    );
    let load = clock.ms("nav_update").into_iter().fold(0.0, f64::max);
    let snapshot = snapshot_of(&mut engine);
    clock.clear();
    let t = now();
    engine
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .unwrap();
    engine.advance_live();
    let restore = ms(lap(t));
    [load, restore, clock.last("nav_update")]
}

struct Coarse {
    json: Value,
    load_ms: f64,
    heap_mb: f64,
    corridor: Value,
}

fn coarse(scale: &Scale) -> Coarse {
    let config = scenario_nav(scale);
    let with: Vec<[f64; 3]> = (0..LOAD_RUNS)
        .map(|_| load_and_restore(scale, true))
        .collect();
    let without: Vec<[f64; 3]> = (0..LOAD_RUNS)
        .map(|_| load_and_restore(scale, false))
        .collect();
    let med = |runs: &[[f64; 3]], i: usize| median(&runs.iter().map(|r| r[i]).collect::<Vec<_>>());
    let load_ms = med(&with, 0) - med(&without, 0);

    let clock = Clock::default();
    let (engine, _) = army_engine(scale, &clock);
    let grid = grid(&engine).clone();
    let (layers, _) = build_layers(&grid, &config);
    assert!(
        Some(&layers.graph) == nav(&engine).sector_graph(""),
        "the directly built sector graph is the engine's"
    );
    let heap = [
        layers.clearance.heap_bytes(),
        layers.graph.heap_bytes(),
        layers.chokepoints.heap_bytes(),
    ];
    let heap_total: usize = heap.iter().sum();
    let heap_mb = heap_total as f64 / (1024.0 * 1024.0);
    let default_threads = direct(&grid, &config);
    let one_thread = par::with_threads(1, || direct(&grid, &config));

    let corridor = corridor(&grid, &layers.chokepoints);
    let json = json!({
        "direct": { "default_threads": default_threads, "one_thread": one_thread },
        "in_engine": {
            "runs": LOAD_RUNS,
            "load_nav_update_with_groups_ms": med(&with, 0),
            "load_nav_update_grid_only_ms": med(&without, 0),
            "load_coarse_ms": load_ms,
            "restore_with_groups_ms": med(&with, 1),
            "restore_grid_only_ms": med(&without, 1),
            "restore_coarse_ms": med(&with, 1) - med(&without, 1),
            "restore_nav_update_with_groups_ms": med(&with, 2),
            "restore_nav_update_grid_only_ms": med(&without, 2),
        },
        "heap_bytes": {
            "clearance": heap[0],
            "sector_graph": heap[1],
            "chokepoints": heap[2],
            "total": heap_total,
            "total_mb": heap_mb,
        },
    });
    Coarse {
        json,
        load_ms,
        heap_mb,
        corridor,
    }
}

/// Centre-line nodes against corridor nodes of every span.
fn corridor(grid: &NavGrid, chokepoints: &Chokepoints) -> Value {
    let (mut centre, mut corridor) = (0usize, 0usize);
    for n in 0..grid.node_count() {
        let n = NodeId(n as u32);
        if chokepoints.chokepoint_at(grid, n).is_some() {
            centre += 1;
        } else if chokepoints.span_at(grid, n).is_some() {
            corridor += 1;
        }
    }
    json!({
        "chokepoints": chokepoints.list().len(),
        "centre_nodes": centre,
        "corridor_nodes": corridor,
        "ratio": corridor as f64 / centre.max(1) as f64,
    })
}

// ---- plans and steady ticks ----

/// Every 90 ticks, swaps each unit's point goal with its mirror across the river.
fn goal_swapper(map: f32) -> SystemFn {
    Box::new(move |world, ctx| {
        if ctx.frame.0 == 0 || ctx.frame.0 % SWAP_EVERY != 0 {
            return;
        }
        let ids: Vec<EntityId> = world
            .query_ids::<(&NavGroup,)>()
            .filter(|(_, (g,))| g.goal.at.is_some())
            .map(|(id, _)| id)
            .collect();
        for id in ids {
            let group = world.get_mut::<NavGroup>(id).unwrap().unwrap();
            if let Some(at) = group.goal.at.as_mut() {
                at[2] = map - at[2];
            }
        }
    })
}

struct Plans {
    engine: Engine,
    planning: Stats,
    /// The planning laps less `idle_p50`: the plan's own cost.
    own: Stats,
    /// Planning laps of plans whose goal is across the river from the anchor, then on its bank.
    crossing: Vec<f64>,
    same_bank: Vec<f64>,
    /// The split plans' anchor, goal and whether they cross the river.
    ends: Vec<([f32; 3], [f32; 3], bool)>,
    idle_p50: f64,
    ticks: usize,
}

/// Every route's unit, whether it waits for a plan or window, goal and anchor.
fn route_ends(engine: &mut Engine) -> Vec<(EntityId, bool, [f32; 3], [f32; 3])> {
    engine
        .world_mut()
        .query_ids::<(&NavGroupRoute,)>()
        .map(|(id, (r,))| (id, r.planning_since.is_some(), r.goal, r.anchor))
        .collect()
}

/// Laps of `samples` as stats, with their own cost less `idle_p50`, as JSON.
fn split_json(samples: &[f64], idle_p50: f64) -> Value {
    if samples.is_empty() {
        return json!({ "samples": 0 });
    }
    let own: Vec<f64> = samples.iter().map(|l| l - idle_p50).collect();
    json!({
        "samples": samples.len(),
        "lap": Stats::of(samples).json(),
        "own": Stats::of(&own).json(),
    })
}

/// The plan-cost engine: one plan a tick, goals swapped every `SWAP_EVERY` ticks, run until
/// `PLAN_SAMPLES` single-plan ticks.
fn plans(scale: &Scale) -> Plans {
    let clock = Clock::default();
    let config = NavConfig {
        max_group_plans_per_tick: 1,
        ..scenario_nav(scale)
    };
    let (mut engine, _) = scenario_with(scale, config, Some(goal_swapper(scale.map)), clock.wrap());
    let (mut planning, mut idle) = (Vec::new(), Vec::new());
    let (mut crossing, mut same_bank, mut split) = (Vec::new(), Vec::new(), Vec::new());
    let bank = |p: [f32; 3]| p[2] > 0.5 * scale.map;
    let mut ticks = 0;
    while planning.len() < PLAN_SAMPLES {
        assert!(
            ticks < 40 * SWAP_EVERY as usize,
            "{} plans in {ticks} ticks",
            planning.len()
        );
        let before = nav(&engine).group_plans();
        let ends = route_ends(&mut engine);
        engine.advance_live();
        let lap = clock.last("nav_group_step");
        match nav(&engine).group_plans() - before {
            0 => idle.push(lap),
            1 => {
                planning.push(lap);
                // The planned unit is the one whose wait ended this tick, split by its anchor's
                // bank before the plan and its goal's after. A tick that served more than one
                // wait, or a unit's first plan (no route before it), is left out of the split.
                let after = route_ends(&mut engine);
                let served: Vec<_> = ends
                    .iter()
                    .filter(|e| e.1)
                    .filter_map(|&(id, _, _, anchor)| {
                        let &(_, waits, goal, _) = after.iter().find(|e| e.0 == id)?;
                        (!waits).then_some((anchor, goal))
                    })
                    .collect();
                if let [(anchor, goal)] = served[..] {
                    split.push((anchor, goal, bank(anchor) != bank(goal)));
                    if bank(anchor) == bank(goal) {
                        same_bank.push(lap);
                    } else {
                        crossing.push(lap);
                    }
                }
            }
            n => panic!("{n} plans in one tick under max_group_plans_per_tick 1"),
        }
        ticks += 1;
    }
    let idle_p50 = median(&idle);
    let own: Vec<f64> = planning.iter().map(|l| l - idle_p50).collect();
    Plans {
        engine,
        planning: Stats::of(&planning),
        own: Stats::of(&own),
        crossing,
        same_bank,
        ends: split,
        idle_p50,
        ticks,
    }
}

/// One window search per split plan, run directly on the plan-cost engine's grid and sector graph:
/// the first window of a fresh coarse route from the anchor to the goal (crossings at
/// `group_window_sectors + 2`, as the pre-sized window, same-bank plans at `group_window_sectors`),
/// through `refine_window` over its sectors' box, the pull included. No clearance cost. Expanded
/// nodes and milliseconds, crossing and same-bank.
fn window_searches(engine: &Engine, ends: &[([f32; 3], [f32; 3], bool)]) -> Value {
    let (grid, config) = (grid(engine), nav(engine).config());
    let graph = nav(engine).sector_graph("").expect("a sector graph");
    let opts = PathOptions {
        partial: false,
        ..PathOptions::default()
    };
    let query = WindowQuery {
        rect: CellRect::whole(grid),
        clearance: None,
        clearance_need: 0.0,
        deficit_cost: 0.0,
        opts,
    };
    let (mut coarse, mut scratch) = (CoarseScratch::default(), WindowScratch::default());
    let mut out = serde_json::Map::new();
    for (label, cross) in [("crossing", true), ("same_bank", false)] {
        let sectors = config.group_window_sectors + if cross { 2 } else { 0 };
        let (mut expanded, mut laps) = (Vec::new(), Vec::new());
        for &(anchor, goal, _) in ends.iter().filter(|e| e.2 == cross) {
            let (Some(from), Some(to)) = (grid.node_at(anchor), grid.node_at(goal)) else {
                continue;
            };
            if graph.plan(grid, from, to, &opts, &mut coarse).status != PathStatus::Complete {
                continue;
            }
            let portals = coarse.portals().to_vec();
            let t = now();
            let w = graph.refine_window(grid, from, to, &portals, sectors, &query, &mut scratch);
            laps.push(ms(lap(t)));
            expanded.push(w.path.expanded as f64);
        }
        if expanded.is_empty() {
            out.insert(label.into(), json!({ "samples": 0 }));
            continue;
        }
        let nodes = Stats::of(&expanded);
        out.insert(
            label.into(),
            json!({
                "samples": expanded.len(),
                "sectors": sectors,
                "expanded": { "p50": nodes.p50, "p99": nodes.p99, "max": nodes.max },
                "search": Stats::of(&laps).json(),
            }),
        );
    }
    Value::Object(out)
}

struct Steady {
    threads: usize,
    nav_group_step: Stats,
    formation_step: Stats,
    nav_steer: Stats,
    sum: Stats,
    /// Each lap's median of the sum.
    lap_medians: Vec<f64>,
    route_bytes: usize,
    to_following: usize,
}

impl Steady {
    fn json(&self) -> Value {
        json!({
            "threads": self.threads,
            "ticks_until_all_following": self.to_following,
            "warmup": WARMUP,
            "measured": MEASURED,
            "laps": self.lap_medians.len(),
            "nav_group_step": self.nav_group_step.json(),
            "formation_step": self.formation_step.json(),
            "nav_steer": self.nav_steer.json(),
            "nav_group_step_plus_formation_step": self.sum.json(),
            "sum_lap_medians_ms": self.lap_medians,
            "sum_median_of_lap_medians_ms": self.step_median(),
            "sum_lap_median_min_ms": self.lap_medians.iter().copied().fold(f64::INFINITY, f64::min),
            "sum_lap_median_max_ms": self.lap_medians.iter().copied().fold(0.0, f64::max),
        })
    }

    /// The median of the laps' medians of `nav_group_step` + `formation_step`.
    fn step_median(&self) -> f64 {
        median(&self.lap_medians)
    }
}

fn status(engine: &Engine, unit: EntityId) -> GroupRouteStatus {
    engine
        .world()
        .get::<NavGroupRoute>(unit)
        .unwrap()
        .map(|r| r.status)
        .expect("a route")
}

/// The steady march at `threads`: once every unit is `Following`, `WARMUP` ticks, then `laps` laps
/// of `MEASURED` ticks back to back on the same engine.
fn steady(scale: &Scale, threads: usize, laps: usize) -> Steady {
    par::with_threads(threads, || {
        let clock = Clock::default();
        let (mut engine, army) = army_engine(scale, &clock);
        let mut to_following = 0;
        while !army
            .units
            .iter()
            .all(|&u| status(&engine, u) == GroupRouteStatus::Following)
        {
            assert!(
                to_following < 1_200,
                "every unit is following within 1,200 ticks"
            );
            engine.advance_live();
            to_following += 1;
        }
        for _ in 0..WARMUP {
            engine.advance_live();
        }
        clock.clear();
        let mut route_bytes = 0;
        for _ in 0..MEASURED * laps {
            engine.advance_live();
            for &u in &army.units {
                let route = engine.world().get::<NavGroupRoute>(u).unwrap().unwrap();
                route_bytes = route_bytes.max(serde_json::to_vec(route).unwrap().len());
            }
        }
        let [g, f, s] = ["nav_group_step", "formation_step", "nav_steer"].map(|n| clock.ms(n));
        let ticks = MEASURED * laps;
        assert!(g.len() == ticks && f.len() == ticks && s.len() == ticks);
        let sum: Vec<f64> = g.iter().zip(&f).map(|(a, b)| a + b).collect();
        Steady {
            threads,
            nav_group_step: Stats::of(&g),
            formation_step: Stats::of(&f),
            nav_steer: Stats::of(&s),
            sum: Stats::of(&sum),
            lap_medians: sum.chunks(MEASURED).map(median).collect(),
            route_bytes,
            to_following,
        }
    })
}

// ---- small measurements ----

/// `SLOT_REPS` solves of `n` slots on a warm scratch: agents scattered over the block's square, or
/// on the block's own offsets turned 180 degrees.
fn slot_solve(n: usize, files: u32, about_face: bool) -> Stats {
    let slots = slot_offsets(&Layout::Block { files }, SPACING, n).unwrap();
    let agents: Vec<[f32; 2]> = if about_face {
        slots.iter().map(|s| [-s[0], -s[1]]).collect()
    } else {
        let lo = slots
            .iter()
            .fold([f32::MAX; 2], |m, s| [m[0].min(s[0]), m[1].min(s[1])]);
        let hi = slots
            .iter()
            .fold([f32::MIN; 2], |m, s| [m[0].max(s[0]), m[1].max(s[1])]);
        let side = (hi[0] - lo[0]).max(hi[1] - lo[1]);
        let mut lcg = Lcg(n as u64);
        (0..n)
            .map(|_| {
                [
                    lcg.range(lo[0], lo[0] + side),
                    lcg.range(lo[1], lo[1] + side),
                ]
            })
            .collect()
    };
    let mut scratch = AssignScratch::default();
    assign(&slots, &agents, &mut scratch).unwrap();
    let laps: Vec<f64> = (0..SLOT_REPS)
        .map(|_| {
            let t = now();
            assign(&slots, &agents, &mut scratch).unwrap();
            ms(lap(t))
        })
        .collect();
    Stats::of(&laps)
}

fn slots() -> Value {
    let mut out = serde_json::Map::new();
    for (n, files) in [(100, 10), (256, 16)] {
        for (case, about_face) in [("scatter", false), ("about_face", true)] {
            out.insert(
                format!("n{n}_{case}"),
                slot_solve(n, files, about_face).json(),
            );
        }
    }
    Value::Object(out)
}

/// Advances until the grid's `(generation, stamp)` moves, at most 3 ticks; that tick's `nav_update`.
fn changed_tick(engine: &mut Engine, clock: &Clock) -> f64 {
    let before = grid_state(engine);
    for _ in 0..3 {
        engine.advance_live();
        if grid_state(engine) != before {
            return clock.last("nav_update");
        }
    }
    panic!("the blocker change reached the grid within 3 ticks");
}

/// One standing unit on the valley; a `NavBlocker` closes the west bridge deck's middle, then opens.
fn blocker(scale: &Scale) -> Value {
    let clock = Clock::default();
    let config = scenario_nav(scale);
    let mut engine = Engine::builder()
        .components(formation::register)
        .nav(config.clone())
        .system("nav_update", timed(&clock.nav_update, Box::new(nav_update)))
        .system("nav_group_step", nav_group_step)
        .build()
        .expect("boots");
    engine
        .load_inline_scene(&scene(&valley(scale, scale.seed)))
        .unwrap();
    let at = scale.placements()[0].start;
    let world = engine.world_mut();
    let unit = world.spawn();
    world
        .insert(
            unit,
            ludion_engine::Transform {
                translation: at,
                ..ludion_engine::Transform::default()
            },
        )
        .unwrap();
    let group = serde_json::from_value::<NavGroup>(json!({ "goal": { "at": at } })).unwrap();
    world.insert(unit, group).unwrap();
    for _ in 0..10 {
        engine.advance_live();
    }
    clock.clear();
    for _ in 0..60 {
        engine.advance_live();
    }
    let steady = median(&clock.ms("nav_update"));
    let chokepoints_open = nav_chokepoints(&engine, &config);

    let deck = [scale.bridge_x(0), 1.0, 0.5 * scale.map];
    let id = spawn_blocker(engine.world_mut(), deck, [2.0, 1.0, 2.0]);
    let close = changed_tick(&mut engine, &clock);
    let grid = grid(&engine).clone();
    let clearance = Clearance::compute(&grid, config.sector_cells);
    let mut chokepoints_closed = 0;
    let laps: Vec<f64> = (0..CHOKE_REPS)
        .map(|_| {
            let t = now();
            let c = Chokepoints::compute(&grid, &clearance, config.chokepoint_width);
            let took = ms(lap(t));
            chokepoints_closed = c.list().len();
            took
        })
        .collect();
    engine.world_mut().despawn(id).unwrap();
    let reopen = changed_tick(&mut engine, &clock);
    json!({
        "steady_nav_update_ms": steady,
        "close_nav_update_ms": close,
        "reopen_nav_update_ms": reopen,
        "chokepoints_compute_ms": median(&laps),
        "chokepoints_open": chokepoints_open,
        "chokepoints_closed": chokepoints_closed,
    })
}

fn nav_chokepoints(engine: &Engine, config: &NavConfig) -> usize {
    let grid = grid(engine);
    let clearance = Clearance::compute(grid, config.sector_cells);
    Chokepoints::compute(grid, &clearance, config.chokepoint_width)
        .list()
        .len()
}

// ---- output ----

fn system_row(report: &ProfileReport, name: &str) -> (f64, f64) {
    report
        .sim
        .systems
        .iter()
        .find(|s| s.name == name)
        .map(|s| (s.median_ms, s.tail.as_ref().map_or(0.0, |t| t.max_ms)))
        .unwrap_or_else(|| panic!("the report times {name}"))
}

fn stats_row(name: &str, s: Stats) {
    println!(
        "    {name:<36} p50 {:>8.3}  p99 {:>8.3}  max {:>8.3} ms",
        s.p50, s.p99, s.max
    );
}

#[test]
#[ignore = "release-mode benchmark; run explicitly"]
fn needs_gpu_formation_bench() {
    let adapter = match adapter() {
        Ok(adapter) => adapter,
        Err(d) if ludion_core::require_gpu::is_no_adapter(std::slice::from_ref(&d)) => {
            eprintln!("SKIPPED formation_bench: no GPU adapter");
            return;
        }
        Err(d) => panic!("renderer init failed: {d:?}"),
    };
    let release = !cfg!(debug_assertions);
    let threads = par::threads();
    let scale = Scale::full();
    let units = scale.units_per_side * 2;
    let coarse = coarse(&scale);
    let one = steady(&scale, 1, 1);
    let many = steady(&scale, threads, STEP_LAPS);
    let route_bytes = one.route_bytes.max(many.route_bytes);
    let slots = slots();
    let blocker = blocker(&scale);
    let mut plans = plans(&scale);
    let windows = window_searches(&plans.engine, &plans.ends);
    let report = profile_engine(
        &mut plans.engine,
        "formation-valley".into(),
        PROFILE_FRAMES,
        PROFILE_WARMUP,
    )
    .expect("profiles the valley");

    println!(
        "formation bench: {}, {threads} threads, {}, {} m valley, {units} units of {}",
        adapter["name"].as_str().unwrap_or_default(),
        if release { "release" } else { "debug" },
        scale.map,
        scale.members,
    );
    println!("  coarse layer");
    for (label, key) in [
        ("default threads", "default_threads"),
        ("1 thread", "one_thread"),
    ] {
        let d = &coarse.json["direct"][key];
        println!(
            "    direct build, {label:<16} {:>8.3} ms (clearance {:.3}, chokepoints {:.3}, sectors {:.3})",
            d["total_ms"].as_f64().unwrap(),
            d["clearance_ms"].as_f64().unwrap(),
            d["chokepoints_ms"].as_f64().unwrap(),
            d["sector_graph_ms"].as_f64().unwrap(),
        );
    }
    let e = &coarse.json["in_engine"];
    println!(
        "    in-engine load      {:>8.3} ms (nav_update {:.3} with groups, {:.3} grid only; limit {COARSE_BUILD_LIMIT_MS})",
        coarse.load_ms,
        e["load_nav_update_with_groups_ms"].as_f64().unwrap(),
        e["load_nav_update_grid_only_ms"].as_f64().unwrap(),
    );
    println!(
        "    in-engine restore   {:>8.3} ms (restore + tick {:.3} with groups, {:.3} grid only; nav_update {:.3} / {:.3})",
        e["restore_coarse_ms"].as_f64().unwrap(),
        e["restore_with_groups_ms"].as_f64().unwrap(),
        e["restore_grid_only_ms"].as_f64().unwrap(),
        e["restore_nav_update_with_groups_ms"].as_f64().unwrap(),
        e["restore_nav_update_grid_only_ms"].as_f64().unwrap(),
    );
    println!(
        "    heap                {:>8.3} MB (limit {COARSE_HEAP_LIMIT_MB})",
        coarse.heap_mb
    );
    println!(
        "  group plans ({} samples over {} ticks, one plan a tick; limit: own-cost p99 {PLAN_LIMIT_MS} ms)",
        PLAN_SAMPLES, plans.ticks
    );
    stats_row("group plan (lap − walk p50)", plans.own);
    stats_row("nav_group_step, planning ticks", plans.planning);
    for (label, laps) in [
        ("planning ticks, crossing", &plans.crossing),
        ("planning ticks, same bank", &plans.same_bank),
    ] {
        if laps.is_empty() {
            println!("    {:<36} no samples", label);
        } else {
            stats_row(&format!("{label} ({})", laps.len()), Stats::of(laps));
        }
    }
    println!(
        "    {:<36} {}",
        "planning ticks, not split",
        PLAN_SAMPLES - plans.crossing.len() - plans.same_bank.len()
    );
    println!(
        "    {:<36} p50 {:>8.3} ms",
        "nav_group_step, no-plan ticks", plans.idle_p50
    );
    println!("  window searches of the split plans, box and pull (no clearance cost)");
    for label in ["crossing", "same_bank"] {
        let w = &windows[label];
        if w["samples"] == 0 {
            println!("    {label:<12} no samples");
            continue;
        }
        let f = |k: &str, q: &str| w[k][q].as_f64().unwrap();
        println!(
            "    {label:<12} {} plans at {} sectors: expanded p50 {:.0}, p99 {:.0}; ms p50 {:.3}, p99 {:.3}",
            w["samples"],
            w["sectors"],
            f("expanded", "p50"),
            f("expanded", "p99"),
            f("search", "p50_ms"),
            f("search", "p99_ms"),
        );
    }
    for s in [&one, &many] {
        println!(
            "  steady march, {} thread(s), {WARMUP} warm-up + {} x {MEASURED} ticks",
            s.threads,
            s.lap_medians.len()
        );
        stats_row("nav_group_step", s.nav_group_step);
        stats_row("formation_step", s.formation_step);
        stats_row("nav_steer", s.nav_steer);
        stats_row("nav_group_step + formation_step", s.sum);
    }
    println!(
        "    {:<36} {:>8.3} ms (lap medians {:.3} to {:.3})",
        "sum, median of lap medians",
        many.step_median(),
        many.lap_medians
            .iter()
            .copied()
            .fold(f64::INFINITY, f64::min),
        many.lap_medians.iter().copied().fold(0.0, f64::max),
    );
    println!(
        "    (limit: median of the {STEP_LAPS} lap medians of the sum at {threads} threads {STEP_LIMIT_MS} ms)"
    );
    println!("  slot solve ({SLOT_REPS} reps, warm scratch)");
    for (case, v) in slots.as_object().unwrap() {
        println!(
            "    {case:<36} p50 {:>8.3}  p99 {:>8.3}  max {:>8.3} ms",
            v["p50_ms"].as_f64().unwrap(),
            v["p99_ms"].as_f64().unwrap(),
            v["max_ms"].as_f64().unwrap(),
        );
    }
    println!(
        "  blocker on the west deck: nav_update steady {:.3}, close {:.3}, reopen {:.3} ms; \
         Chokepoints::compute {:.3} ms; chokepoints {} open, {} closed",
        blocker["steady_nav_update_ms"].as_f64().unwrap(),
        blocker["close_nav_update_ms"].as_f64().unwrap(),
        blocker["reopen_nav_update_ms"].as_f64().unwrap(),
        blocker["chokepoints_compute_ms"].as_f64().unwrap(),
        blocker["chokepoints_open"],
        blocker["chokepoints_closed"],
    );
    println!(
        "  corridor: {} chokepoints, {} centre nodes, {} corridor nodes, ratio {:.2}",
        coarse.corridor["chokepoints"],
        coarse.corridor["centre_nodes"],
        coarse.corridor["corridor_nodes"],
        coarse.corridor["ratio"].as_f64().unwrap(),
    );
    println!(
        "  largest route: {route_bytes} bytes ({:.2} KB; limit {ROUTE_LIMIT_KB})",
        route_bytes as f64 / 1024.0
    );
    println!("  profile_engine (plan-cost engine, {PROFILE_FRAMES} frames): median / max ms");
    for name in ["nav_group_step", "formation_step", "nav_steer"] {
        let (median, max) = system_row(&report, name);
        println!("    {name:<36} {median:>8.3} / {max:>8.3}");
    }
    println!("  {NOTES}");

    let os = std::env::consts::OS;
    let json = json!({
        "schema_version": SCHEMA_VERSION,
        "os": os,
        "adapter": adapter,
        "build": if release { "release" } else { "debug" },
        "threads": threads,
        "cells": [scale.map as u32, scale.map as u32],
        "units": units,
        "members": scale.members,
        "coarse": coarse.json,
        "group_plans": {
            "samples": PLAN_SAMPLES,
            "ticks": plans.ticks,
            "swap_every": SWAP_EVERY,
            "planning": plans.planning.json(),
            "no_plan_p50_ms": plans.idle_p50,
            "plan_own_p50_ms": plans.own.p50,
            "plan_own_p99_ms": plans.own.p99,
            "plan_own_max_ms": plans.own.max,
            "crossing": split_json(&plans.crossing, plans.idle_p50),
            "same_bank": split_json(&plans.same_bank, plans.idle_p50),
            "not_split": PLAN_SAMPLES - plans.crossing.len() - plans.same_bank.len(),
            "window_searches": windows,
        },
        "steady": { "one_thread": one.json(), "default_threads": many.json() },
        "slot_solve": slots,
        "blocker_change": blocker,
        "corridor": coarse.corridor,
        "route": { "max_bytes": route_bytes },
        "limits": {
            "coarse_build_ms": limit_json("coarse_build", COARSE_BUILD_LIMIT_MS),
            "coarse_heap_mb": limit_json("coarse_heap", COARSE_HEAP_LIMIT_MB),
            "plan_p99_ms": limit_json("plan_p99", PLAN_LIMIT_MS),
            "step_median_ms": limit_json("step_median", STEP_LIMIT_MS),
            "route_kb": limit_json("route", ROUTE_LIMIT_KB),
        },
        "report": report,
        "notes": NOTES,
    });
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target")
        .join(format!("formation-bench-{os}.json"));
    std::fs::write(
        &path,
        serde_json::to_string_pretty(&json).expect("serializes"),
    )
    .expect("writes the bench report");
    println!("  wrote {}", path.display());

    // Decision 18's limits are collected and fail the test last, so the budget gate still runs.
    let mut breaches = Vec::new();
    if release {
        let limits = [
            (
                "coarse_build",
                coarse.load_ms <= COARSE_BUILD_LIMIT_MS,
                format!(
                    "coarse build {:.3} ms over decision 18's {COARSE_BUILD_LIMIT_MS} ms",
                    coarse.load_ms
                ),
            ),
            (
                "coarse_heap",
                coarse.heap_mb <= COARSE_HEAP_LIMIT_MB,
                format!(
                    "coarse heap {:.3} MB over decision 18's {COARSE_HEAP_LIMIT_MB} MB",
                    coarse.heap_mb
                ),
            ),
            (
                "plan_p99",
                plans.own.p99 <= PLAN_LIMIT_MS,
                format!(
                    "group plan own-cost p99 {:.3} ms over decision 18's {PLAN_LIMIT_MS} ms",
                    plans.own.p99
                ),
            ),
            (
                "step_median",
                many.step_median() <= STEP_LIMIT_MS,
                format!(
                    "nav_group_step + formation_step median of {STEP_LAPS} lap medians {:.3} ms over \
                     decision 18's {STEP_LIMIT_MS} ms",
                    many.step_median()
                ),
            ),
            (
                "route",
                route_bytes as f64 / 1024.0 <= ROUTE_LIMIT_KB,
                format!("route {route_bytes} bytes over decision 18's {ROUTE_LIMIT_KB} KB"),
            ),
        ];
        for (name, ok, message) in limits {
            match (OWED.contains(&name), ok) {
                (true, false) => {
                    println!("  OWED (decision 18, Plan/crowd-frame-cost.md): {message}");
                }
                (true, true) => {
                    breaches.push(format!("owed limit {name} now passes: remove it from OWED"))
                }
                (false, false) => breaches.push(message),
                (false, true) => {}
            }
        }
    }
    breaches.extend(budget_gate(&report));
    assert!(breaches.is_empty(), "{}", breaches.join("; "));
}

/// A decision-18 limit as the report gives it: its value and whether it is owed.
fn limit_json(name: &str, value: f64) -> Value {
    json!({ "value": value, "owed": OWED.contains(&name) })
}

/// The plan-cost report against the host's `pinned-<box>-formations.toml`, when one applies; what is
/// over it.
fn budget_gate(report: &ProfileReport) -> Vec<String> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../budgets");
    let Ok(platform) = ludion_testkit::platform_dir() else {
        println!("  no pinned platform here; the formations budget check is skipped");
        return Vec::new();
    };
    let Some(budget) = platform_budget(&dir, platform, "formations") else {
        println!("  no formations budget for {platform}; the budget check is skipped");
        return Vec::new();
    };
    assert_eq!(
        report.sim.threads, budget.threads,
        "the formations budget was calibrated at another thread count (L4020)"
    );
    let over = check_budget(report, &budget);
    if over.is_empty() {
        println!("  formations budget: pass");
        return Vec::new();
    }
    over.iter()
        .map(|d| format!("over the formations budget: {}: {}", d.code, d.message))
        .collect()
}
