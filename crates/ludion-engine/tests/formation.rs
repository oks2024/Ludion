//! `formation_step` places members in their slots and keeps them there through turns, an
//! about-face, losses, a held fill, a narrowing and joiners, and stays identical across thread
//! counts and a mid-turn snapshot/restore.
//!
//! Units are spawned in code (`Transform`, `Group`, `Formation`), members with `Transform`,
//! `GroupMember` and a `NavAgent`. Nothing steers: a test mover `walk` moves each member straight
//! toward its `FormationSlot.at` at `WALK` m/s, landing on it exactly. A test-only `Script` resource
//! component on a unit turns it at `turn_at` and despawns its 20 front members at `lose_at`.

use ludion_ai::{Group, GroupMember};
use ludion_core::codes::code;
use ludion_core::ids::EntityId;
use ludion_ecs::{SystemCtx, World};
use ludion_engine::components::{
    Formation, FormationBlock, FormationCustom, FormationFill, FormationLayout, FormationSlot,
    FormationState, FormationTurn, FormationWedge, SlotStatus, TurnMode,
};
use ludion_engine::diagnostics::Diagnostics;
use ludion_engine::{
    Engine, EngineBuilder, NavAgent, Transform, formation, formation_gaps, formation_slot_world,
    formation_step,
};
use ludion_protocol::command::EngineRestoreParams;
use ludion_protocol::{Command, ResponseBody};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

const WALK: f32 = 20.0;
pub(crate) const SPACING: [f32; 2] = [1.2, 1.4];

/// A unit's scripted events, by tick (0 = never).
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
struct Script {
    turn_at: u64,
    turn_to: f32,
    lose_at: u64,
}

fn walk(world: &mut World, ctx: &SystemCtx) {
    let targets: Vec<(EntityId, [f32; 3])> = world
        .query_ids::<(&FormationSlot,)>()
        .map(|(id, (slot,))| (id, slot.at))
        .collect();
    let step = WALK * ctx.game_dt;
    for (id, at) in targets {
        let Ok(Some(transform)) = world.get_mut::<Transform>(id) else {
            continue;
        };
        let p = &mut transform.translation;
        let (dx, dz) = (at[0] - p[0], at[2] - p[2]);
        let d = (dx * dx + dz * dz).sqrt();
        if d <= step {
            p[0] = at[0];
            p[2] = at[2];
        } else {
            p[0] += dx / d * step;
            p[2] += dz / d * step;
        }
    }
}

fn script(world: &mut World, ctx: &SystemCtx) {
    let frame = ctx.frame.as_u64();
    let units: Vec<(EntityId, Script)> = world
        .query_ids::<(&Script,)>()
        .map(|(id, (s,))| (id, s.clone()))
        .collect();
    for (unit, s) in units {
        if frame == s.turn_at {
            world
                .get_mut::<Formation>(unit)
                .unwrap()
                .unwrap()
                .facing_deg = s.turn_to;
        }
        if frame == s.lose_at {
            for member in front(world, unit, 20) {
                world.despawn(member).unwrap();
            }
        }
    }
}

/// The members of `unit` holding slots below `below`, ascending entity.
fn front(world: &mut World, unit: EntityId, below: u32) -> Vec<EntityId> {
    let mut ids: Vec<EntityId> = world
        .query_ids::<(&FormationSlot, &GroupMember)>()
        .filter(|(_, (slot, m))| m.group == Some(unit) && slot.slot.is_some_and(|s| s < below))
        .map(|(id, _)| id)
        .collect();
    ids.sort_unstable();
    ids
}

fn builder() -> EngineBuilder {
    Engine::builder()
        .components(|reg| {
            formation::register(reg)?;
            reg.register::<Script>("Script")?;
            Ok(())
        })
        .system("script", script)
        .query::<(&Script,)>()
        .query::<(&FormationSlot, &GroupMember)>()
        .system("formation_step", formation_step)
        .query::<(&Formation,)>()
        .query::<(&GroupMember,)>()
        .query::<(&mut FormationState,)>()
        .query::<(&FormationSlot,)>()
        .system("walk", walk)
        .query::<(&FormationSlot,)>()
}

pub(crate) fn formation_of(layout: FormationLayout) -> Formation {
    Formation {
        layout,
        spacing: SPACING,
        facing_deg: 0.0,
        turn: FormationTurn::default(),
        fill: FormationFill {
            hold_s: 0.5,
            paused: false,
        },
    }
}

