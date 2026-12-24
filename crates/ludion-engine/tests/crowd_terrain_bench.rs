//! What one `move_characters` batch costs for 2,020 motors that collide with each other (no
//! layers) on rolling hills, in units of 100 (20 files x 5 ranks, a quarter of them dense), in
//! three crowds: mixed (most standing, some walking as whole units, some fighting, two sides
//! pressed into contact), all standing and all walking.
//!
//! - `crowd_terrain`: the batch as a game calls it, p50 / p99 / mean at 8 threads and at 1, the
//!   batch's three phases when profiled, and equal `WorldHash` traces at 1, 2 and 8 threads.
//! - `crowd_terrain_draw`: what the engine's `move_characters` costs beyond the physics crate's own
//!   (chiefly the `motor` debug drawing), from two runs of the same ticks with equal hashes.
//! - `crowd_terrain_split`: the cost by query kind, one batch per group per tick, at 1 thread so
//!   the times hold no contention. Needs `physics-profiler`.
//! - `crowd_terrain_repeats`: how often a standing motor's solve ends where the last one did, and
//!   reports what it did, a count and not a timing; a 200-motor twin un-ignored and asserting it,
//!   full size ignored.
//!
//! The timing tests must not run beside each other:
//!
//! ```text
//! cargo test -p ludion-engine --release --test it -- crowd_terrain_bench --ignored --nocapture --test-threads=1
//! cargo test -p ludion-engine --release --features physics-profiler --test it -- crowd_terrain_bench --ignored --nocapture --test-threads=1
//! ```
//!
//! No `budgets/*.toml` entry: the numbers feed a plan decision. The wall-clock spans are
//! observation-only and never feed sim state.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ludion_core::ids::EntityId;
use ludion_core::math::{cos, sin, sqrt};
use ludion_core::par;
use ludion_ecs::{SystemCtx, World};
use ludion_engine::{Engine, Transform, TransformHierarchy, move_characters};
use ludion_physics::{
    CharacterMotor, CharacterMotorState, MotorError, MotorQueryStats, MoveReport, PhysicsWorld,
};

use crate::nav::{scene, seq};
use crate::terrain_t0_bench::{
    Ground, Laps, height, insert_ground, lap, median_ms, ms, now, p99_ms, span_nanos, take_stats,
};

const THREADS: usize = 8;
const SPEED: f32 = 1.5;
const RADIUS: f32 = 0.3;
const HEIGHT: f32 = 1.7;
/// Metres between files and between ranks; the second is the dense quarter of the units.
const SPACING: [[f32; 2]; 2] = [[1.2, 1.4], [0.9, 1.0]];
const FILES: usize = 20;
const UNIT: usize = FILES * 5;
/// The front ranks' centre distance, a little over the two radii.
const FRONT_GAP: f32 = 0.7;
const TAU: f32 = std::f32::consts::TAU;

#[derive(Clone, Copy, PartialEq)]
enum Crowd {
    Mixed,
    Standing,
    Walking,
}

const CROWDS: [(Crowd, &str); 3] = [
    (Crowd::Mixed, "mixed"),
    (Crowd::Standing, "all standing"),
    (Crowd::Walking, "all walking"),
];

#[derive(Clone, Copy)]
struct Size {
    side: u32,
    standing: usize,
    walking: usize,
    fighting: usize,
    /// Units abreast in the standing and walking blocks.
    columns: usize,
    /// The south-west corner of the standing block, the walkers and the fight.
    standing_at: [f32; 2],
    walking_at: [f32; 2],
    fighting_at: [f32; 2],
    warmup: usize,
    measured: usize,
}

fn full(crowd: Crowd) -> Size {
    let [standing, walking, fighting] = match crowd {
        Crowd::Mixed => [1350, 335, 335],
        Crowd::Standing => [2020, 0, 0],
        Crowd::Walking => [0, 2020, 0],
    };
    let standing_at = [45.0, 50.0];
    Size {
        side: 257,
        standing,
        walking,
        fighting,
        columns: 5,
        standing_at,
        walking_at: if crowd == Crowd::Mixed {
            [45.0, 125.0]
        } else {
            standing_at
        },
        fighting_at: [90.0, 185.0],
        warmup: 60,
        measured: 240,
    }
}

