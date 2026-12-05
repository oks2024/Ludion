//! `AiRate` over the real engine: a crowd of agents with mixed levels that change every few ticks,
//! hashed at 1/2/8 threads, snapshotted mid-run, and traced on the `ai_states` channel.

use std::fmt::Write as _;

use ludion_ai::{AiLevel, AiRate, Cx, Machine, Mind, Step, Timer, ai_tick, register_machine, send};
use ludion_core::ids::EntityId;
use ludion_ecs::{SystemCtx, World};
use ludion_engine::{Engine, EngineBuilder, TraceChannel, TraceRecord};
use ludion_protocol::command::EngineRestoreParams;
use ludion_protocol::{Command, ResponseBody};
use ludion_sim::InputScript;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

const AGENTS: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
enum Walker {
    Root,
    Wander,
    Rest,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
struct Stride {
    ticks: u64,
    pokes: u32,
    timer: Timer,
}

impl Machine for Walker {
    type Blackboard = Stride;
    type Event = u8;
    const NAME: &'static str = "Walker";
    const ROOT: Self = Walker::Root;
    const ALL: &'static [Self] = &[Walker::Root, Walker::Wander, Walker::Rest];

    fn parent(s: Self) -> Option<Self> {
        (s != Walker::Root).then_some(Walker::Root)
    }
    fn initial(s: Self) -> Option<Self> {
        (s == Walker::Root).then_some(Walker::Wander)
    }
    fn enter(cx: &mut Cx<'_, Self>, s: Self) {
        match s {
            Walker::Wander => cx.bb.timer.start_ticks(cx.ctx, 30),
            Walker::Rest => cx.bb.timer.start_ticks(cx.ctx, 17),
            Walker::Root => {}
        }
    }
    fn update(cx: &mut Cx<'_, Self>, s: Self) -> Step<Self> {
        let since = cx.ticks_since_update();
        cx.bb.ticks += since;
        match s {
            Walker::Wander if cx.bb.timer.expired_within(cx.ctx, since) => Step::Go(Walker::Rest),
            Walker::Rest if cx.bb.timer.expired_within(cx.ctx, since) => Step::Go(Walker::Wander),
            _ => Step::Stay,
        }
    }
    fn on_event(cx: &mut Cx<'_, Self>, s: Self, _: &u8) -> Step<Self> {
        match s {
            Walker::Root => {
                cx.bb.pokes += 1;
                Step::Stay
            }
            Walker::Rest => Step::Restart(Walker::Rest),
            Walker::Wander => Step::Stay,
        }
    }
}

/// A squad entity, then `AGENTS` walkers: every fourth one unrated, every other one in the squad.
fn scene() -> String {
    let mut out = String::from(
        "format: 1\nseed: 5\nentities:\n  - name: squad\n    components:\n      Group:\n        kind: crowd\n",
    );
    for i in 0..AGENTS {
        write!(
            out,
            "  - name: a{i:02}\n    components:\n      WalkerMind: {{}}\n"
        )
        .unwrap();
        if i % 4 != 3 {
            out.push_str("      AiRate:\n        level: reduced\n");
        }
        if i % 2 == 0 {
            out.push_str(
                "      GroupMember:\n        group:\n          index: 0\n          generation: 0\n        role: 0\n",
            );
        }
    }
    out
}

fn walkers(world: &World) -> Vec<EntityId> {
    world
        .entities()
        .filter(|&id| world.component::<Mind<Walker>>(id).is_some())
        .collect()
}

/// Every rated agent's level rotates through full, reduced and group_only, offset by its index.
fn levels(world: &mut World, ctx: &SystemCtx) {
    let tick = ctx.game_time.ticks();
    for (i, id) in walkers(world).into_iter().enumerate() {
        if let Some(rate) = world.component_mut::<AiRate>(id) {
            rate.level = [AiLevel::Full, AiLevel::Reduced, AiLevel::GroupOnly]
                [((tick / 9 + i as u64) % 3) as usize];
            rate.period_ticks = 3 + (i as u32 % 3);
        }
    }
}

/// Every 7 ticks, every fifth walker is poked.
fn poke(world: &mut World, ctx: &SystemCtx) {
    if !ctx.game_time.ticks().is_multiple_of(7) {
        return;
    }
    for id in walkers(world).into_iter().step_by(5) {
        send::<Walker>(world, id, 1);
    }
}

fn game() -> EngineBuilder {
    Engine::builder()
        .components(|reg| {
            register_machine::<Walker>(reg)?;
            reg.register::<Stride>("Stride")?;
            Ok(())
        })
        .system("levels", levels)
        .system("poke", poke)
        .system("walker_ai", ai_tick::<Walker>)
}

fn boot() -> Engine {
    let mut engine = game().build().expect("boots");
    engine.load_inline_scene(&scene()).unwrap();
    engine
}

fn trace(engine: &mut Engine, ticks: usize) -> Vec<u64> {
    (0..ticks)
        .map(|_| {
            engine.advance_live();
            engine.world_hash().unwrap().as_u64()
        })
        .collect()
}

#[test]
fn hash_traces_are_identical_at_1_2_8_threads() {
    let traces: Vec<Vec<u64>> = [1, 2, 8]
        .into_iter()
        .map(|n| ludion_core::par::with_threads(n, || trace(&mut boot(), 150)))
        .collect();
    assert_eq!(traces[0], traces[1], "1 vs 2 threads");
    assert_eq!(traces[0], traces[2], "1 vs 8 threads");
    assert!(traces[0].windows(2).any(|w| w[0] != w[1]));
}

#[test]
fn rated_agents_update_less_and_events_still_land() {
    let mut engine = boot();
    trace(&mut engine, 120);
    let world = engine.world();
    for (i, id) in walkers(world).into_iter().enumerate() {
        let stride = world.component::<Stride>(id).unwrap();
        let mind = world.component::<Mind<Walker>>(id).unwrap();
        assert_eq!(
            mind.updated.is_some(),
            i % 4 != 3,
            "a{i:02}: stamp only when rated"
        );
        if i % 5 == 0 {
            assert_eq!(
                stride.pokes, 18,
                "a{i:02}: every poke handled (ticks 0..=119 by 7)"
            );
        }
    }
}

#[test]
fn snapshot_restore_mid_run_continues_bit_identically() {
    let mut original = boot();
    trace(&mut original, 53);
    let snapshot = match original.execute(Command::EngineSnapshot).unwrap().body {
        ResponseBody::Snapshot { snapshot } => snapshot,
        other => panic!("expected a snapshot, got {other:?}"),
    };
    let reference = trace(&mut original, 90);

    let mut restored = game().build().expect("boots");
    match restored
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .unwrap()
        .body
    {
        ResponseBody::Restored { .. } => {}
        other => panic!("expected a restore, got {other:?}"),
    }
    assert_eq!(trace(&mut restored, 90), reference);
}

#[test]
fn ai_states_carries_the_level_for_rated_agents_only() {
    let mut engine = boot();
    let records = ludion_engine::trace(
        &mut engine,
        &InputScript::new(),
        12,
        &[TraceChannel::AiStates],
    )
    .unwrap();
    assert_eq!(records.len(), 12 * AGENTS);
    let mut skipped = 0;
    for record in &records {
        let TraceRecord::AiStates(s) = record else {
            panic!("only ai_states lines were asked for, got {record:?}");
        };
        let i: usize = s.entity[1..].parse().unwrap();
        if i % 4 == 3 {
            assert_eq!((s.level, s.updated), (None, None), "{}", s.entity);
            let line = serde_json::to_value(s).unwrap();
            assert!(line.get("level").is_none() && line.get("updated").is_none());
        } else {
            assert!(s.level.is_some() && s.updated.is_some(), "{}", s.entity);
            skipped += usize::from(s.updated == Some(false));
        }
    }
    assert!(skipped > 0, "some rated agent skipped an update");
}