pub(crate) fn block(files: u32) -> Formation {
    formation_of(FormationLayout::Block(FormationBlock { files }))
}

/// A cheap deterministic scatter in `[-r, r]²` around `at`.
pub(crate) fn scatter(seed: u64, at: [f32; 3], r: f32) -> [f32; 3] {
    let mut x = seed
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    let mut next = || {
        x = x
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((x >> 33) as f32 / (1u64 << 31) as f32) * 2.0 - 1.0
    };
    [at[0] + r * next(), at[1], at[2] + r * next()]
}

fn spawn_member(world: &mut World, unit: Option<EntityId>, at: [f32; 3], nav: bool) -> EntityId {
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
    world
        .insert(
            id,
            GroupMember {
                group: unit,
                role: 0,
            },
        )
        .unwrap();
    if nav {
        world.insert(id, NavAgent::default()).unwrap();
    }
    id
}

/// A unit at `at` with `count` members scattered within `r` metres.
fn spawn_unit(
    world: &mut World,
    at: [f32; 3],
    formation: Formation,
    count: u64,
    r: f32,
) -> (EntityId, Vec<EntityId>) {
    let unit = world.spawn();
    world
        .insert(
            unit,
            Transform {
                translation: at,
                ..Transform::default()
            },
        )
        .unwrap();
    world.insert(unit, Group::default()).unwrap();
    world.insert(unit, formation).unwrap();
    let members = (0..count)
        .map(|i| {
            spawn_member(
                world,
                Some(unit),
                scatter(i + u64::from(unit.index()) * 1000, at, r),
                true,
            )
        })
        .collect();
    (unit, members)
}

fn engine() -> Engine {
    builder().build().expect("boots")
}

fn run(engine: &mut Engine, ticks: u64) {
    for _ in 0..ticks {
        engine.advance_live();
    }
}

pub(crate) fn slot_of(engine: &Engine, id: EntityId) -> FormationSlot {
    engine
        .world()
        .get::<FormationSlot>(id)
        .unwrap()
        .cloned()
        .unwrap_or_else(|| panic!("{id:?} has a slot"))
}

pub(crate) fn state(engine: &Engine, unit: EntityId) -> FormationState {
    engine
        .world()
        .get::<FormationState>(unit)
        .unwrap()
        .cloned()
        .unwrap()
}

pub(crate) fn position(engine: &Engine, id: EntityId) -> [f32; 3] {
    engine
        .world()
        .get::<Transform>(id)
        .unwrap()
        .unwrap()
        .translation
}

pub(crate) fn planar(a: [f32; 3], b: [f32; 3]) -> f32 {
    let (dx, dz) = (a[0] - b[0], a[2] - b[2]);
    (dx * dx + dz * dz).sqrt()
}

fn slot_centroid(engine: &Engine, unit: EntityId) -> [f32; 3] {
    let n = state(engine, unit).slots.len() as u32;
    let sum = (0..n)
        .map(|s| formation_slot_world(engine.world(), unit, s).unwrap())
        .fold([0.0f32; 3], |a, p| [a[0] + p[0], a[1] + p[1], a[2] + p[2]]);
    [sum[0] / n as f32, sum[1] / n as f32, sum[2] / n as f32]
}

fn assignments(engine: &Engine, members: &[EntityId]) -> Vec<Option<u32>> {
    members.iter().map(|&m| slot_of(engine, m).slot).collect()
}

pub(crate) fn reported(engine: &Engine, code: ludion_core::diagnostics::DiagnosticCode) -> usize {
    engine
        .world()
        .resource::<Diagnostics>()
        .unwrap()
        .reported(code)
        .count()
}

/// A unit settled at rest: every member on its slot.
fn settled(formation: Formation, count: u64) -> (Engine, EntityId, Vec<EntityId>) {
    let mut engine = engine();
    let (unit, members) = spawn_unit(engine.world_mut(), [5.0, 0.0, -3.0], formation, count, 10.0);
    run(&mut engine, 120);
    for &m in &members {
        assert!(planar(position(&engine, m), slot_of(&engine, m).at) < 1e-4);
    }
    (engine, unit, members)
}