fn small(crowd: Crowd) -> Size {
    let [standing, walking, fighting] = match crowd {
        Crowd::Mixed => [134, 33, 33],
        Crowd::Standing => [200, 0, 0],
        Crowd::Walking => [0, 200, 0],
    };
    Size {
        side: 129,
        standing,
        walking,
        fighting,
        columns: 3,
        standing_at: [30.0, 30.0],
        walking_at: [30.0, 65.0],
        fighting_at: [50.0, 95.0],
        warmup: 30,
        measured: 60,
    }
}

/// `count` motors as whole units, the last one holding the rest.
fn units(count: usize) -> impl Iterator<Item = usize> {
    (0..count)
        .step_by(UNIT)
        .map(move |from| UNIT.min(count - from))
}

/// Every fourth unit, counted across the whole crowd, stands dense.
fn spacing(unit: usize) -> [f32; 2] {
    SPACING[usize::from(unit % 4 == 3)]
}

/// The fight's two sides.
fn sides(fighting: usize) -> [usize; 2] {
    [fighting - fighting / 2, fighting / 2]
}

impl Size {
    fn motors(&self) -> usize {
        self.standing + self.walking + self.fighting
    }

    /// The spawn positions on the ground plane, standing then walking then the two fighting sides:
    /// the order the entity ids ascend in.
    fn positions(&self) -> Vec<[f32; 2]> {
        let mut out = Vec::with_capacity(self.motors());
        let mut block = |at: [f32; 2], count: usize, gap: [f32; 2], toward: f32| {
            for i in 0..count {
                out.push([
                    at[0] + gap[0] * (i % FILES) as f32,
                    at[1] + toward * gap[1] * (i / FILES) as f32,
                ]);
            }
        };
        let mut unit = 0;
        for (count, corner) in [
            (self.standing, self.standing_at),
            (self.walking, self.walking_at),
        ] {
            for (k, n) in units(count).enumerate() {
                let at = [
                    corner[0] + 35.0 * (k % self.columns) as f32,
                    corner[1] + 12.0 * (k / self.columns) as f32,
                ];
                block(at, n, spacing(unit), 1.0);
                unit += 1;
            }
        }
        let [x, z] = self.fighting_at;
        for (side, count) in sides(self.fighting).into_iter().enumerate() {
            let (front, toward) = [(z, -1.0), (z + FRONT_GAP, 1.0)][side];
            let mut left = x;
            for n in units(count) {
                let gap = spacing(unit);
                block([left, front], n, gap, toward);
                left += gap[0] * FILES as f32;
                unit += 1;
            }
        }
        out
    }

    fn scene(&self) -> String {
        let extent = (self.side - 1) as f32;
        let mut out = scene(&[]);
        for (i, [x, z]) in self.positions().into_iter().enumerate() {
            let y = height(x, z, extent) + 0.05;
            out += &format!(
                "  - name: m{i}\n    components:\n      Transform:\n        translation:\n{}      CharacterMotor:\n        radius: {RADIUS}\n        height: {HEIGHT}\n",
                seq([x, y, z], 10)
            );
        }
        out
    }

    /// The groups' names and their ranges in the move list, empty ones left out.
    fn groups(&self) -> Vec<(&'static str, std::ops::Range<usize>)> {
        let walking = self.standing + self.walking;
        [
            ("standing", 0..self.standing),
            ("walking", self.standing..walking),
            ("fighting", walking..self.motors()),
        ]
        .into_iter()
        .filter(|(_, range)| !range.is_empty())
        .collect()
    }
}

/// What a standing motor asks for.
#[derive(Clone, Copy, PartialEq)]
enum Standing {
    Still,
    /// A request of 1e-4 m/s in a direction that changes each tick.
    Fidgeting,
}

/// A value in `[-1, 1)` fixed by the tick and the motor.
fn noise(tick: u64, i: usize) -> f32 {
    let mut x = tick.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (i as u64).wrapping_add(1);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 31;
    (x >> 40) as f32 / (1u64 << 23) as f32 - 1.0
}

fn motor_ids(world: &mut World) -> Vec<EntityId> {
    let mut ids: Vec<EntityId> = world
        .query_ids::<(&CharacterMotor,)>()
        .map(|(id, _)| id)
        .collect();
    ids.sort();
    ids
}

