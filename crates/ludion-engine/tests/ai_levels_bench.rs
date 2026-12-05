//! The AI update levels benchmark (`Plan/ai-behaviour.md` decisions 19–20): 2,000 minds whose
//! `update` does a fixed amount of integer work, timed through `ai_tick` with every mind `full`,
//! then with 500 `full`, 1,000 `reduced` every 4 ticks and 500 `group_only` in 20 squads (each
//! squad's own mind thinking every tick). It also times `ai_levels_step` alone over 2,000 rated
//! agents and two moving heroes.
//!
//! Ignored by default so CI stays fast; run it explicitly, in release:
//!
//! ```text
//! cargo test -p ludion-engine --release --test it -- ai_levels_bench --ignored --nocapture
//! ```
//!
//! It reports and does not gate: no `budgets/*.toml` entry and no wall-clock assertion. The figures
//! are indicative unless taken on a pinned machine. The wall-clock spans are observation-only and
//! never feed sim state.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ludion_ai::{
    AiLevel, AiRate, Cx, Group, GroupMember, Machine, Mind, Step, ai_tick, register_machine,
};
use ludion_core::ids::EntityId;
use ludion_ecs::{SystemCtx, World};
use ludion_engine::components::{AiFocus, AiLevels};
use ludion_engine::{Engine, Transform, ai_levels, ai_levels_step};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

const MINDS: usize = 2_000;
const SQUAD: usize = 25;
const WARMUP: usize = 60;
const MEASURED: usize = 600;
/// Xorshift rounds per `update`: a stand-in for a mind's real thinking.
const ROUNDS: u32 = 200;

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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
enum Churn {
    Root,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
struct Noise {
    state: u64,
}

impl Machine for Churn {
    type Blackboard = Noise;
    type Event = ();
    const NAME: &'static str = "Churn";
    const ROOT: Self = Churn::Root;
    const ALL: &'static [Self] = &[Churn::Root];
    fn parent(_: Self) -> Option<Self> {
        None
    }
    fn update(cx: &mut Cx<'_, Self>, _: Self) -> Step<Self> {
        let mut x = cx.bb.state | 1;
        for _ in 0..ROUNDS {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
        }
        cx.bb.state = x;
        Step::Stay
    }
}

type Laps = Arc<Mutex<Vec<Duration>>>;

fn rate(level: AiLevel) -> AiRate {
    AiRate {
        level,
        period_ticks: 4,
    }
}

fn at(x: f32, z: f32) -> Transform {
    Transform {
        translation: [x, 0.0, z],
        ..Transform::default()
    }
}

/// An engine running `before`, then `system` wrapped in a wall-clock lap.
fn engine(
    before: fn(&mut World, &SystemCtx),
    name: &'static str,
    system: fn(&mut World, &SystemCtx),
    laps: &Laps,
) -> Engine {
    let sink = Arc::clone(laps);
    let timed = move |world: &mut World, ctx: &SystemCtx| {
        let t = now();
        system(world, ctx);
        sink.lock().unwrap().push(lap(t));
    };
    let mut engine = Engine::builder()
        .components(|reg| {
            register_machine::<Churn>(reg)?;
            reg.register::<Noise>("Noise")?;
            ai_levels::register(reg)
        })
        .system("before", before)
        .system(name, timed)
        .build()
        .expect("boots");
    engine
        .load_inline_scene("format: 1\nentities: []\n")
        .unwrap();
    engine
}

/// `MINDS` minds at the levels `level_of(i)` gives, members of 25-strong squads where it says
/// `group_only`, and times `ai_tick` alone.
fn time_minds(level_of: fn(usize) -> AiLevel) -> (f64, usize) {
    let laps = Laps::default();
    let mut engine = engine(|_, _| {}, "churn_ai", ai_tick::<Churn>, &laps);
    let world = engine.world_mut();
    let mut squad: Option<(EntityId, usize)> = None;
    let mut squads = 0;
    for i in 0..MINDS {
        let id = world.spawn();
        world.insert(id, Mind::<Churn>::default()).unwrap();
        let level = level_of(i);
        world.insert(id, rate(level)).unwrap();
        if level == AiLevel::GroupOnly {
            let (group, members) = match squad {
                Some((group, members)) if members < SQUAD => (group, members),
                _ => {
                    let group = world.spawn();
                    world.insert(group, Group::default()).unwrap();
                    world.insert(group, Mind::<Churn>::default()).unwrap();
                    squads += 1;
                    (group, 0)
                }
            };
            world
                .insert(
                    id,
                    GroupMember {
                        group: Some(group),
                        role: 0,
                    },
                )
                .unwrap();
            squad = Some((group, members + 1));
        }
    }
    for _ in 0..WARMUP + MEASURED {
        engine.advance_live();
    }
    let samples = laps.lock().unwrap()[WARMUP..].to_vec();
    (mean_ms(&samples), squads)
}

/// Moves the two heroes across the crowd, one along each axis.
fn walk(world: &mut World, _: &SystemCtx) {
    let heroes: Vec<EntityId> = world.query_ids::<(&AiFocus,)>().map(|(id, _)| id).collect();
    for (n, hero) in heroes.into_iter().enumerate() {
        if let Some(t) = world.component_mut::<Transform>(hero) {
            t.translation[n * 2] += 0.15;
        }
    }
}

/// `ai_levels_step` alone over `MINDS` rated agents on a 2 m grid, half of them in squads of 25,
/// and two moving heroes.
fn time_levels() -> f64 {
    let laps = Laps::default();
    let mut engine = engine(walk, "ai_levels", ai_levels_step, &laps);
    let world = engine.world_mut();
    let director = world.spawn();
    world.insert(director, AiLevels::default()).unwrap();
    for start in [at(-60.0, 0.0), at(0.0, -60.0)] {
        let hero = world.spawn();
        world.insert(hero, start).unwrap();
        world.insert(hero, AiFocus {}).unwrap();
    }
    let squads: Vec<EntityId> = (0..MINDS / 2 / SQUAD)
        .map(|_| {
            let group = world.spawn();
            world.insert(group, Group::default()).unwrap();
            group
        })
        .collect();
    let side = 45;
    for i in 0..MINDS {
        let id = world.spawn();
        let (row, col) = ((i / side) as f32, (i % side) as f32);
        world
            .insert(id, at(2.0 * col - 45.0, 2.0 * row - 45.0))
            .unwrap();
        world.insert(id, AiRate::default()).unwrap();
        if i.is_multiple_of(2) {
            let member = GroupMember {
                group: Some(squads[i / 2 / SQUAD]),
                role: 0,
            };
            world.insert(id, member).unwrap();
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
fn ai_levels_bench_2000_minds() {
    let (full, _) = time_minds(|_| AiLevel::Full);
    let (mixed, squads) = time_minds(|i| match i % 4 {
        0 => AiLevel::Full,
        1 | 2 => AiLevel::Reduced,
        _ => AiLevel::GroupOnly,
    });
    let levels = time_levels();
    println!("indicative (unpinned machine), {MEASURED} ticks after {WARMUP} warm-up:");
    println!("ai_tick, {MINDS} minds all full: {full:.3} ms/tick");
    println!(
        "ai_tick, 500 full + 1000 reduced (period 4) + 500 group_only in {squads} squads: {mixed:.3} ms/tick ({:.2}x faster)",
        full / mixed
    );
    println!("ai_levels_step, {MINDS} agents, 2 heroes: {levels:.3} ms/tick");
}
