//! Terrain wave T0: what a 1025 x 1025 `Shape::Heightfield` (1 m spacing, hills and a river cut)
//! costs against a flat box floor of the same extent, at the same thread count.
//!
//! - **motor:** 2,000 `CharacterMotor`s walking through one `move_characters` call per tick. The
//!   flat arm takes the closed-form capsule-vs-box path, the terrain arm the closed-form
//!   capsule-vs-heightfield path (`docs/motor.md` "Capsule against box and heightfield is exact"),
//!   so the terrain - flat delta is what is left over the T2b threshold (+0.5 ms median).
//! - **nav:** cold first build, full rebuild and region rebuild of the 1 m, 1024 x 1024 column grid,
//!   against the T2c threshold (full build over 2 s).
//! - **queries:** per-call cost of a vertical `ray_cast`, an oblique (pick-like) `ray_cast` and
//!   `surface_under`.
//!
//! Ignored by default so CI stays fast; run it explicitly, in release, on an idle machine:
//!
//! ```text
//! cargo test -p ludion-engine --release --test it -- terrain_t0_bench::terrain_t0 --ignored --nocapture
//! cargo test -p ludion-engine --release --test it -- terrain_t0_bench::smoke --ignored --nocapture
//! ```
//!
//! Adding `--features physics-profiler` prints the motor's cost split by query kind; its spans cost
//! time of their own, so the headline numbers come from the plain run.
//!
//! The second is a 129-point, 200-motor smoke twin of the same code. There is deliberately no
//! `budgets/*.toml` entry (the precedent is `nav_bench.rs`): the numbers feed a plan decision, and
//! only sanity is asserted. The wall-clock spans are observation-only and never feed sim state;
//! the 1-thread and N-thread `WorldHash` traces are asserted equal per ground.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ludion_core::ids::EntityId;
use ludion_core::math::{cos, sin};
use ludion_core::par;
use ludion_ecs::{SystemCtx, World};
use ludion_engine::{Engine, Nav, NavConfig, Transform, move_characters, nav_update};
use ludion_physics::{
    CharacterMotor, CharacterMotorState, MotorError, MotorQueryStats, PhysicsWorld, QueryFilter,
};
use ludion_spatial::{Body, Collider, Shape};

use crate::nav::{scene, scene_with_layers, seq};

const WARMUP: usize = 10;
const MEASURED: usize = 120;
const LAYERS: &str = "  layers:\n    - name: agents\n      ignores:\n        - agents\n";
const TAU: f32 = std::f32::consts::TAU;

#[derive(Clone, Copy)]
struct Size {
    side: u32,
    motors: usize,
    full_samples: usize,
    region_samples: usize,
    ray_calls: usize,
}

const FULL: Size = Size {
    side: 1025,
    motors: 2000,
    full_samples: 3,
    region_samples: 10,
    ray_calls: 10_000,
};

const SMOKE: Size = Size {
    side: 129,
    motors: 200,
    full_samples: 2,
    region_samples: 4,
    ray_calls: 1_000,
};

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Ground {
    Terrain,
    Flat,
}

#[allow(clippy::disallowed_methods)]
pub(crate) fn now() -> Instant {
    Instant::now()
}

#[allow(clippy::disallowed_methods)]
pub(crate) fn lap(start: Instant) -> Duration {
    start.elapsed()
}

pub(crate) fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1_000.0
}

pub(crate) fn median_ms(samples: &[Duration]) -> f64 {
    let mut s = samples.to_vec();
    s.sort_unstable();
    if s.is_empty() {
        return 0.0;
    }
    let mid = s.len() / 2;
    if s.len() % 2 == 1 {
        ms(s[mid])
    } else {
        (ms(s[mid - 1]) + ms(s[mid])) / 2.0
    }
}