/// This tick's moves, standing then walking then fighting.
fn moves(
    world: &mut World,
    ctx: &SystemCtx,
    size: Size,
    standing: Standing,
) -> Vec<(EntityId, [f32; 3])> {
    let ids = motor_ids(world);
    assert_eq!(ids.len(), size.motors());
    let dt = ctx.dt;
    let mut out = Vec::with_capacity(ids.len());
    for (i, &id) in ids[..size.standing].iter().enumerate() {
        let step = match standing {
            Standing::Still => [0.0, -0.1, 0.0],
            Standing::Fidgeting => {
                let a = noise(ctx.frame.0, i) * TAU;
                [cos(a) * 1e-4 * dt, -0.1, sin(a) * 1e-4 * dt]
            }
        };
        out.push((id, step));
    }
    let sign = if (ctx.frame.0 / 200).is_multiple_of(2) {
        1.0
    } else {
        -1.0
    };
    let walkers = &ids[size.standing..size.standing + size.walking];
    out.extend(
        walkers
            .iter()
            .map(|&id| (id, [SPEED * dt * sign, -0.1, 0.0])),
    );

    let fighters = &ids[size.standing + size.walking..];
    let at: Vec<[f32; 2]> = fighters
        .iter()
        .map(|&id| {
            let t = world.get::<Transform>(id).unwrap().unwrap().translation;
            [t[0], t[2]]
        })
        .collect();
    let first = sides(size.fighting)[0];
    let (a, b) = at.split_at(first);
    for (i, (&id, &p)) in fighters.iter().zip(&at).enumerate() {
        let enemies = if i < first { b } else { a };
        let mut best = (f32::INFINITY, [0.0; 2]);
        for &e in enemies {
            let d = [e[0] - p[0], e[1] - p[1]];
            let d2 = d[0] * d[0] + d[1] * d[1];
            if d2 < best.0 {
                best = (d2, d);
            }
        }
        let n = sqrt(best.0).max(1e-6);
        let dir = [best.1[0] / n, best.1[1] / n];
        let side = 0.3 * noise(ctx.frame.0, i + size.standing + size.walking);
        out.push((
            id,
            [
                (SPEED * dir[0] - side * dir[1]) * dt,
                -0.1,
                (SPEED * dir[1] + side * dir[0]) * dt,
            ],
        ));
    }
    out
}

/// A `move_characters`: the engine's, or the physics crate's under it.
type Batch = fn(&mut World, &[(EntityId, [f32; 3])], &mut [Result<MoveReport, MotorError>]);

const ENGINE: Batch = move_characters;
const PHYSICS: Batch = ludion_physics::move_characters::<Transform, TransformHierarchy>;

type Reports = Vec<Result<MoveReport, MotorError>>;

fn run_batch(world: &mut World, moves: &[(EntityId, [f32; 3])]) -> Reports {
    // `NoPhysicsWorld` on tick 0 is expected.
    let mut out = vec![Err(MotorError::NoPhysicsWorld); moves.len()];
    move_characters(world, moves, &mut out);
    out
}

fn boot(size: Size, system: impl Fn(&mut World, &SystemCtx) + Send + Sync + 'static) -> Engine {
    let mut engine = Engine::builder()
        .system("crowd", system)
        .build()
        .expect("boots");
    engine.load_inline_scene(&size.scene()).unwrap();
    insert_ground(&mut engine, Ground::Terrain, size.side);
    engine
}

fn assert_grounded(engine: &mut Engine, motors: usize) {
    let grounded = engine
        .world_mut()
        .query_ids::<(&CharacterMotorState,)>()
        .filter(|(_, (s,))| s.grounded)
        .count();
    assert!(
        grounded * 10 >= motors * 9,
        "only {grounded} of {motors} motors grounded"
    );
}

struct Arm {
    hashes: Vec<u64>,
    batch: Vec<Duration>,
    stats: Option<MotorQueryStats>,
}

fn run_arm(size: Size, threads: usize, batch: Batch) -> Arm {
    par::with_threads(threads, || {
        let laps = Laps::default();
        let timing = Laps::clone(&laps);
        let mut engine = boot(size, move |world, ctx| {
            let moves = moves(world, ctx, size, Standing::Still);
            // `NoPhysicsWorld` on tick 0 is expected.
            let mut out = vec![Err(MotorError::NoPhysicsWorld); moves.len()];
            let t = now();
            batch(world, &moves, &mut out);
            timing.lock().unwrap().push(lap(t));
        });
        let mut hashes = Vec::new();
        for tick in 0..size.warmup + size.measured {
            engine.advance_live();
            hashes.push(engine.world_hash().unwrap().as_u64());
            if tick + 1 == size.warmup {
                take_stats(&engine);
            }
        }
        let stats = take_stats(&engine);
        assert_grounded(&mut engine, size.motors());
        let batch = laps.lock().unwrap()[size.warmup..].to_vec();
        Arm {
            hashes,
            batch,
            stats,
        }
    })
}