#[test]
fn every_layout_settles_100_scattered_members_without_overlap() {
    let grid: Vec<[f32; 2]> = (0..100)
        .map(|i| [(i % 10) as f32 * 1.5, -((i / 10) as f32) * 1.5])
        .collect();
    for formation in [
        block(25),
        formation_of(FormationLayout::Wedge(FormationWedge {})),
        formation_of(FormationLayout::Custom(FormationCustom { offsets: grid })),
    ] {
        let mut engine = engine();
        let (unit, members) =
            spawn_unit(engine.world_mut(), [0.0; 3], formation.clone(), 100, 30.0);
        run(&mut engine, 200);
        let mut slots: Vec<u32> = Vec::new();
        for &m in &members {
            let slot = slot_of(&engine, m);
            assert!(
                planar(position(&engine, m), slot.at) <= 0.05,
                "{:?}: {m:?} off its slot",
                formation.layout
            );
            slots.push(slot.slot.unwrap());
        }
        slots.sort_unstable();
        assert_eq!(slots, (0..100).collect::<Vec<u32>>());
        assert_eq!(state(&engine, unit).slots.len(), 100);
        let min = SPACING[0].min(SPACING[1]);
        for (i, &a) in members.iter().enumerate() {
            for &b in &members[i + 1..] {
                let d = planar(position(&engine, a), position(&engine, b));
                assert!(d >= 0.9 * min, "{a:?} and {b:?} overlap at {d}");
            }
        }
    }
}

/// Turns a settled block of 30 to 90° and returns the tick the heading arrived on, checking the
/// pivot (`None` = the slot centroid) stays put and nobody changes slot.
fn turn(mode: TurnMode, pivot_slot: Option<u32>) -> u64 {
    let mut f = block(10);
    f.turn.mode = mode;
    let (mut engine, unit, members) = settled(f, 30);
    let before = assignments(&engine, &members);
    let pivot = |engine: &Engine| match pivot_slot {
        Some(s) => formation_slot_world(engine.world(), unit, s).unwrap(),
        None => slot_centroid(engine, unit),
    };
    let held = pivot(&engine);
    engine
        .world_mut()
        .get_mut::<Formation>(unit)
        .unwrap()
        .unwrap()
        .facing_deg = 90.0;
    for tick in 1..=200 {
        engine.advance_live();
        assert_eq!(assignments(&engine, &members), before, "tick {tick}");
        assert!(
            planar(pivot(&engine), held) < 1e-3,
            "tick {tick}: pivot moved"
        );
        if state(&engine, unit).heading_deg == 90.0 {
            return tick;
        }
    }
    panic!("the turn never finished");
}

#[test]
fn a_turn_in_place_holds_the_centroid_and_every_slot() {
    // 45°/s at 60 Hz is 0.75° a tick: 90° in 120 ticks.
    let ticks = turn(TurnMode::InPlace, None);
    assert!((119..=121).contains(&ticks), "{ticks}");
}

#[test]
fn a_wheel_holds_its_inside_flank_and_every_slot() {
    // Turning right: the inside flank is the front rank's rightmost slot, file 9.
    let ticks = turn(TurnMode::Wheel, Some(9));
    assert!((119..=121).contains(&ticks), "{ticks}");
}

#[test]
fn an_about_face_reassigns_once_and_the_rear_rank_leads() {
    let (mut engine, unit, members) = settled(block(10), 30);
    let rear: Vec<EntityId> = members
        .iter()
        .copied()
        .filter(|&m| slot_of(&engine, m).slot.unwrap() >= 20)
        .collect();
    let centre = slot_centroid(&engine, unit);
    engine
        .world_mut()
        .get_mut::<Formation>(unit)
        .unwrap()
        .unwrap()
        .facing_deg = 180.0;
    engine.advance_live();
    assert_eq!(state(&engine, unit).heading_deg, 180.0);
    for &m in &rear {
        assert!(slot_of(&engine, m).slot.unwrap() < 10, "{m:?} leads");
    }
    assert!(planar(slot_centroid(&engine, unit), centre) < 1e-3);
    let after = assignments(&engine, &members);
    run(&mut engine, 60);
    assert_eq!(assignments(&engine, &members), after, "one reassignment");
}

/// A settled block of 100 that loses the 20 members of its front two ranks; returns the tick the
/// gaps opened.
fn lose_front(engine: &mut Engine, unit: EntityId) -> u64 {
    for m in front(engine.world_mut(), unit, 20) {
        engine.world_mut().despawn(m).unwrap();
    }
    engine.advance_live();
    let gaps = formation_gaps(engine.world(), unit);
    assert_eq!(gaps.len(), 20);
    let opened = gaps[0].1;
    assert!(gaps.iter().all(|g| g.1 == opened));
    opened
}