pub(crate) fn p99_ms(samples: &[Duration]) -> f64 {
    let mut s = samples.to_vec();
    s.sort_unstable();
    s.get((s.len() * 99).div_ceil(100).saturating_sub(1))
        .copied()
        .map_or(0.0, ms)
}

pub(crate) type Laps = Arc<Mutex<Vec<Duration>>>;

fn timed(
    laps: &Laps,
    system: impl Fn(&mut World, &SystemCtx) + Send + Sync + 'static,
) -> impl Fn(&mut World, &SystemCtx) + Send + Sync + 'static {
    let laps = Arc::clone(laps);
    move |world, ctx| {
        let t = now();
        system(world, ctx);
        laps.lock().unwrap().push(lap(t));
    }
}

/// Hills plus a river cut, in metres; `extent` is `side - 1`. The steepest bank is about 27 degrees.
pub(crate) fn height(x: f32, z: f32, extent: f32) -> f32 {
    let hills = 5.0 * sin(TAU * x / 200.0) * sin(TAU * z / 260.0) + 2.0 * sin(TAU * (x + z) / 90.0);
    let xc = extent / 2.0 + 0.06 * extent * sin(TAU * z / (0.6 * extent));
    let d = (x - xc).abs();
    let cut = if d <= 6.0 {
        3.0
    } else if d < 12.0 {
        3.0 * (12.0 - d) / 6.0
    } else {
        0.0
    };
    hills - cut
}

/// Row-major, columns along x and rows along z, so vertex `(r, c)` is at world `(c, r)`.
pub(crate) fn heights(side: u32) -> Vec<f32> {
    let extent = (side - 1) as f32;
    (0..side)
        .flat_map(|r| (0..side).map(move |c| height(c as f32, r as f32, extent)))
        .collect()
}

/// Spawns the ground covering `[0, side - 1]` on both axes; physics creates it on the next tick.
pub(crate) fn insert_ground(engine: &mut Engine, ground: Ground, side: u32) {
    let extent = (side - 1) as f32;
    let half = extent / 2.0;
    let (shape, y) = match ground {
        Ground::Terrain => (
            Shape::Heightfield {
                rows: side,
                cols: side,
                heights: heights(side),
                scale: [extent, 1.0, extent],
            },
            0.0,
        ),
        Ground::Flat => (
            Shape::Box {
                half_extents: [half, 0.5, half],
            },
            -0.5,
        ),
    };
    let world: &mut World = engine.world_mut();
    let id = world.spawn();
    world
        .insert(
            id,
            Transform {
                translation: [half, y, half],
                ..Transform::default()
            },
        )
        .unwrap();
    world
        .insert(
            id,
            Collider {
                shape,
                body: Body::new_static(),
                layer: None,
                sensor: false,
            },
        )
        .unwrap();
}

fn ground_height(ground: Ground, x: f32, z: f32, extent: f32) -> f32 {
    match ground {
        Ground::Terrain => height(x, z, extent),
        Ground::Flat => 0.0,
    }
}

/// A square grid of motors at 2 m spacing centred on the map, so the crowd straddles the river.
fn motor_scene(size: Size, ground: Ground) -> String {
    let extent = (size.side - 1) as f32;
    let per_row = (size.motors as f32).sqrt().ceil() as usize;
    let corner = extent / 2.0 - (per_row as f32 - 1.0);
    let mut out = scene_with_layers(&[], LAYERS);
    for i in 0..size.motors {
        let x = corner + 2.0 * (i % per_row) as f32;
        let z = corner + 2.0 * (i / per_row) as f32;
        let y = ground_height(ground, x, z, extent) + 0.05;
        out += &format!(
            "  - name: m{i}\n    components:\n      Transform:\n        translation:\n{}      CharacterMotor:\n        layer: agents\n",
            seq([x, y, z], 10)
        );
    }
    out
}