fn report_batch(size: Size, name: &str) {
    println!(
        "\ncrowd terrain, {name}: side {}, {} motors ({} standing, {} walking, {} fighting), {} measured ticks",
        size.side,
        size.motors(),
        size.standing,
        size.walking,
        size.fighting,
        size.measured
    );
    let arms: Vec<(usize, Arm)> = [1, 2, THREADS]
        .into_iter()
        .map(|threads| (threads, run_arm(size, threads, ENGINE)))
        .collect();
    for (threads, arm) in &arms[1..] {
        assert_eq!(
            arms[0].1.hashes, arm.hashes,
            "WorldHash traces differ between 1 and {threads} threads"
        );
    }
    println!("WorldHash traces equal at 1, 2 and {THREADS} threads");
    println!(
        "{:<10} {:>10} {:>10} {:>10}",
        "batch ms", "p50", "p99", "mean"
    );
    for (threads, arm) in arms.iter().filter(|(threads, _)| *threads != 2) {
        let mean = arm.batch.iter().map(|&d| ms(d)).sum::<f64>() / arm.batch.len() as f64;
        println!(
            "{:<10} {:>10.3} {:>10.3} {mean:>10.3}",
            format!("{threads} thr"),
            median_ms(&arm.batch),
            p99_ms(&arm.batch)
        );
        if let Some(stats) = &arm.stats {
            let per_tick = stats
                .batch_nanos
                .map(|n| n as f64 / size.measured as f64 / 1e6);
            println!(
                "  phases, mean wall ms/tick: prepare {:.3}, solve {:.3}, apply {:.3}",
                per_tick[0], per_tick[1], per_tick[2]
            );
        }
    }
}

#[test]
#[ignore = "benchmark: run explicitly in release with --ignored --nocapture"]
fn crowd_terrain() {
    for (crowd, name) in CROWDS {
        report_batch(full(crowd), name);
    }
}

#[test]
#[ignore = "benchmark: run explicitly in release with --ignored --nocapture"]
fn crowd_terrain_draw() {
    println!("\nbatch wrapper cost, {THREADS} threads, ms");
    println!(
        "{:<14} {:>10} {:>10} {:>12} {:>12} {:>12} {:>12}",
        "crowd", "engine p50", "p99", "physics p50", "p99", "outside p50", "p99"
    );
    for (crowd, name) in CROWDS {
        let size = full(crowd);
        let engine = run_arm(size, THREADS, ENGINE);
        let physics = run_arm(size, THREADS, PHYSICS);
        assert_eq!(engine.hashes, physics.hashes, "the two batches diverged");
        // Signed, tick by tick: the noise of two runs may make a difference negative.
        let mut outside: Vec<f64> = engine
            .batch
            .iter()
            .zip(&physics.batch)
            .map(|(&e, &p)| ms(e) - ms(p))
            .collect();
        outside.sort_unstable_by(f64::total_cmp);
        let quantile = |percent: usize| outside[(outside.len() * percent).div_ceil(100) - 1];
        println!(
            "{name:<14} {:>10.3} {:>10.3} {:>12.3} {:>12.3} {:>12.3} {:>12.3}",
            median_ms(&engine.batch),
            p99_ms(&engine.batch),
            median_ms(&physics.batch),
            p99_ms(&physics.batch),
            quantile(50),
            quantile(99)
        );
    }
}