fn held_slots(engine: &Engine, unit: EntityId) -> Vec<u32> {
    state(engine, unit)
        .slots
        .iter()
        .enumerate()
        .filter(|(_, r)| r.member.is_some())
        .map(|(i, _)| i as u32)
        .collect()
}

#[test]
fn lost_front_ranks_hold_their_gaps_then_fill_from_behind() {
    let (mut engine, unit, _) = settled(block(10), 100);
    let gaps = |engine: &Engine| formation_gaps(engine.world(), unit);
    lose_front(&mut engine, unit);
    let open = gaps(&engine);
    // hold_s 0.5 at 60 Hz is 30 ticks: the gaps stand on the opening tick and 29 more.
    for tick in 1..30 {
        engine.advance_live();
        assert_eq!(gaps(&engine), open, "tick {tick}: still held");
    }
    engine.advance_live();
    assert_ne!(gaps(&engine), open, "expired: the rank behind steps up");
    run(&mut engine, 30);
    assert!(gaps(&engine).is_empty());
    assert_eq!(held_slots(&engine, unit), (0..80).collect::<Vec<u32>>());
}

#[test]
fn a_paused_fill_holds_through_a_narrowing_then_fills_on_release() {
    let mut f = block(10);
    f.fill.paused = true;
    let (mut engine, unit, _) = settled(f, 100);
    let opened = lose_front(&mut engine, unit);
    run(&mut engine, 60);
    assert_eq!(formation_gaps(engine.world(), unit).len(), 20, "paused");

    engine
        .world_mut()
        .get_mut::<FormationState>(unit)
        .unwrap()
        .unwrap()
        .width = Some(10 / 2);
    engine.advance_live();
    let gaps = formation_gaps(engine.world(), unit);
    assert_eq!(gaps.len(), 20, "the narrowing keeps every held gap");
    assert!(gaps.iter().all(|g| g.1 == opened));
    assert_eq!(
        state(&engine, unit).layout,
        Some(FormationLayout::Block(FormationBlock { files: 5 }))
    );

    engine
        .world_mut()
        .get_mut::<Formation>(unit)
        .unwrap()
        .unwrap()
        .fill
        .paused = false;
    run(&mut engine, 60);
    assert!(formation_gaps(engine.world(), unit).is_empty());
    assert_eq!(held_slots(&engine, unit), (0..80).collect::<Vec<u32>>());
}

#[test]
fn a_joiner_skips_a_held_gap_and_takes_an_expired_one() {
    let (mut engine, unit, members) = settled(block(10), 30);
    let lost = members
        .iter()
        .copied()
        .find(|&m| slot_of(&engine, m).slot == Some(0))
        .unwrap();
    engine.world_mut().despawn(lost).unwrap();
    engine.advance_live();
    let gap_at = formation_gaps(engine.world(), unit)[0].0;

    let early = spawn_member(engine.world_mut(), Some(unit), gap_at, true);
    engine.advance_live();
    assert_eq!(
        slot_of(&engine, early).slot,
        Some(30),
        "a held gap is never taken"
    );

    // Opened on tick t, held 30 ticks: still held through t + 29, expired on t + 30.
    run(&mut engine, 28);
    assert_eq!(formation_gaps(engine.world(), unit).len(), 1);
    let late = spawn_member(engine.world_mut(), Some(unit), [50.0, 0.0, 50.0], true);
    engine.advance_live();
    assert_eq!(slot_of(&engine, late).slot, Some(0), "the expired gap");
    assert!(formation_gaps(engine.world(), unit).is_empty());
}