/// Every motor walks in its own golden-angle direction, reversing every 200 frames.
fn walkers(world: &mut World, ctx: &SystemCtx) {
    let mut ids: Vec<EntityId> = world
        .query_ids::<(&CharacterMotor,)>()
        .map(|(id, _)| id)
        .collect();
    ids.sort();
    let sign = if (ctx.frame.0 / 200).is_multiple_of(2) {
        1.0
    } else {
        -1.0
    };
    let step = 1.5 * ctx.dt * sign;
    let moves: Vec<_> = ids
        .into_iter()
        .enumerate()
        .map(|(i, id)| {
            let a = i as f32 * 2.399_963;
            (id, [cos(a) * step, -0.2, sin(a) * step])
        })
        .collect();
    // `NoPhysicsWorld` on tick 0 is expected.
    let mut out = vec![Err(MotorError::NoPhysicsWorld); moves.len()];
    move_characters(world, &moves, &mut out);
}

struct Arm {
    hashes: Vec<u64>,
    system: Vec<Duration>,
    ticks: Vec<Duration>,
    hash_laps: Vec<Duration>,
    grounded: usize,
    motors: usize,
    /// The measured ticks' query stats, in a `physics-profiler` build.
    stats: Option<MotorQueryStats>,
}

pub(crate) fn take_stats(engine: &Engine) -> Option<MotorQueryStats> {
    engine
        .world()
        .resource::<PhysicsWorld>()
        .unwrap()
        .take_motor_query_stats()
}

/// The cost of one empty timing span, in nanoseconds.
pub(crate) fn span_nanos() -> f64 {
    const SPANS: u32 = 1_000_000;
    let start = now();
    for _ in 0..SPANS {
        std::hint::black_box(lap(now()));
    }
    lap(start).as_nanos() as f64 / f64::from(SPANS)
}

fn print_split(threads: usize, terrain: &MotorQueryStats, flat: &MotorQueryStats) {
    let per_solve = |calls: u64, stats: &MotorQueryStats| calls as f64 / stats.solves as f64;
    let per_call = |nanos: u64, calls: u64| nanos as f64 / calls.max(1) as f64;
    let per_tick = |nanos: f64| nanos / MEASURED as f64 / 1e6;
    println!(
        "\nmotor query split, {threads} threads (ms/tick is summed over threads, not wall time)"
    );
    println!(
        "{:<26} {:>9} {:>9} {:>10} {:>10} {:>9} {:>9} {:>9}",
        "kind",
        "calls/s T",
        "calls/s F",
        "ns/call T",
        "ns/call F",
        "ms/tick T",
        "ms/tick F",
        "delta ms"
    );
    let row = |name: &str, t: (u64, u64), f: (u64, u64)| {
        let (t_ms, f_ms) = (per_tick(t.1 as f64), per_tick(f.1 as f64));
        println!(
            "{name:<26} {:>9.3} {:>9.3} {:>10.1} {:>10.1} {t_ms:>9.3} {f_ms:>9.3} {:>9.3}",
            per_solve(t.0, terrain),
            per_solve(f.0, flat),
            per_call(t.1, t.0),
            per_call(f.1, f.0),
            t_ms - f_ms
        );
    };
    for (t, f) in terrain.rows.iter().zip(&flat.rows) {
        row(t.name, (t.calls, t.nanos), (f.calls, f.nanos));
    }
    row(
        "solve total",
        (terrain.solves, terrain.solve_nanos),
        (flat.solves, flat.solve_nanos),
    );
    let rest = |stats: &MotorQueryStats| {
        let attributed = stats
            .rows
            .iter()
            .filter(|row| !row.is_nested())
            .map(|row| row.nanos)
            .sum();
        stats.solve_nanos.saturating_sub(attributed)
    };
    row(
        "unattributed",
        (terrain.solves, rest(terrain)),
        (flat.solves, rest(flat)),
    );
}