fn print_group(name: &str, motors: usize, stats: &MotorQueryStats) {
    let solves = stats.solves.max(1) as f64;
    println!("\n{name}: {motors} motors, {} solves", stats.solves);
    println!(
        "{:<28} {:>12} {:>10} {:>10}",
        "kind (* nested)", "calls/solve", "ns/call", "us/solve"
    );
    let line = |name: &str, calls: u64, nanos: u64| {
        println!(
            "{name:<28} {:>12.3} {:>10.1} {:>10.3}",
            calls as f64 / solves,
            nanos as f64 / calls.max(1) as f64,
            nanos as f64 / solves / 1e3
        );
    };
    for row in &stats.rows {
        let mark = if row.is_nested() { "*" } else { "" };
        line(&format!("{}{mark}", row.name), row.calls, row.nanos);
    }
    line("solve total", stats.solves, stats.solve_nanos);
    let attributed: u64 = stats
        .rows
        .iter()
        .filter(|row| !row.is_nested())
        .map(|row| row.nanos)
        .sum();
    line(
        "unattributed",
        stats.solves,
        stats.solve_nanos.saturating_sub(attributed),
    );
}

fn report_split(size: Size, name: &str) {
    let ranges = size.groups();
    let sums = Arc::new(Mutex::new(vec![MotorQueryStats::default(); ranges.len()]));
    let into = Arc::clone(&sums);
    let groups = ranges.clone();
    let warmup = size.warmup as u64;
    let mut engine = boot(size, move |world, ctx| {
        let moves = moves(world, ctx, size, Standing::Still);
        for (k, (_, range)) in groups.iter().enumerate() {
            run_batch(world, &moves[range.clone()]);
            let taken = world
                .resource::<PhysicsWorld>()
                .and_then(PhysicsWorld::take_motor_query_stats);
            // Frame 0 has no physics world; the warm-up is dropped.
            if let Some(taken) = taken.filter(|_| ctx.frame.0 >= warmup) {
                merge(&mut into.lock().unwrap()[k], &taken);
            }
        }
    });
    for _ in 0..size.warmup + size.measured {
        engine.advance_live();
    }
    assert_grounded(&mut engine, size.motors());
    println!("\n== motor query split, {name} crowd, 1 thread");
    for ((group, range), stats) in ranges.iter().zip(sums.lock().unwrap().iter()) {
        print_group(group, range.len(), stats);
    }
}

#[test]
#[ignore = "benchmark: run explicitly in release with --ignored --nocapture"]
fn crowd_terrain_split() {
    if !cfg!(feature = "physics-profiler") {
        println!("crowd_terrain_split needs --features physics-profiler; nothing to report");
        return;
    }
    par::with_threads(1, || {
        for (crowd, name) in CROWDS {
            report_split(full(crowd), name);
        }
        println!(
            "\none empty timing span: {:.1} ns (subtract calls x span from a timed row)",
            span_nanos()
        );
    });
}

fn merge(into: &mut MotorQueryStats, from: &MotorQueryStats) {
    into.solves += from.solves;
    into.solve_nanos += from.solve_nanos;
    for (row, more) in into.rows.iter_mut().zip(&from.rows) {
        row.calls += more.calls;
        row.nanos += more.nanos;
    }
    for (total, more) in into.batch_nanos.iter_mut().zip(from.batch_nanos) {
        *total += more;
    }
}

/// Everything a motor's solve reads that the last one wrote, as bits.
#[derive(Clone, Copy, PartialEq)]
struct Rest {
    feet: [u32; 3],
    remainder: [u32; 3],
    grounded: bool,
    ground: Option<EntityId>,
    platform: Option<([u32; 3], [u32; 4])>,
}

fn rests(world: &World, ids: &[EntityId]) -> Vec<(Rest, [f32; 3])> {
    ids.iter()
        .map(|&id| {
            let feet = world.get::<Transform>(id).unwrap().unwrap().translation;
            let state = world
                .get::<CharacterMotorState>(id)
                .unwrap()
                .cloned()
                .unwrap_or_default();
            let rest = Rest {
                feet: feet.map(f32::to_bits),
                remainder: state.remainder.map(f32::to_bits),
                grounded: state.grounded,
                ground: state.ground,
                platform: state.platform.map(|p| {
                    (
                        p.translation.map(f32::to_bits),
                        p.rotation.map(f32::to_bits),
                    )
                }),
            };
            (rest, feet)
        })
        .collect()
}

struct Shares {
    /// Of the standing motor-ticks.
    settled: f64,
    /// Of the standing motor-ticks, settled with every motor within 2 m.
    calm: f64,
    /// Of the settled ones, those whose whole report repeats too.
    same_report: f64,
}