#[test]
fn setup_faults_report_once_each() {
    let offsets = (0..10).map(|i| [i as f32 * 1.5, 0.0]).collect();
    let mut engine = engine();
    let world = engine.world_mut();
    let (crowded, crowd) = spawn_unit(
        world,
        [0.0; 3],
        formation_of(FormationLayout::Custom(FormationCustom { offsets })),
        12,
        5.0,
    );
    let (bare, _) = spawn_unit(world, [40.0, 0.0, 0.0], block(4), 4, 5.0);
    let lone = spawn_member(world, Some(bare), [40.0, 0.0, 0.0], false);
    let ungrouped = world.spawn();
    world.insert(ungrouped, Transform::default()).unwrap();
    world.insert(ungrouped, block(4)).unwrap();
    run(&mut engine, 30);

    assert_eq!(reported(&engine, code::FORMATION_UNASSIGNED), 1);
    let unassigned: Vec<FormationSlot> = crowd
        .iter()
        .map(|&m| slot_of(&engine, m))
        .filter(|slot| slot.slot.is_none())
        .collect();
    assert_eq!(unassigned.len(), 2);
    for &m in &crowd {
        let slot = slot_of(&engine, m);
        if slot.slot.is_none() {
            assert_eq!(slot.status, SlotStatus::Unassigned);
            assert_eq!(slot.at, position(&engine, m), "stands where it is");
        }
    }
    assert_eq!(state(&engine, crowded).slots.len(), 10);
    assert_eq!(reported(&engine, code::FORMATION_SETUP_INVALID), 2);
    assert!(slot_of(&engine, lone).slot.is_some(), "still placed");
    assert!(
        engine
            .world()
            .get::<FormationState>(ungrouped)
            .unwrap()
            .is_none()
    );
    assert_eq!(reported(&engine, code::FORMATION_STEP_NOT_RUN), 0);

    let mut unrun = Engine::builder()
        .components(formation::register)
        .system("walk", walk)
        .build()
        .unwrap();
    spawn_unit(unrun.world_mut(), [0.0; 3], block(4), 4, 5.0);
    run(&mut unrun, 10);
    assert_eq!(reported(&unrun, code::FORMATION_STEP_NOT_RUN), 1);
}

#[test]
fn an_unbuildable_layout_leaves_every_member_unassigned_where_it_stands() {
    let mut engine = engine();
    let formation = Formation {
        spacing: [0.0, 1.4],
        ..block(4)
    };
    let (unit, members) = spawn_unit(engine.world_mut(), [0.0; 3], formation, 4, 5.0);
    let start: Vec<[f32; 3]> = members.iter().map(|&m| position(&engine, m)).collect();
    run(&mut engine, 10);
    assert!(state(&engine, unit).slots.is_empty());
    for (&m, &at) in members.iter().zip(&start) {
        let slot = slot_of(&engine, m);
        assert_eq!(slot.slot, None);
        assert_eq!(slot.status, SlotStatus::Unassigned);
        assert_eq!(slot.at, at);
        assert_eq!(position(&engine, m), at, "never moved");
    }
}

/// Four units of 100; unit 1 turns 90° at tick 100, unit 2 loses its front 20 at tick 120.
fn battle() -> Engine {
    let mut engine = engine();
    let world = engine.world_mut();
    for k in 0..4u32 {
        let mut f = block(10);
        f.turn.mode = if k % 2 == 0 {
            TurnMode::InPlace
        } else {
            TurnMode::Wheel
        };
        let (unit, _) = spawn_unit(world, [k as f32 * 40.0, 0.0, 0.0], f, 100, 15.0);
        let script = match k {
            1 => Script {
                turn_at: 100,
                turn_to: 90.0,
                lose_at: 0,
            },
            2 => Script {
                turn_at: 0,
                turn_to: 0.0,
                lose_at: 120,
            },
            _ => Script::default(),
        };
        world.insert(unit, script).unwrap();
    }
    engine
}

fn trace(engine: &mut Engine, n: u64) -> Vec<u64> {
    (0..n)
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
        .map(|n| ludion_core::par::with_threads(n, || trace(&mut battle(), 200)))
        .collect();
    assert_eq!(traces[0], traces[1], "1 vs 2 threads");
    assert_eq!(traces[0], traces[2], "1 vs 8 threads");
}

fn snapshot_of(engine: &mut Engine) -> Value {
    match engine.execute(Command::EngineSnapshot).unwrap().body {
        ResponseBody::Snapshot { snapshot } => snapshot,
        other => panic!("expected a snapshot, got {other:?}"),
    }
}

#[test]
fn a_restore_mid_turn_continues_the_same_trace() {
    let whole = trace(&mut battle(), 200);
    let mut first = battle();
    let split = 140;
    assert_eq!(trace(&mut first, split as u64), whole[..split]);
    let snapshot = snapshot_of(&mut first);
    let mut restored = engine();
    restored
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .expect("restores");
    assert_eq!(
        trace(&mut restored, (whole.len() - split) as u64),
        whole[split..],
        "the restored run matches"
    );
}