fn run_motor(size: Size, ground: Ground, threads: usize) -> Arm {
    par::with_threads(threads, || {
        let laps = Laps::default();
        let mut engine = Engine::builder()
            .system("walkers", timed(&laps, walkers))
            .build()
            .expect("boots");
        engine
            .load_inline_scene(&motor_scene(size, ground))
            .unwrap();
        insert_ground(&mut engine, ground, size.side);
        let mut hashes = Vec::new();
        let mut ticks = Vec::new();
        let mut hash_laps = Vec::new();
        for tick in 0..WARMUP + MEASURED {
            let t = now();
            engine.advance_live();
            let took = lap(t);
            let t = now();
            hashes.push(engine.world_hash().unwrap().as_u64());
            let hashed = lap(t);
            if tick >= WARMUP {
                ticks.push(took);
                hash_laps.push(hashed);
            }
            if tick + 1 == WARMUP {
                take_stats(&engine);
            }
        }
        let stats = take_stats(&engine);
        let world = engine.world_mut();
        let grounded = world
            .query_ids::<(&CharacterMotorState,)>()
            .filter(|(_, (s,))| s.grounded)
            .count();
        let system = laps.lock().unwrap()[WARMUP..].to_vec();
        Arm {
            hashes,
            system,
            ticks,
            hash_laps,
            grounded,
            motors: size.motors,
            stats,
        }
    })
}

struct NavArm {
    cold_ms: f64,
    full_ms: f64,
    region_ms: f64,
    nodes: usize,
    engine: Engine,
}

fn rebuilds(engine: &Engine) -> u64 {
    engine.world().resource::<Nav>().unwrap().rebuilds()
}

fn add_block(engine: &mut Engine, at: [f32; 3]) -> EntityId {
    let world: &mut World = engine.world_mut();
    let id = world.spawn();
    world
        .insert(
            id,
            Transform {
                translation: at,
                ..Transform::default()
            },
        )
        .unwrap();
    let collider = Collider {
        shape: Shape::Box {
            half_extents: [0.5, 1.5, 4.0],
        },
        body: Body::new_static(),
        layer: None,
        sensor: false,
    };
    world.insert(id, collider).unwrap();
    id
}

fn run_nav(size: Size, ground: Ground) -> NavArm {
    let extent = (size.side - 1) as f32;
    let config = NavConfig {
        origin: [0.0, 0.0],
        cell_size: 1.0,
        nx: size.side - 1,
        nz: size.side - 1,
        y_min: -15.0,
        y_max: 20.0,
        ..NavConfig::default()
    };
    let laps = Laps::default();
    let mut engine = Engine::builder()
        .nav(config)
        .system("nav_update", timed(&laps, nav_update))
        .build()
        .expect("boots");
    let mut text = scene(&[]);
    text += "  - name: anchor\n    components:\n      Transform: {}\n";
    engine.load_inline_scene(&text).unwrap();
    insert_ground(&mut engine, ground, size.side);

    let mut cold = None;
    for _ in 0..2 {
        let before = rebuilds(&engine);
        engine.advance_live();
        if rebuilds(&engine) > before && cold.is_none() {
            cold = Some(*laps.lock().unwrap().last().unwrap());
        }
    }
    let cold = cold.expect("the first build ran");

    let mut full = Vec::new();
    for _ in 0..size.full_samples {
        engine
            .world_mut()
            .resource_mut::<Nav>()
            .unwrap()
            .request_full_rebuild();
        let before = rebuilds(&engine);
        engine.advance_live();
        assert!(rebuilds(&engine) > before, "the full rebuild ran");
        full.push(*laps.lock().unwrap().last().unwrap());
    }

    let bx = extent / 2.0 + 40.0;
    let bz = extent / 2.0;
    let by = ground_height(ground, bx, bz, extent) + 1.5;
    let mut region = Vec::new();
    let mut block: Option<EntityId> = None;
    for _ in 0..size.region_samples {
        match block.take() {
            Some(id) => engine.world_mut().despawn(id).unwrap(),
            None => block = Some(add_block(&mut engine, [bx, by, bz])),
        }
        for _ in 0..2 {
            let before = rebuilds(&engine);
            engine.advance_live();
            if rebuilds(&engine) > before {
                region.push(*laps.lock().unwrap().last().unwrap());
            }
        }
    }
    assert!(!region.is_empty(), "the block edits triggered rebuilds");
    if let Some(id) = block {
        engine.world_mut().despawn(id).unwrap();
    }
    for _ in 0..2 {
        engine.advance_live();
    }
    let nodes = engine
        .world()
        .resource::<Nav>()
        .unwrap()
        .grid()
        .expect("the grid is built")
        .node_count();
    NavArm {
        cold_ms: ms(cold),
        full_ms: median_ms(&full),
        region_ms: median_ms(&region),
        nodes,
        engine,
    }
}

