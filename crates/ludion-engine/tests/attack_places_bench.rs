//! The attack places benchmark (`Plan/ai-behaviour.md` decision 22): 2,000 attackers over 4
//! targets (500 each, rings of 16 places), every attacker moving each tick on a small orbit, each
//! target's `limit` cycling 2 → 8 → 4 every 50 ticks, and a few attackers despawned and respawned
//! every 100 ticks. It times `attack_places_step` alone (serial; thread count does not apply).
//!
//! Ignored by default so CI stays fast; run it explicitly, in release:
//!
//! ```text
//! cargo test -p ludion-engine --release --test it -- attack_places_bench --ignored --nocapture
//! ```
//!
//! It reports and does not gate: no `budgets/*.toml` entry and no wall-clock assertion. The figures
//! are indicative unless taken on a pinned machine. The wall-clock spans are observation-only and
//! never feed sim state.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ludion_core::ids::EntityId;
use ludion_core::math::{cos, sin};
use ludion_ecs::{SystemCtx, World};
use ludion_engine::components::{AttackPlaces, AttackRing, Attacker};
use ludion_engine::{Engine, Transform, attack_places, attack_places_step};

const TARGETS: usize = 4;
const PER_TARGET: usize = 500;
const RING: u32 = 16;
const LIMITS: [u32; 3] = [2, 8, 4];
const LIMIT_TICKS: u64 = 50;
const CHURN_TICKS: u64 = 100;
/// Attackers despawned (and as many respawned) per target every `CHURN_TICKS`.
const CHURN: usize = 5;
/// Orbit offsets: a 0.2 m circle in 16 steps, one step per tick.
const ORBIT_STEPS: usize = 16;
const ORBIT_M: f32 = 0.2;
const WARMUP: usize = 60;
const MEASURED: usize = 600;

#[allow(clippy::disallowed_methods)]
fn now() -> Instant {
    Instant::now()
}

#[allow(clippy::disallowed_methods)]
fn lap(start: Instant) -> Duration {
    start.elapsed()
}

fn mean_ms(samples: &[Duration]) -> f64 {
    samples.iter().sum::<Duration>().as_secs_f64() * 1_000.0 / samples.len() as f64
}

type Laps = Arc<Mutex<Vec<Duration>>>;

fn at(x: f32, z: f32) -> Transform {
    Transform {
        translation: [x, 0.0, z],
        ..Transform::default()
    }
}

/// The step between orbit points `k` and `k + 1`.
fn orbit_delta(k: usize) -> [f32; 2] {
    let angle = |k: usize| core::f32::consts::TAU * k as f32 / ORBIT_STEPS as f32;
    let (a, b) = (angle(k), angle(k + 1));
    [ORBIT_M * (cos(b) - cos(a)), ORBIT_M * (sin(b) - sin(a))]
}

/// Spawns one attacker of `target` at `(x, z)`.
fn spawn_attacker(world: &mut World, target: EntityId, x: f32, z: f32) {
    let id = world.spawn();
    world.insert(id, at(x, z)).unwrap();
    let attacker = Attacker {
        target: Some(target),
        ..Attacker::default()
    };
    world.insert(id, attacker).unwrap();
}

/// The targets, in ascending id.
fn targets(world: &mut World) -> Vec<EntityId> {
    let mut out: Vec<EntityId> = world
        .query_ids::<(&AttackPlaces,)>()
        .map(|(id, _)| id)
        .collect();
    out.sort();
    out
}

/// The load: every attacker steps along its orbit, limits cycle, and every `CHURN_TICKS` the
/// `CHURN` lowest-id attackers of each target are despawned and as many respawned.
fn drive(world: &mut World, ctx: &SystemCtx) {
    let tick = ctx.game_time.ticks();
    let mut movers: Vec<EntityId> = world
        .query_ids::<(&Attacker, &Transform)>()
        .map(|(id, _)| id)
        .collect();
    movers.sort();
    for id in &movers {
        let [dx, dz] = orbit_delta((tick as usize + id.index as usize) % ORBIT_STEPS);
        if let Some(t) = world.component_mut::<Transform>(*id) {
            t.translation[0] += dx;
            t.translation[2] += dz;
        }
    }
    let limit = LIMITS[(tick / LIMIT_TICKS) as usize % LIMITS.len()];
    let targets = targets(world);
    for &target in &targets {
        if let Some(places) = world.component_mut::<AttackPlaces>(target)
            && places.limit != limit
        {
            places.limit = limit;
        }
    }
    if tick > 0 && tick.is_multiple_of(CHURN_TICKS) {
        for (n, &target) in targets.iter().enumerate() {
            let victims: Vec<EntityId> = movers
                .iter()
                .copied()
                .filter(|&id| {
                    world.component::<Attacker>(id).and_then(|a| a.target) == Some(target)
                })
                .take(CHURN)
                .collect();
            for id in victims {
                world.despawn(id).unwrap();
                spawn_attacker(world, target, 100.0 * n as f32 + 12.0, 0.0);
            }
        }
    }
}

/// `attack_places_step` alone over the load, mean ms/tick.
fn time_step() -> f64 {
    let laps = Laps::default();
    let sink = Arc::clone(&laps);
    let timed = move |world: &mut World, ctx: &SystemCtx| {
        let t = now();
        attack_places_step(world, ctx);
        sink.lock().unwrap().push(lap(t));
    };
    let mut engine = Engine::builder()
        .components(attack_places::register)
        .system("drive", drive)
        .system("attack_places", timed)
        .build()
        .expect("boots");
    engine
        .load_inline_scene("format: 1\nentities: []\n")
        .unwrap();
    let world = engine.world_mut();
    for n in 0..TARGETS {
        let cx = 100.0 * n as f32;
        let target = world.spawn();
        world.insert(target, at(cx, 0.0)).unwrap();
        let places = AttackPlaces {
            limit: LIMITS[0],
            ring: AttackRing {
                radius: 1.6,
                count: RING,
            },
        };
        world.insert(target, places).unwrap();
        let side = 25;
        for i in 0..PER_TARGET {
            let (row, col) = ((i / side) as f32, (i % side) as f32);
            spawn_attacker(world, target, cx + 1.5 * col - 18.0, 1.5 * row - 15.0);
        }
    }
    for _ in 0..WARMUP + MEASURED {
        engine.advance_live();
    }
    let samples = laps.lock().unwrap()[WARMUP..].to_vec();
    mean_ms(&samples)
}

#[test]
#[ignore = "benchmark: run explicitly in release with --ignored --nocapture"]
fn attack_places_bench_2000_attackers() {
    let mean = time_step();
    let attackers = TARGETS * PER_TARGET;
    println!("indicative (unpinned machine), {MEASURED} ticks after {WARMUP} warm-up:");
    println!(
        "attack_places_step, {attackers} moving attackers over {TARGETS} targets (ring {RING}), limits cycling, churn every {CHURN_TICKS} ticks:"
    );
    println!("  {mean:.3} ms/tick (serial; thread count does not apply)");
}