fn settled_shares(size: Size, standing: Standing) -> Shares {
    const NEAR: f32 = 2.0;
    let reports = Arc::new(Mutex::new(Vec::new()));
    let into = Arc::clone(&reports);
    let mut engine = boot(size, move |world, ctx| {
        let moves = moves(world, ctx, size, standing);
        let out = run_batch(world, &moves);
        // `Debug` prints every float shortest round-trip, so equal text is equal bits.
        *into.lock().unwrap() = out[..size.standing]
            .iter()
            .map(|report| format!("{report:?}"))
            .collect::<Vec<_>>();
    });
    let cell = |p: [f32; 3]| ((p[0] / NEAR).floor() as i32, (p[2] / NEAR).floor() as i32);
    let mut ids = Vec::new();
    let mut last = Vec::new();
    let mut last_reports: Vec<String> = Vec::new();
    let (mut settled, mut calm, mut same_report, mut total) = (0u64, 0u64, 0u64, 0u64);
    for tick in 0..size.warmup + size.measured {
        engine.advance_live();
        if ids.is_empty() {
            ids = motor_ids(engine.world_mut());
        }
        let now = rests(engine.world(), &ids);
        let said = std::mem::take(&mut *reports.lock().unwrap());
        if tick >= size.warmup {
            let same: Vec<bool> = now.iter().zip(&last).map(|(a, (b, _))| a.0 == *b).collect();
            let mut cells: BTreeMap<(i32, i32), Vec<usize>> = BTreeMap::new();
            for (i, (_, p)) in now.iter().enumerate() {
                cells.entry(cell(*p)).or_default().push(i);
            }
            for i in 0..size.standing {
                total += 1;
                if !same[i] {
                    continue;
                }
                settled += 1;
                same_report += u64::from(said[i] == last_reports[i]);
                let p = now[i].1;
                let (cx, cz) = cell(p);
                let quiet = (-1..=1).all(|dx| {
                    (-1..=1).all(|dz| {
                        cells.get(&(cx + dx, cz + dz)).is_none_or(|near| {
                            near.iter().all(|&j| {
                                let q = now[j].1;
                                let d = [q[0] - p[0], q[1] - p[1], q[2] - p[2]];
                                d[0] * d[0] + d[1] * d[1] + d[2] * d[2] > NEAR * NEAR || same[j]
                            })
                        })
                    })
                });
                calm += u64::from(quiet);
            }
        }
        last = now;
        last_reports = said;
    }
    assert_grounded(&mut engine, size.motors());
    Shares {
        settled: settled as f64 / total as f64,
        calm: calm as f64 / total as f64,
        same_report: same_report as f64 / settled.max(1) as f64,
    }
}

/// Prints the shares and returns those of the motors asking for exactly `[0, -0.1, 0]`, per crowd.
fn report_repeats(size_of: fn(Crowd) -> Size) -> Vec<(&'static str, Shares)> {
    let mut still = Vec::new();
    for (crowd, crowd_name) in CROWDS {
        let size = size_of(crowd);
        if size.standing == 0 {
            continue;
        }
        println!(
            "\nrepeats, {crowd_name} crowd: {} standing of {} motors, {} measured ticks",
            size.standing,
            size.motors(),
            size.measured
        );
        println!(
            "{:<22} {:>10} {:>24} {:>26}",
            "standing request", "settled", "settled neighbourhood", "same report (of settled)"
        );
        for (name, standing) in [
            ("[0, -0.1, 0]", Standing::Still),
            ("1e-4 m/s, changing", Standing::Fidgeting),
        ] {
            let shares = settled_shares(size, standing);
            println!(
                "{name:<22} {:>9.2}% {:>23.2}% {:>25.2}%",
                shares.settled * 100.0,
                shares.calm * 100.0,
                shares.same_report * 100.0
            );
            if standing == Standing::Still {
                still.push((crowd_name, shares));
            }
        }
    }
    still
}

#[test]
fn crowd_terrain_repeats() {
    for (crowd, shares) in report_repeats(small) {
        assert!(
            shares.settled >= 0.98,
            "{crowd}: {:.2}% of the standing motor-ticks settled",
            shares.settled * 100.0
        );
        assert_eq!(
            shares.same_report, 1.0,
            "{crowd}: a settled motor's report changed"
        );
    }
}

#[test]
#[ignore = "benchmark: run explicitly in release with --ignored --nocapture"]
fn crowd_terrain_repeats_full() {
    report_repeats(full);
}