/// Median-of-rounds per-call cost in microseconds: vertical ray, oblique ray, `surface_under`.
fn run_queries(size: Size, ground: Ground, engine: &Engine) -> [f64; 3] {
    let extent = (size.side - 1) as f32;
    let physics = engine.world().resource::<PhysicsWorld>().unwrap();
    let filter = QueryFilter::new().only_fixed();
    let point = |k: usize| {
        let fx = (0.5 + k as f32 * 0.618_034).fract();
        let fz = (0.5 + k as f32 * 0.754_878).fract();
        (fx * extent, fz * extent)
    };
    // Vertical rays at integer x, z must hit the grid at its analytic height.
    for k in 0..200 {
        let (x, z) = point(k);
        let (x, z) = (x.floor(), z.floor());
        let hits = physics
            .ray_cast([x, 100.0, z], [0.0, -1.0, 0.0], 200.0, &filter)
            .unwrap();
        let hit = hits.first().expect("a vertical ray hits the ground");
        let want = ground_height(ground, x, z, extent);
        assert!(
            (hit.point[1] - want).abs() < 1e-2,
            "ray at ({x}, {z}) hit y {} not {want}",
            hit.point[1]
        );
    }
    let oblique = {
        let d = [0.5f32, -1.0, 0.3];
        let n = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        [d[0] / n, d[1] / n, d[2] / n]
    };
    let mut out = [0.0; 3];
    for (kind, slot) in out.iter_mut().enumerate() {
        let mut rounds = Vec::new();
        for _ in 0..5 {
            let t = now();
            let mut sink = 0usize;
            for k in 0..size.ray_calls {
                let (x, z) = point(k);
                let h = ground_height(ground, x, z, extent);
                match kind {
                    0 => {
                        sink += physics
                            .ray_cast([x, 100.0, z], [0.0, -1.0, 0.0], 200.0, &filter)
                            .unwrap()
                            .len();
                    }
                    1 => {
                        sink += physics
                            .ray_cast([x, h + 60.0, z], oblique, 300.0, &filter)
                            .unwrap()
                            .len();
                    }
                    _ => {
                        sink += usize::from(
                            physics
                                .surface_under([x, h + 2.0, z], 10.0, &filter)
                                .unwrap()
                                .is_some(),
                        );
                    }
                }
            }
            std::hint::black_box(sink);
            rounds.push(lap(t));
        }
        rounds.sort_unstable();
        *slot = ms(rounds[rounds.len() / 2]) * 1_000.0 / size.ray_calls as f64;
    }
    out
}

fn report(size: Size) {
    let auto = par::auto_threads();
    println!(
        "terrain T0: side {} ({} m grid), {} motors, sim.threads {auto}",
        size.side,
        size.side - 1,
        size.motors
    );
    let mut motor: Vec<(Arm, Arm)> = Vec::new();
    for ground in [Ground::Terrain, Ground::Flat] {
        let one = run_motor(size, ground, 1);
        let many = run_motor(size, ground, auto);
        assert_eq!(
            one.hashes, many.hashes,
            "WorldHash traces differ between 1 and {auto} threads"
        );
        assert!(
            many.grounded * 10 >= many.motors * 9,
            "only {} of {} motors grounded",
            many.grounded,
            many.motors
        );
        motor.push((one, many));
    }
    let (t1, ta) = &motor[0];
    let (f1, fa) = &motor[1];
    let nav_t = run_nav(size, Ground::Terrain);
    let nav_f = run_nav(size, Ground::Flat);
    let q_t = run_queries(size, Ground::Terrain, &nav_t.engine);
    let q_f = run_queries(size, Ground::Flat, &nav_f.engine);

    let row = |name: &str, t: f64, f: f64, unit: &str| {
        println!("{name:<34} {t:>12.3} {f:>12.3} {:>12.3}  {unit}", t - f);
    };
    println!(
        "{:<34} {:>12} {:>12} {:>12}",
        "metric", "terrain", "flat", "delta"
    );
    row(
        "motor system median (1 thread)",
        median_ms(&t1.system),
        median_ms(&f1.system),
        "ms",
    );
    row(
        &format!("motor system median ({auto} threads)"),
        median_ms(&ta.system),
        median_ms(&fa.system),
        "ms",
    );
    row(
        &format!("motor system p99 ({auto} threads)"),
        p99_ms(&ta.system),
        p99_ms(&fa.system),
        "ms",
    );
    row(
        &format!("whole tick median ({auto} threads)"),
        median_ms(&ta.ticks),
        median_ms(&fa.ticks),
        "ms",
    );
    row(
        "whole tick median (1 thread)",
        median_ms(&t1.ticks),
        median_ms(&f1.ticks),
        "ms",
    );
    row("nav cold first build", nav_t.cold_ms, nav_f.cold_ms, "ms");
    row(
        "nav full rebuild median",
        nav_t.full_ms,
        nav_f.full_ms,
        "ms",
    );
    row(
        "nav region rebuild median",
        nav_t.region_ms,
        nav_f.region_ms,
        "ms",
    );
    row("ray_cast vertical", q_t[0], q_f[0], "us/call");
    row("ray_cast oblique", q_t[1], q_f[1], "us/call");
    row("surface_under", q_t[2], q_f[2], "us/call");
    println!(
        "grounded motors: terrain {}/{}, flat {}/{}; nav nodes: terrain {}, flat {}",
        ta.grounded, ta.motors, fa.grounded, fa.motors, nav_t.nodes, nav_f.nodes
    );
    println!(
        "world_hash median (outside the tick): terrain {:.3} ms, flat {:.3} ms",
        median_ms(&ta.hash_laps),
        median_ms(&fa.hash_laps)
    );
    let delta = median_ms(&ta.system) - median_ms(&fa.system);
    println!(
        "T2b motor: delta {delta:.3} ms vs +0.5 ms -> {}",
        if delta > 0.5 {
            "crossed"
        } else {
            "not crossed"
        }
    );
    println!(
        "T2c nav: full build {:.3} ms vs 2000 ms -> {}",
        nav_t.full_ms,
        if nav_t.full_ms > 2000.0 {
            "crossed"
        } else {
            "not crossed"
        }
    );
    let mut split = false;
    for (threads, terrain, flat) in [(1, t1, f1), (auto, ta, fa)] {
        if let (Some(terrain), Some(flat)) = (&terrain.stats, &flat.stats) {
            print_split(threads, terrain, flat);
            split = true;
        }
    }
    if split {
        println!(
            "one empty timing span: {:.1} ns (subtract calls x span from a timed row)",
            span_nanos()
        );
    }
}

#[test]
#[ignore = "benchmark: run explicitly in release with --ignored --nocapture"]
fn terrain_t0() {
    report(FULL);
}

#[test]
#[ignore = "benchmark: run explicitly in release with --ignored --nocapture"]
fn smoke() {
    report(SMOKE);
}
