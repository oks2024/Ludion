//! `melee_step` against real physics: a swing sweeps through its rotation, reports each target once
//! per swing id in sweep order, honours its layer filter, and stays identical across thread counts
//! and a mid-swing snapshot/restore.
//!
//! An attacker at the origin carries a large static sphere of its own that the blade always
//! overlaps, so every case also proves the attacker is never struck. A test-only `SwingOrder`
//! component holds the swing a game system inserts on its `start` frame; a reader system appends
//! each tick's `new_hits()` to a hashed `HitLog`.

use ludion_core::codes::code;
use ludion_core::ids::EntityId;
use ludion_core::math::Trs;
use ludion_core::time::{GameClock, SimTime, TickRate};
use ludion_ecs::{SystemCtx, World};
use ludion_engine::diagnostics::Diagnostics;
use ludion_engine::{
    Animation, AnimationLayers, BlendClock, Engine, EngineBuilder, MeleeArc, MeleePose,
    MeleeSocket, MeleeSwing, MeleeSwingState, Mesh, Name, PrefabInstance, Transform, blend_clocks,
    melee_step, posed_joint_world, sim_posed_joint_probe,
};
use ludion_physics::LayerSet;
use ludion_protocol::command::{EngineRestoreParams, SimStepParams};
use ludion_protocol::{Command, ResponseBody};
use ludion_spatial::Shape;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// The swing a game would start, and when: `start` inserts it, `restart` bumps its id, `stop`
/// removes it, `reinsert` removes it after `melee_step` and inserts a fresh copy the next tick,
/// `hold_from..hold_to` holds the gameplay clock (0 = never).
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
struct SwingOrder {
    start: u64,
    restart: u64,
    stop: u64,
    reinsert: u64,
    hold_from: u64,
    hold_to: u64,
    swing: MeleeSwing,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq)]
struct Logged {
    frame: u64,
    entity: u32,
    fraction: f32,
}

/// Every hit the reader saw, in report order; a component so it reaches `WorldHash`.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
struct HitLog {
    hits: Vec<Logged>,
}

const START: u64 = 3;

fn orders(world: &mut World) -> Vec<(EntityId, SwingOrder)> {
    world
        .query_ids::<(&SwingOrder,)>()
        .map(|(id, (order,))| (id, order.clone()))
        .collect()
}

fn hold(world: &mut World, ctx: &SystemCtx) {
    let frame = ctx.frame.as_u64();
    if orders(world)
        .iter()
        .any(|(_, o)| o.hold_from != 0 && (o.hold_from..o.hold_to).contains(&frame))
    {
        world.resource_mut::<GameClock>().unwrap().hold();
    }
}

fn start_swing(world: &mut World, ctx: &SystemCtx) {
    let frame = ctx.frame.as_u64();
    for (id, order) in orders(world) {
        if frame == order.start || (order.reinsert != 0 && frame == order.reinsert + 1) {
            world.insert(id, order.swing.clone()).unwrap();
        } else if frame == order.restart
            && let Ok(Some(swing)) = world.get_mut::<MeleeSwing>(id)
        {
            swing.swing += 1;
        } else if frame == order.stop {
            world.remove::<MeleeSwing>(id).unwrap();
        }
    }
}

/// Removes the swing after `melee_step` ran, so `melee_step` never sees the gap.
fn remove_swing(world: &mut World, ctx: &SystemCtx) {
    let frame = ctx.frame.as_u64();
    for (id, order) in orders(world) {
        if order.reinsert != 0 && frame == order.reinsert {
            world.remove::<MeleeSwing>(id).unwrap();
        }
    }
}

fn read_hits(world: &mut World, ctx: &SystemCtx) {
    let ids: Vec<EntityId> = world
        .query_ids::<(&MeleeSwingState,)>()
        .map(|(id, _)| id)
        .collect();
    for id in ids {
        let new: Vec<Logged> = world
            .get::<MeleeSwingState>(id)
            .unwrap()
            .unwrap()
            .new_hits()
            .iter()
            .map(|hit| Logged {
                frame: ctx.frame.as_u64(),
                entity: hit.entity.expect("a live target").index(),
                fraction: hit.fraction,
            })
            .collect();
        let mut log = world
            .get::<HitLog>(id)
            .unwrap()
            .cloned()
            .unwrap_or_default();
        log.hits.extend(new);
        world.insert(id, log).unwrap();
    }
}

fn builder() -> EngineBuilder {
    builder_reading(false)
}

/// The test schedule; `socket_reads` adds the pose reads a socket swing on a character makes.
fn builder_reading(socket_reads: bool) -> EngineBuilder {
    let builder = Engine::builder()
        .components(|reg| {
            reg.register::<SwingOrder>("SwingOrder")?;
            reg.register::<HitLog>("HitLog")?;
            Ok(())
        })
        .system("hold", hold)
        .query::<(&SwingOrder,)>()
        .system("start_swing", start_swing)
        .query::<(&SwingOrder,)>()
        .query::<(&mut MeleeSwing,)>()
        .system("melee_step", melee_step)
        .query::<(&MeleeSwing,)>()
        .query::<(&mut MeleeSwing,)>()
        .query::<(&mut MeleeSwingState,)>()
        .query::<(&Transform,)>();
    let builder = if socket_reads {
        builder
            .query::<(&Animation,)>()
            .query::<(&AnimationLayers,)>()
            .query::<(&BlendClock,)>()
    } else {
        builder
    };
    builder
        .system("remove_swing", remove_swing)
        .query::<(&SwingOrder,)>()
        .query::<(&mut MeleeSwing,)>()
        .system("read_hits", read_hits)
        .query::<(&MeleeSwingState,)>()
        .query::<(&HitLog,)>()
        .query::<(&mut HitLog,)>()
}

/// A static sphere collider entity.
pub(crate) fn sphere(name: &str, at: [f32; 3], radius: f32, layer: Option<&str>) -> String {
    let layer = layer.map_or(String::new(), |l| format!("        layer: {l}\n"));
    format!(
        "  - name: {name}
    components:
      Transform:
        translation:
          - {:?}
          - {:?}
          - {:?}
      Collider:
        shape:
          sphere:
            radius: {radius:?}
        body: static
{layer}",
        at[0], at[1], at[2]
    )
}

/// The attacker plus `targets`, under a physics section declaring `enemy` and `debris`.
fn scene(targets: &[String]) -> String {
    let mut text = String::from(
        "format: 1
seed: 3
physics:
  space: free
  layers:
    - name: enemy
    - name: debris
entities:
",
    );
    text.push_str(&sphere("attacker", [0.0; 3], 1.8, None));
    for target in targets {
        text.push_str(target);
    }
    text
}

/// A point on the blade's circle (radius 2 about +Y) at `deg`; 0° is +Z, +90° is +X.
fn on_arc(deg: f32) -> [f32; 3] {
    let (sin, cos) = ludion_core::math::sin_cos(deg * core::f32::consts::PI / 180.0);
    [2.0 * sin, 0.0, 2.0 * cos]
}

/// A capsule blade from 1.5 to 2.5 m out, swung about +Y from `from` to `to` over `ticks`.
fn blade(from: f32, to: f32, ticks: u32) -> MeleeSwing {
    MeleeSwing {
        swing: 1,
        shape: Shape::Capsule {
            half_height: 0.5,
            radius: 0.1,
        },
        offset: [0.0, 0.0, 2.0],
        rotation: [90.0, 0.0, 0.0],
        pose: MeleePose::Arc(MeleeArc {
            from_deg: from,
            to_deg: to,
            ticks,
            axis: [0.0, 1.0, 0.0],
            pivot: [0.0; 3],
        }),
        include: LayerSet::default(),
        ignore: LayerSet::default(),
        sensors: false,
        started: false,
    }
}

fn order(swing: MeleeSwing) -> SwingOrder {
    SwingOrder {
        start: START,
        restart: 0,
        stop: 0,
        reinsert: 0,
        hold_from: 0,
        hold_to: 0,
        swing,
    }
}

fn named(world: &World, name: &str) -> EntityId {
    world
        .entities()
        .find(|&id| {
            world
                .get::<Name>(id)
                .ok()
                .flatten()
                .is_some_and(|n| n.0 == name)
        })
        .unwrap_or_else(|| panic!("the scene has `{name}`"))
}

fn engine_with(targets: &[String], order: SwingOrder) -> Engine {
    let mut engine = builder().build().expect("boots");
    engine.load_inline_scene(&scene(targets)).unwrap();
    let attacker = named(engine.world(), "attacker");
    engine.world_mut().insert(attacker, order).unwrap();
    engine
}

fn run(engine: &mut Engine, ticks: u64) {
    for _ in 0..ticks {
        engine.advance_live();
    }
}

fn log(engine: &Engine) -> Vec<Logged> {
    let attacker = named(engine.world(), "attacker");
    engine
        .world()
        .get::<HitLog>(attacker)
        .unwrap()
        .map_or_else(Vec::new, |log| log.hits.clone())
}

fn state(engine: &Engine) -> Option<MeleeSwingState> {
    let attacker = named(engine.world(), "attacker");
    engine
        .world()
        .get::<MeleeSwingState>(attacker)
        .unwrap()
        .cloned()
}

fn index(engine: &Engine, name: &str) -> u32 {
    named(engine.world(), name).index()
}

fn struck(engine: &Engine) -> Vec<u32> {
    log(engine).iter().map(|hit| hit.entity).collect()
}

#[test]
fn a_target_between_tick_poses_is_struck_once_mid_sweep() {
    // Tick poses sit at −90°, 0° and 90°; the target at −45° touches none of them.
    let targets = [sphere("target", on_arc(-45.0), 0.1, None)];
    let mut engine = engine_with(&targets, order(blade(-90.0, 90.0, 2)));
    run(&mut engine, START + 6);
    let hits = log(&engine);
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits[0].entity, index(&engine, "target"));
    assert!(
        hits[0].fraction > 0.0 && hits[0].fraction < 1.0,
        "{:?}",
        hits[0]
    );
    // No tick-end pose overlaps it: a one-tick swing ending at each pose strikes nothing.
    for (from, to) in [(-90.0, -90.0), (0.0, 0.0), (90.0, 90.0)] {
        let mut still = engine_with(&targets, order(blade(from, to, 1)));
        run(&mut still, START + 3);
        assert!(log(&still).is_empty(), "the pose at {from}° overlaps");
    }
}

#[test]
fn a_target_inside_every_tick_is_struck_once_per_swing_id() {
    // A ring the blade overlaps through the whole swing.
    let targets = [sphere("ring", [0.0; 3], 2.2, Some("enemy"))];
    let mut swing_order = order(blade(-90.0, 90.0, 6));
    swing_order.restart = START + 8;
    let mut engine = engine_with(&targets, swing_order);
    run(&mut engine, START + 7);
    let ring = index(&engine, "ring");
    assert_eq!(struck(&engine), [ring], "once over six ticks");
    run(&mut engine, 6);
    assert_eq!(struck(&engine), [ring, ring], "once more after the id bump");
}

#[test]
fn hits_come_in_sweep_order_and_ties_in_entity_order() {
    // Declared against sweep order; the twins share a spot, so they tie on fraction.
    let targets = [
        sphere("late", on_arc(60.0), 0.1, None),
        sphere("twin_b", on_arc(-30.0), 0.1, None),
        sphere("twin_a", on_arc(-30.0), 0.1, None),
        sphere("early", on_arc(-60.0), 0.1, None),
    ];
    let mut engine = engine_with(&targets, order(blade(-90.0, 90.0, 1)));
    run(&mut engine, START + 3);
    let hits = log(&engine);
    let (twin_low, twin_high) = {
        let (a, b) = (index(&engine, "twin_a"), index(&engine, "twin_b"));
        (a.min(b), a.max(b))
    };
    assert_eq!(
        struck(&engine),
        [
            index(&engine, "early"),
            twin_low,
            twin_high,
            index(&engine, "late")
        ],
        "{hits:?}"
    );
    assert!(
        hits.iter().all(|hit| hit.frame == hits[0].frame),
        "one tick"
    );
    assert_eq!(hits[1].fraction, hits[2].fraction);
    assert!(hits[0].fraction < hits[1].fraction && hits[2].fraction < hits[3].fraction);
}

#[test]
fn an_arc_sweeps_a_line_of_ten_and_strikes_all_ten() {
    // Ten soldiers on the line z = 2, x from −1.5 to 1.5 (−37° to 37° about +Y), declared right to
    // left so entity order runs against sweep order. Tick poses sit at −60°, −20°, 20° and 60°.
    let xs: Vec<f32> = (0..10).map(|i| -1.5 + i as f32 / 3.0).collect();
    let targets: Vec<String> = xs
        .iter()
        .enumerate()
        .rev()
        .map(|(i, &x)| sphere(&format!("s{i}"), [x, 0.0, 2.0], 0.1, None))
        .collect();
    let mut engine = engine_with(&targets, order(blade(-60.0, 60.0, 3)));
    run(&mut engine, START + 4);
    let hits = log(&engine);
    let line: Vec<u32> = (0..10).map(|i| index(&engine, &format!("s{i}"))).collect();
    assert_eq!(
        struck(&engine),
        line,
        "all ten, each once, in sweep order: {hits:?}"
    );
    let frames: std::collections::BTreeSet<u64> = hits.iter().map(|hit| hit.frame).collect();
    assert!(
        frames.len() >= 3,
        "the hits span the swing's ticks: {hits:?}"
    );
    assert!(
        hits.iter()
            .any(|hit| hit.fraction > 0.0 && hit.fraction < 1.0),
        "some soldiers fall between tick poses: {hits:?}"
    );
    run(&mut engine, 6);
    assert_eq!(log(&engine), hits, "no repeat once the swing is done");
}

#[test]
fn layers_filter_the_swing_and_the_attacker_is_never_struck() {
    let targets = [
        sphere("foe", on_arc(-45.0), 0.1, Some("enemy")),
        sphere("crate", on_arc(0.0), 0.1, Some("debris")),
        sphere("bystander", on_arc(45.0), 0.1, None),
    ];
    let foe_crate_bystander = |engine: &Engine| {
        [
            index(engine, "foe"),
            index(engine, "crate"),
            index(engine, "bystander"),
        ]
    };

    let mut open = engine_with(&targets, order(blade(-90.0, 90.0, 2)));
    run(&mut open, START + 4);
    assert_eq!(struck(&open), foe_crate_bystander(&open), "no filter");

    let mut ignoring = blade(-90.0, 90.0, 2);
    ignoring.ignore = LayerSet::from(vec!["debris".to_string()]);
    let mut engine = engine_with(&targets, order(ignoring));
    run(&mut engine, START + 4);
    let [foe, _, bystander] = foe_crate_bystander(&engine);
    assert_eq!(struck(&engine), [foe, bystander], "debris ignored");

    let mut including = blade(-90.0, 90.0, 2);
    including.include = LayerSet::from(vec!["enemy".to_string()]);
    let mut engine = engine_with(&targets, order(including));
    run(&mut engine, START + 4);
    assert_eq!(struck(&engine), [foe], "only enemies");
}

#[test]
fn an_unknown_layer_reports_l4394_once_and_strikes_nothing() {
    let targets = [sphere("foe", on_arc(-45.0), 0.1, Some("enemy"))];
    let mut unknown = blade(-90.0, 90.0, 4);
    unknown.ignore = LayerSet::from(vec!["nope".to_string()]);
    let mut engine = engine_with(&targets, order(unknown));
    run(&mut engine, START + 8);
    assert!(log(&engine).is_empty());
    let reported: Vec<String> = engine
        .world()
        .resource::<Diagnostics>()
        .unwrap()
        .reported(code::MELEE_SWEEP_FAILED)
        .map(str::to_string)
        .collect();
    assert_eq!(reported.len(), 1, "{reported:?}");
    let state = state(&engine).unwrap();
    assert!(state.faulted);
    assert!(state.finished(4), "a faulted swing still runs its course");
}

#[test]
fn a_swing_started_before_physics_strikes_later_targets_without_a_fault() {
    // Tick 0's pose(0) overlap runs before physics has stepped, so `early`, which the blade starts
    // inside, is first seen on tick 1's sweep from that pose; `late` follows.
    let targets = [
        sphere("early", on_arc(-90.0), 0.1, None),
        sphere("late", on_arc(20.0), 0.1, None),
    ];
    let mut at_zero = order(blade(-90.0, 90.0, 4));
    at_zero.start = 0;
    let mut engine = engine_with(&targets, at_zero);
    run(&mut engine, 8);
    assert_eq!(
        struck(&engine),
        [index(&engine, "early"), index(&engine, "late")]
    );
    assert_eq!(log(&engine)[0].frame, 1, "{:?}", log(&engine));
    assert!(!state(&engine).unwrap().faulted);
    let failed = engine
        .world()
        .resource::<Diagnostics>()
        .unwrap()
        .reported(code::MELEE_SWEEP_FAILED)
        .count();
    assert_eq!(failed, 0, "no physics yet is not a fault");
}

fn melee_step_not_run(engine: &Engine) -> Vec<String> {
    engine
        .world()
        .resource::<Diagnostics>()
        .unwrap()
        .reported(code::MELEE_STEP_NOT_RUN)
        .map(str::to_string)
        .collect()
}

#[test]
fn a_swing_without_melee_step_warns_once_and_with_it_never() {
    let targets = [sphere("foe", on_arc(-45.0), 0.1, None)];
    let mut forgot = Engine::builder()
        .components(|reg| {
            reg.register::<SwingOrder>("SwingOrder")?;
            Ok(())
        })
        .system("start_swing", start_swing)
        .query::<(&SwingOrder,)>()
        .query::<(&mut MeleeSwing,)>()
        .build()
        .expect("boots");
    forgot.load_inline_scene(&scene(&targets)).unwrap();
    let attacker = named(forgot.world(), "attacker");
    forgot
        .world_mut()
        .insert(attacker, order(blade(-90.0, 90.0, 4)))
        .unwrap();
    run(&mut forgot, START + 8);
    assert_eq!(melee_step_not_run(&forgot), ["melee_step"]);

    let mut scheduled = engine_with(&targets, order(blade(-90.0, 90.0, 4)));
    run(&mut scheduled, START + 8);
    assert!(melee_step_not_run(&scheduled).is_empty());
    assert_eq!(log(&scheduled).len(), 1, "the scheduled swing strikes");
}

/// Four targets over a six-tick arc: hits land on several ticks.
fn spread() -> (Vec<String>, SwingOrder) {
    let targets = [-75.0, -20.0, 25.0, 70.0]
        .iter()
        .enumerate()
        .map(|(i, deg)| sphere(&format!("t{i}"), on_arc(*deg), 0.1, None))
        .collect();
    (targets, order(blade(-90.0, 90.0, 6)))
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
    let traces: Vec<(Vec<u64>, Vec<Logged>)> = [1, 2, 8]
        .into_iter()
        .map(|n| {
            ludion_core::par::with_threads(n, || {
                let (targets, swing_order) = spread();
                let mut engine = engine_with(&targets, swing_order);
                let hashes = trace(&mut engine, START + 10);
                (hashes, log(&engine))
            })
        })
        .collect();
    assert_eq!(traces[0].1.len(), 4, "every target struck");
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
fn a_restore_mid_swing_continues_the_same_trace_without_re_reporting() {
    let (targets, swing_order) = spread();
    let mut straight = engine_with(&targets, swing_order.clone());
    let whole = trace(&mut straight, START + 10);

    let mut first = engine_with(&targets, swing_order);
    let split = START as usize + 3;
    let head = trace(&mut first, split as u64);
    assert_eq!(head, whole[..split]);
    let before = log(&first);
    assert!(
        !before.is_empty() && before.len() < 4,
        "mid-swing: {before:?}"
    );
    let snapshot = snapshot_of(&mut first);

    let mut restored = builder().build().expect("boots");
    restored
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .expect("restores");
    let tail = trace(&mut restored, (whole.len() - split) as u64);
    assert_eq!(tail, whole[split..], "the restored run matches");
    let mut entities = struck(&restored);
    assert_eq!(log(&restored), log(&straight));
    entities.sort_unstable();
    entities.dedup();
    assert_eq!(entities.len(), 4, "no target re-reported");
}

#[test]
fn a_finished_swing_sweeps_nothing_and_removal_drops_the_state() {
    let targets = [sphere("ring", [0.0; 3], 2.2, None)];
    let mut swing_order = order(blade(-90.0, 90.0, 2));
    swing_order.stop = START + 6;
    let mut engine = engine_with(&targets, swing_order);
    run(&mut engine, START + 3);
    let done = state(&engine).unwrap();
    assert!(done.finished(2));
    assert_eq!(done.elapsed, 2.0);
    // Forget the strike: a sweep past the end would report the ring again.
    let attacker = named(engine.world(), "attacker");
    engine
        .world_mut()
        .get_mut::<MeleeSwingState>(attacker)
        .unwrap()
        .unwrap()
        .struck
        .clear();
    run(&mut engine, 2);
    assert_eq!(log(&engine).len(), 1, "no sweep after the swing ends");
    assert_eq!(state(&engine).unwrap().elapsed, 2.0);
    run(&mut engine, 2);
    assert!(
        state(&engine).is_none(),
        "removing the swing drops its state"
    );
}

#[test]
fn a_held_clock_freezes_the_swing() {
    let targets: [String; 0] = [];
    let elapsed_by_tick = |held: bool| {
        let mut swing_order = order(blade(-90.0, 90.0, 6));
        if held {
            swing_order.hold_from = START + 2;
            swing_order.hold_to = START + 5;
        }
        let mut engine = engine_with(&targets, swing_order);
        run(&mut engine, START + 1);
        (0..12)
            .map(|_| {
                engine.advance_live();
                state(&engine).unwrap().elapsed
            })
            .collect::<Vec<f32>>()
    };
    let free = elapsed_by_tick(false);
    let held = elapsed_by_tick(true);
    let frozen = held
        .windows(2)
        .filter(|w| w[0] == w[1] && w[0] < 6.0)
        .count();
    assert_eq!(frozen, 3, "three held ticks: {held:?}");
    let finished_at = |trace: &[f32]| trace.iter().position(|&e| e == 6.0).unwrap();
    assert_eq!(
        finished_at(&held),
        finished_at(&free) + 3,
        "{free:?} {held:?}"
    );
}

#[test]
fn the_declared_queries_pass_the_drift_gate() {
    let (targets, mut swing_order) = spread();
    swing_order.reinsert = START + 2;
    let mut engine = builder().build().expect("boots");
    engine.load_inline_scene(&scene(&targets)).unwrap();
    let attacker = named(engine.world(), "attacker");
    engine.world_mut().insert(attacker, swing_order).unwrap();
    let report = ludion_engine::check_query_drift_with(&mut engine, |e| {
        e.execute(Command::SimStep(SimStepParams {
            ticks: START + 8,
            hash: false,
        }))
        .map(|_| ())
    })
    .unwrap();
    assert!(report.is_clean(), "{report}");
}

fn reported(engine: &Engine, code: ludion_core::diagnostics::DiagnosticCode) -> Vec<String> {
    engine
        .world()
        .resource::<Diagnostics>()
        .unwrap()
        .reported(code)
        .map(str::to_string)
        .collect()
}

#[test]
fn a_fresh_swing_reinserted_under_the_same_id_strikes_again() {
    let targets = [sphere("ring", [0.0; 3], 2.2, None)];
    let mut swing_order = order(blade(-90.0, 90.0, 6));
    swing_order.reinsert = START + 2;
    let mut engine = engine_with(&targets, swing_order);
    run(&mut engine, START + 2);
    let ring = index(&engine, "ring");
    assert_eq!(struck(&engine), [ring]);
    assert!(state(&engine).unwrap().elapsed < 6.0, "still mid-swing");
    run(&mut engine, 3);
    assert_eq!(struck(&engine), [ring, ring], "the fresh swing restarted");
    let attacker = named(engine.world(), "attacker");
    let live = engine.world().get::<MeleeSwing>(attacker).unwrap().unwrap();
    assert!(live.started, "melee_step marks the running swing");
    assert_eq!(live.swing, 1, "same id");
}

/// A kinematic sphere under `parent` (a scene index), at `at` in the parent's frame.
fn child(name: &str, parent: u32, at: [f32; 3], radius: f32) -> String {
    format!(
        "  - name: {name}
    components:
      Parent:
        index: {parent}
        generation: 0
      Transform:
        translation:
          - {:?}
          - {:?}
          - {:?}
      Collider:
        shape:
          sphere:
            radius: {radius:?}
        body: kinematic
",
        at[0], at[1], at[2]
    )
}

#[test]
fn the_attackers_children_and_grandchildren_are_never_struck() {
    // Scene indices: attacker 0, hand 1, gem 2, foe 3. The gem sits under the hand.
    let targets = [
        child("hand", 0, on_arc(-45.0), 0.1),
        child("gem", 1, [0.0, 0.0, 0.0], 0.15),
        sphere("foe", on_arc(45.0), 0.1, None),
    ];
    let mut engine = engine_with(&targets, order(blade(-90.0, 90.0, 2)));
    assert_eq!([index(&engine, "attacker"), index(&engine, "hand")], [0, 1]);
    run(&mut engine, START + 4);
    assert_eq!(struck(&engine), [index(&engine, "foe")]);
    // Control: the same colliders under another entity are struck.
    let loose = [
        child("hand", 4, on_arc(-45.0), 0.1),
        child("gem", 4, on_arc(-45.0), 0.15),
        sphere("foe", on_arc(45.0), 0.1, None),
        "  - name: anchor\n    components:\n      Transform: {}\n".to_string(),
    ];
    let mut engine = engine_with(&loose, order(blade(-90.0, 90.0, 2)));
    run(&mut engine, START + 4);
    assert_eq!(struck(&engine).len(), 3, "{:?}", log(&engine));
}

/// A static sensor sphere.
fn sensor(name: &str, at: [f32; 3], radius: f32) -> String {
    format!("{}        sensor: true\n", sphere(name, at, radius, None))
}

#[test]
fn sensors_are_struck_only_on_opt_in() {
    let targets = [
        sensor("zone", on_arc(-45.0), 0.1),
        sphere("foe", on_arc(45.0), 0.1, None),
    ];
    let mut solid = engine_with(&targets, order(blade(-90.0, 90.0, 2)));
    run(&mut solid, START + 4);
    assert_eq!(
        struck(&solid),
        [index(&solid, "foe")],
        "default: solids only"
    );

    let mut opted = blade(-90.0, 90.0, 2);
    opted.sensors = true;
    let mut engine = engine_with(&targets, order(opted));
    run(&mut engine, START + 4);
    assert_eq!(
        struck(&engine),
        [index(&engine, "zone"), index(&engine, "foe")]
    );
}

/// Walks the attacker 1 m along +X and turns it 30° about +Y per tick from `START`, after
/// `melee_step`, so the next tick sweeps the motion.
fn walk_and_turn(world: &mut World, ctx: &SystemCtx) {
    let k = ctx.frame.as_u64().saturating_sub(START) as f32;
    let attacker = named(world, "attacker");
    let transform = world.get_mut::<Transform>(attacker).unwrap().unwrap();
    transform.translation = [k, 0.0, 0.0];
    transform.rotation = [0.0, 30.0 * k, 0.0];
}

#[test]
fn a_moving_and_turning_attacker_sweeps_its_combined_motion() {
    // The blade is fixed at 2 m on the attacker's +Z. Over one tick the attacker goes from
    // (x 1, yaw 30°) to (x 2, yaw 60°); halfway, at (x 1.5, yaw 45°), the blade's centre is at
    // (1.5 + √2, 0, √2), which neither tick-end pose reaches. `away` sits beyond the blade's tip
    // over the whole walk.
    let half = core::f32::consts::SQRT_2;
    let scene_text = format!(
        "format: 1
seed: 3
physics:
  space: free
entities:
  - name: attacker
    components:
      Transform: {{}}
{}{}",
        sphere("mid", [1.5 + half, 0.0, half], 0.1, None),
        sphere("away", [2.0, 0.0, 3.0], 0.1, None)
    );
    let mut engine = builder()
        .system("walk_and_turn", walk_and_turn)
        .build()
        .expect("boots");
    engine.load_inline_scene(&scene_text).unwrap();
    let attacker = named(engine.world(), "attacker");
    engine
        .world_mut()
        .insert(attacker, order(blade(0.0, 0.0, 6)))
        .unwrap();
    run(&mut engine, START + 8);
    let hits = log(&engine);
    assert_eq!(struck(&engine), [index(&engine, "mid")], "{hits:?}");
    assert!(hits[0].fraction > 0.0 && hits[0].fraction < 1.0, "{hits:?}");
}

/// A one-tick, nearly still swing of `shape` at 2 m on +Z with orientation `rotation`.
fn held(shape: Shape, rotation: [f32; 3]) -> MeleeSwing {
    let mut swing = blade(-2.0, 2.0, 1);
    swing.shape = shape;
    swing.rotation = rotation;
    swing
}

#[test]
fn the_shape_rotation_orients_a_box_and_a_capsule() {
    // The target sits 0.5 m to the side of the blade's centre: only a shape laid along X reaches it.
    let targets = [sphere("side", [0.5, 0.0, 2.0], 0.1, None)];
    let bar = Shape::Box {
        half_extents: [0.05, 0.05, 0.6],
    };
    let rod = Shape::Capsule {
        half_height: 0.6,
        radius: 0.05,
    };
    for (shape, along_z, along_x) in [
        (bar.clone(), [0.0, 0.0, 0.0], [0.0, 90.0, 0.0]),
        (rod.clone(), [90.0, 0.0, 0.0], [0.0, 0.0, 90.0]),
    ] {
        let mut radial = engine_with(&targets, order(held(shape.clone(), along_z)));
        run(&mut radial, START + 3);
        assert!(log(&radial).is_empty(), "{shape:?} along Z misses");
        let mut across = engine_with(&targets, order(held(shape.clone(), along_x)));
        run(&mut across, START + 3);
        assert_eq!(
            struck(&across),
            [index(&across, "side")],
            "{shape:?} along X hits"
        );
    }
}

#[test]
fn a_capped_sweep_reports_l4395_once_per_swing_id() {
    // 180° per tick at a 2.6 m reach with a 0.1 m blade needs ~164 sub-steps.
    let mut swing_order = order(blade(-180.0, 180.0, 2));
    swing_order.restart = START + 4;
    let mut engine = engine_with(&[], swing_order);
    run(&mut engine, START + 4);
    let attacker = named(engine.world(), "attacker");
    assert_eq!(
        reported(&engine, code::MELEE_SUBSTEP_CAP),
        [format!("{attacker}/1@{START}/cap")],
        "once over both capped ticks"
    );
    run(&mut engine, 4);
    let restarted = START + 4;
    assert_eq!(
        reported(&engine, code::MELEE_SUBSTEP_CAP),
        [
            format!("{attacker}/1@{START}/cap"),
            format!("{attacker}/2@{restarted}/cap")
        ],
        "once more for the new id"
    );
    // A swing within the cap never reports.
    let mut calm = engine_with(&[], order(blade(-90.0, 90.0, 6)));
    run(&mut calm, START + 8);
    assert!(reported(&calm, code::MELEE_SUBSTEP_CAP).is_empty());
}

#[test]
fn a_fresh_start_under_the_same_id_reports_l4394_and_l4395_again() {
    let mut faulty = blade(-90.0, 90.0, 4);
    faulty.ignore = LayerSet::from(vec!["nope".to_string()]);
    let capped = blade(-180.0, 180.0, 2);
    for (code, swing, suffix) in [
        (code::MELEE_SWEEP_FAILED, faulty, ""),
        (code::MELEE_SUBSTEP_CAP, capped, "/cap"),
    ] {
        let mut swing_order = order(swing);
        swing_order.reinsert = START + 2;
        let mut engine = engine_with(&[], swing_order);
        run(&mut engine, START + 2);
        let attacker = named(engine.world(), "attacker");
        assert_eq!(
            reported(&engine, code),
            [format!("{attacker}/1@{START}{suffix}")]
        );
        run(&mut engine, 8);
        let again = START + 3;
        assert_eq!(
            reported(&engine, code),
            [
                format!("{attacker}/1@{START}{suffix}"),
                format!("{attacker}/1@{again}{suffix}")
            ],
            "the fresh start reports once more, and only once"
        );
        assert_eq!(state(&engine).unwrap().started_frame, again);
    }
}

#[test]
fn a_struck_target_despawned_before_a_snapshot_keeps_its_dead_id_through_restore() {
    let targets = [sphere("foe", on_arc(-45.0), 0.1, None)];
    let mut engine = engine_with(&targets, order(blade(-90.0, 90.0, 6)));
    run(&mut engine, START + 3);
    let foe = named(engine.world(), "foe");
    assert_eq!(state(&engine).unwrap().struck[0].entity, Some(foe));
    engine.world_mut().despawn(foe).unwrap();
    let snapshot = snapshot_of(&mut engine);
    let mut restored = builder().build().expect("boots");
    restored
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .expect("restores");
    // A snapshot restores ids verbatim: the hit keeps the dead id, which no longer resolves.
    assert_eq!(state(&restored).unwrap().struck[0].entity, Some(foe));
    assert!(!restored.world().is_alive(foe));
    run(&mut restored, 4);
    let after = state(&restored).unwrap();
    assert!(after.finished(6), "the swing runs on");
    assert_eq!(after.struck.len(), 1);
}

#[test]
fn a_struck_ref_follows_its_target_through_scene_save_and_load() {
    let root = std::env::temp_dir().join(format!("ludion-melee-save-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    // `filler` comes before `foe`, so despawning it moves `foe` down a slot on reload.
    let targets = [
        sphere("filler", [0.0, 10.0, 0.0], 0.1, None),
        sphere("foe", on_arc(-45.0), 0.1, None),
    ];
    let mut engine = builder().project_root(&root).build().expect("boots");
    engine.load_inline_scene(&scene(&targets)).unwrap();
    let attacker = named(engine.world(), "attacker");
    engine
        .world_mut()
        .insert(attacker, order(blade(-90.0, 90.0, 6)))
        .unwrap();
    run(&mut engine, START + 3);
    let foe_before = named(engine.world(), "foe");
    assert_eq!(state(&engine).unwrap().struck[0].entity, Some(foe_before));
    let filler = named(engine.world(), "filler");
    engine.world_mut().despawn(filler).unwrap();
    ludion_engine::dispatch(
        &mut engine,
        Command::SceneSave(ludion_protocol::command::SceneSaveParams {
            path: "melee.yaml".to_string(),
            force: true,
        }),
    )
    .expect("saves");

    let mut fresh = builder().project_root(&root).build().expect("boots");
    ludion_engine::dispatch(
        &mut fresh,
        Command::SceneLoad(ludion_protocol::command::SceneLoadParams {
            path: "melee.yaml".to_string(),
        }),
    )
    .expect("loads");
    let foe_after = named(fresh.world(), "foe");
    assert_ne!(foe_after, foe_before, "the reload moved the target");
    assert_eq!(state(&fresh).unwrap().struck[0].entity, Some(foe_after));
    let _ = std::fs::remove_dir_all(&root);
}

// ---- Socket swings: a shape riding a skin joint's clip pose ----

pub(crate) const SOCKET_JOINT: &str = "lower_arm_l";

fn gallery() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/gallery")
}

/// A scratch copy of the gallery mannequin and a voxel figure; `spin_speed` retimes `spin`.
pub(crate) fn socket_project(name: &str, spin_speed: Option<f32>) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("ludion-melee-socket-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for sub in ["characters", "meshes", "clips", "voxels/parts"] {
        std::fs::create_dir_all(dir.join(sub)).unwrap();
    }
    for file in [
        "characters/mannequin.assembly.yaml",
        "meshes/skin-mannequin.mesh.yaml",
        "clips/idle.anim.yaml",
        "clips/jump.anim.yaml",
        "clips/run.anim.yaml",
        "clips/spin.anim.yaml",
        "voxels/figure.assembly.yaml",
        "voxels/parts/torso.part.yaml",
        "voxels/parts/head.part.yaml",
        "voxels/parts/arm.part.yaml",
    ] {
        std::fs::copy(gallery().join(file), dir.join(file)).unwrap();
    }
    if let Some(speed) = spin_speed {
        let path = dir.join("characters/mannequin.assembly.yaml");
        let text = std::fs::read_to_string(&path).unwrap();
        let from = "  spin: \"../clips/spin.anim.yaml\"";
        assert!(text.contains(from), "the mannequin binds spin plainly");
        let to = format!("  spin:\n    clip: \"../clips/spin.anim.yaml\"\n    speed: {speed:?}");
        std::fs::write(&path, text.replace(from, &to)).unwrap();
    }
    dir
}

/// The mannequin as the attacker at the origin, playing `spin` (with `animation_extra` lines),
/// plus `targets`.
fn socket_scene(animation_extra: &str, targets: &[String]) -> String {
    let mut text = format!(
        "format: 1
seed: 3
physics:
  space: free
entities:
  - name: attacker
    components:
      Transform: {{}}
      Mesh:
        shape:
          assembly: characters/mannequin.assembly.yaml
      Animation:
        clip: spin
{animation_extra}"
    );
    for target in targets {
        text.push_str(target);
    }
    text
}

/// A small sphere riding `joint`, over `ticks`.
fn socket_swing(joint: &str, skin: Option<EntityId>, ticks: u32) -> MeleeSwing {
    MeleeSwing {
        swing: 1,
        shape: Shape::Sphere { radius: 0.02 },
        offset: [0.0; 3],
        rotation: [0.0; 3],
        pose: MeleePose::Socket(MeleeSocket {
            skin,
            joint: joint.to_string(),
            ticks,
        }),
        include: LayerSet::default(),
        ignore: LayerSet::default(),
        sensors: false,
        started: false,
    }
}

fn socket_engine(root: &Path, scene: &str, order: SwingOrder) -> Engine {
    let mut engine = builder_reading(true)
        .project_root(root)
        .build()
        .expect("boots");
    engine.load_inline_scene(scene).unwrap();
    let attacker = named(engine.world(), "attacker");
    engine.world_mut().insert(attacker, order).unwrap();
    engine
}

fn at(tick: u64) -> SimTime {
    SimTime::from_ticks(tick, TickRate::DEFAULT)
}

/// The joint's world position at whole tick `tick`, as the sim reads it (the skin sits at the
/// origin, unrotated).
fn joint_at(engine: &Engine, tick: u64) -> [f32; 3] {
    let skin = named(engine.world(), "attacker");
    sim_posed_joint_probe(engine.world(), skin, SOCKET_JOINT, at(tick), at(tick))
        .expect("the joint resolves")
        .translation
}

fn midpoint(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [0, 1, 2].map(|i| 0.5 * (a[i] + b[i]))
}

fn distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    let d = [0, 1, 2].map(|i| a[i] - b[i]);
    (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
}

/// Target spheres (radius 0.02) at the chord midpoints of the joint's whole-tick positions
/// `(k, k + 1)`, for each `k` in `ticks`.
fn socket_targets(root: &Path, ticks: &[u64]) -> (Vec<String>, Vec<[f32; 3]>) {
    let probe = socket_engine(
        root,
        &socket_scene("", &[]),
        order(socket_swing(SOCKET_JOINT, None, 20)),
    );
    let spots: Vec<[f32; 3]> = ticks
        .iter()
        .map(|&k| midpoint(joint_at(&probe, k), joint_at(&probe, k + 1)))
        .collect();
    let targets = spots
        .iter()
        .enumerate()
        .map(|(i, &spot)| sphere(&format!("t{i}"), spot, 0.02, None))
        .collect();
    (targets, spots)
}

#[test]
fn the_sim_joint_read_matches_the_drawn_joint() {
    let root = socket_project("read", None);
    let engine = socket_engine(
        &root,
        &socket_scene("        hold: 1\n", &[]),
        order(socket_swing(SOCKET_JOINT, None, 20)),
    );
    let skin = named(engine.world(), "attacker");
    for tick in [0, 5, 8, 9, 13, 20, 30] {
        let sim =
            sim_posed_joint_probe(engine.world(), skin, SOCKET_JOINT, at(tick), at(tick)).unwrap();
        let drawn = posed_joint_world(engine.world(), skin, SOCKET_JOINT, at(tick))
            .unwrap()
            .unwrap()
            .trs;
        for i in 0..3 {
            assert!(
                (sim.translation[i] - drawn.translation[i]).abs() < 1e-4,
                "tick {tick}: {sim:?} vs {drawn:?}"
            );
        }
        let dot: f32 = (0..4).map(|i| sim.rotation[i] * drawn.rotation[i]).sum();
        assert!(
            (dot.abs() - 1.0).abs() < 1e-4,
            "tick {tick}: {sim:?} vs {drawn:?}"
        );
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_target_between_a_sockets_tick_poses_is_struck_once_mid_sweep() {
    let root = socket_project("tunnel", None);
    let (targets, spots) = socket_targets(&root, &[8]);
    let mut engine = socket_engine(
        &root,
        &socket_scene("", &targets),
        order(socket_swing(SOCKET_JOINT, None, 20)),
    );
    // No whole-tick pose overlaps it: only the swept path between ticks 8 and 9 reaches it.
    for tick in 0..40 {
        assert!(
            distance(joint_at(&engine, tick), spots[0]) > 0.045,
            "the pose at tick {tick} overlaps"
        );
    }
    run(&mut engine, START + 22);
    let hits = log(&engine);
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits[0].entity, index(&engine, "t0"));
    assert!(
        hits[0].fraction > 0.0 && hits[0].fraction < 1.0,
        "{:?}",
        hits[0]
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// Four targets along the spin's path, struck over several ticks.
fn socket_spread(root: &Path) -> (Vec<String>, SwingOrder) {
    let (targets, _) = socket_targets(root, &[5, 8, 11, 14]);
    (targets, order(socket_swing(SOCKET_JOINT, None, 20)))
}

#[test]
fn socket_hash_traces_are_identical_at_1_2_8_threads() {
    let root = socket_project("threads", None);
    let traces: Vec<(Vec<u64>, Vec<Logged>)> = [1, 2, 8]
        .into_iter()
        .map(|n| {
            ludion_core::par::with_threads(n, || {
                let (targets, swing_order) = socket_spread(&root);
                let mut engine = socket_engine(&root, &socket_scene("", &targets), swing_order);
                let hashes = trace(&mut engine, START + 22);
                (hashes, log(&engine))
            })
        })
        .collect();
    assert_eq!(
        traces[0].1.len(),
        4,
        "every target struck: {:?}",
        traces[0].1
    );
    assert_eq!(traces[0], traces[1], "1 vs 2 threads");
    assert_eq!(traces[0], traces[2], "1 vs 8 threads");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_restore_mid_socket_swing_continues_the_same_trace_without_re_reporting() {
    let root = socket_project("restore", None);
    let (targets, swing_order) = socket_spread(&root);
    let scene = socket_scene("", &targets);
    let mut straight = socket_engine(&root, &scene, swing_order.clone());
    let whole = trace(&mut straight, START + 22);

    let mut first = socket_engine(&root, &scene, swing_order);
    let split = START as usize + 7;
    let head = trace(&mut first, split as u64);
    assert_eq!(head, whole[..split]);
    let before = log(&first);
    assert!(
        !before.is_empty() && before.len() < 4,
        "mid-swing: {before:?}"
    );
    let snapshot = snapshot_of(&mut first);

    let mut restored = builder_reading(true)
        .project_root(&root)
        .build()
        .expect("boots");
    restored
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .expect("restores");
    let tail = trace(&mut restored, (whole.len() - split) as u64);
    assert_eq!(tail, whole[split..], "the restored run matches");
    assert_eq!(log(&restored), log(&straight));
    let mut entities = struck(&restored);
    entities.sort_unstable();
    entities.dedup();
    assert_eq!(entities.len(), 4, "no target re-reported");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn retiming_the_followed_clip_moves_the_hash() {
    let plain = socket_project("plain", None);
    let retimed = socket_project("retimed", Some(1.5));
    let (targets, swing_order) = socket_spread(&plain);
    let run_in = |root: &Path| {
        let mut engine = socket_engine(root, &socket_scene("", &targets), swing_order.clone());
        let hashes = trace(&mut engine, START + 22);
        (hashes, log(&engine))
    };
    let (plain_hashes, plain_log) = run_in(&plain);
    let (retimed_hashes, retimed_log) = run_in(&retimed);
    assert!(!plain_log.is_empty() && !retimed_log.is_empty());
    assert_ne!(plain_log, retimed_log, "the hits follow the clip's timing");
    assert_ne!(
        plain_hashes, retimed_hashes,
        "clip timing is sim input for a socket swing"
    );
    let _ = std::fs::remove_dir_all(&plain);
    let _ = std::fs::remove_dir_all(&retimed);
}

#[test]
fn hold_is_ignored_and_a_held_clock_freezes_a_socket_swing() {
    let root = socket_project("hold", None);
    let (targets, swing_order) = socket_spread(&root);
    let hits_with = |extra: &str, swing_order: SwingOrder| {
        let mut engine = socket_engine(&root, &socket_scene(extra, &targets), swing_order);
        let elapsed: Vec<f32> = (0..START + 25)
            .map(|_| {
                engine.advance_live();
                state(&engine).map_or(0.0, |s| s.elapsed)
            })
            .collect();
        (log(&engine), elapsed)
    };
    let (stepped, _) = hits_with("        hold: 5\n", swing_order.clone());
    let (smooth, free) = hits_with("        hold: 1\n", swing_order.clone());
    assert_eq!(smooth.len(), 4, "{smooth:?}");
    assert_eq!(
        stepped, smooth,
        "the sim samples the exact instant, never the hold grid"
    );

    let mut held_order = swing_order;
    held_order.hold_from = START + 2;
    held_order.hold_to = START + 5;
    let (held_hits, held) = hits_with("", held_order);
    let frozen = held
        .windows(2)
        .filter(|w| w[0] == w[1] && w[0] > 0.0 && w[0] < 20.0)
        .count();
    assert_eq!(frozen, 3, "three held ticks: {held:?}");
    let finished_at = |trace: &[f32]| trace.iter().position(|&e| e == 20.0).unwrap();
    assert_eq!(
        finished_at(&held),
        finished_at(&free) + 3,
        "{free:?} {held:?}"
    );
    let shape = |hits: &[Logged]| {
        hits.iter()
            .map(|h| (h.entity, h.fraction))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        shape(&held_hits),
        shape(&smooth),
        "the frozen clip resumes on the same path"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn socket_misses_report_l4394_once_and_strike_nothing() {
    let root = socket_project("misses", None);
    let (targets, _) = socket_targets(&root, &[5, 8, 11, 14]);
    let bare = "  - name: bare
    components:
      Transform: {}
"
    .to_string();
    let figure = "  - name: figure
    components:
      Transform: {}
      Mesh:
        shape:
          assembly: voxels/figure.assembly.yaml
"
    .to_string();
    let mut all = targets.clone();
    all.push(bare);
    all.push(figure);
    let scene = socket_scene("", &all);
    for case in ["unknown joint", "no mesh", "voxel assembly", "dead skin"] {
        let probe = socket_engine(&root, &scene, order(socket_swing(SOCKET_JOINT, None, 20)));
        let swing = match case {
            "unknown joint" => socket_swing("lower_arm_k", None, 20),
            "no mesh" => socket_swing(SOCKET_JOINT, Some(named(probe.world(), "bare")), 20),
            "voxel assembly" => socket_swing("arm_l", Some(named(probe.world(), "figure")), 20),
            _ => socket_swing(SOCKET_JOINT, Some(EntityId::new(999, 0)), 20),
        };
        let mut engine = socket_engine(&root, &scene, order(swing));
        run(&mut engine, START + 22);
        assert!(log(&engine).is_empty(), "{case}: {:?}", log(&engine));
        let failed = reported(&engine, code::MELEE_SWEEP_FAILED);
        assert_eq!(failed.len(), 1, "{case}: {failed:?}");
        assert!(failed[0].ends_with("/socket"), "{case}: {failed:?}");
        let state = state(&engine).unwrap();
        assert!(state.faulted, "{case}");
        assert!(
            state.finished(20),
            "{case}: a faulted swing still runs its course"
        );
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn the_socket_reads_pass_the_drift_gate_when_declared() {
    let root = socket_project("drift", None);
    let (targets, swing_order) = socket_spread(&root);
    let mut engine = socket_engine(&root, &socket_scene("", &targets), swing_order);
    let report = ludion_engine::check_query_drift_with(&mut engine, |e| {
        e.execute(Command::SimStep(SimStepParams {
            ticks: START + 8,
            hash: false,
        }))
        .map(|_| ())
    })
    .unwrap();
    assert!(report.is_clean(), "{report}");
    let _ = std::fs::remove_dir_all(&root);
}

// ---- Swing time anchored at the insertion tick ----

#[test]
fn a_target_inside_the_arcs_first_pose_is_struck_on_the_insertion_tick() {
    let targets = [sphere("start", on_arc(-90.0), 0.1, None)];
    let mut engine = engine_with(&targets, order(blade(-90.0, 90.0, 6)));
    run(&mut engine, START + 1);
    let hits = log(&engine);
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits[0].entity, index(&engine, "start"));
    assert_eq!(hits[0].frame, START, "the insertion tick");
    assert_eq!(hits[0].fraction, 0.0, "the overlap at pose(0)");
    assert_eq!(state(&engine).unwrap().elapsed, 0.0);
}

/// Inserts `spin` from this tick and the order's swing together, on the order's `start` frame.
fn start_clip_and_swing(world: &mut World, ctx: &SystemCtx) {
    let frame = ctx.frame.as_u64();
    for (id, order) in orders(world) {
        if frame == order.start {
            let clip = Animation {
                clip: "spin".to_string(),
                started: ctx.game_frame,
                ..Animation::default()
            };
            world.insert(id, clip).unwrap();
            world.insert(id, order.swing.clone()).unwrap();
        }
    }
}

/// A socket game: `blend_clocks` before `melee_step`, swings started by `start_swing`, or with
/// their clip by [`start_clip_and_swing`] when `with_clip`.
fn clocked_builder(root: &Path, with_clip: bool) -> EngineBuilder {
    let builder = Engine::builder().project_root(root).components(|reg| {
        reg.register::<SwingOrder>("SwingOrder")?;
        reg.register::<HitLog>("HitLog")?;
        Ok(())
    });
    let builder = if with_clip {
        builder
            .system("start_clip_and_swing", start_clip_and_swing)
            .query::<(&SwingOrder,)>()
            .query::<(&mut Animation,)>()
            .query::<(&mut MeleeSwing,)>()
    } else {
        builder
            .system("start_swing", start_swing)
            .query::<(&SwingOrder,)>()
            .query::<(&mut MeleeSwing,)>()
    };
    builder
        .system("blend_clocks", blend_clocks)
        .query::<(&Animation, &Mesh)>()
        .query::<(&Animation, &PrefabInstance)>()
        .query::<(&mut BlendClock,)>()
        .system("melee_step", melee_step)
        .query::<(&MeleeSwing,)>()
        .query::<(&mut MeleeSwing,)>()
        .query::<(&mut MeleeSwingState,)>()
        .query::<(&Transform,)>()
        .query::<(&Animation,)>()
        .query::<(&AnimationLayers,)>()
        .query::<(&BlendClock,)>()
        .system("read_hits", read_hits)
        .query::<(&MeleeSwingState,)>()
        .query::<(&HitLog,)>()
        .query::<(&mut HitLog,)>()
}

/// The mannequin with a `locomotion` blend and an `arm` mask from the left upper arm down.
const FIGHTER: &str = "\
format: 1
kind: assembly
name: fighter
mesh: \"../meshes/skin-mannequin.mesh.yaml\"
clips:
  idle:
    clip: \"../clips/idle.anim.yaml\"
    events:
      - t: 0.5
        name: foot_l
  walk:
    clip: \"../clips/run.anim.yaml\"
    speed: 0.6
    events:
      - t: 0.2
        name: foot_l
  run:
    clip: \"../clips/run.anim.yaml\"
    speed: 1.2
    events:
      - t: 0.2
        name: foot_l
  spin: \"../clips/spin.anim.yaml\"
blends:
  locomotion:
    sync: foot_l
    points:
      - clip: idle
        at: 0.0
      - clip: walk
        at: 2.0
      - clip: run
        at: 5.0
masks:
  arm:
    joints:
      - upper_arm_l
    descendants: true
";

const FIGHTER_SCENE: &str = "format: 1
seed: 3
physics:
  space: free
entities:
  - name: attacker
    components:
      Transform: {}
      Mesh:
        shape:
          assembly: characters/fighter.assembly.yaml
      Animation:
        clip: locomotion
        params:
          - 3.0
          - 0.0
      AnimationLayers:
        layers:
          - name: swing
            clip: spin
            mask: arm
            weight: 0.6
";

fn close_trs(a: &Trs, b: &Trs, tolerance: f32) -> bool {
    let dot: f32 = (0..4).map(|i| a.rotation[i] * b.rotation[i]).sum();
    (0..3).all(|i| (a.translation[i] - b.translation[i]).abs() < tolerance)
        && (dot.abs() - 1.0).abs() < tolerance
}

#[test]
fn a_socket_pose_is_continuous_across_ticks_on_a_blend_with_a_layer() {
    let root = socket_project("blend", None);
    std::fs::write(root.join("characters/fighter.assembly.yaml"), FIGHTER).unwrap();
    let mut engine = clocked_builder(&root, false).build().expect("boots");
    engine.load_inline_scene(FIGHTER_SCENE).unwrap();
    let skin = named(engine.world(), "attacker");
    engine
        .world_mut()
        .insert(skin, order(socket_swing(SOCKET_JOINT, None, 20)))
        .unwrap();
    run(&mut engine, START + 2);
    let mut moved = false;
    for tick in START + 1..START + 4 {
        // The phase stands at `tick`: tick's sweep ends here (u = 1)...
        let end = sim_posed_joint_probe(engine.world(), skin, SOCKET_JOINT, at(tick), at(tick))
            .expect("the joint resolves");
        let drawn = posed_joint_world(engine.world(), skin, SOCKET_JOINT, at(tick))
            .unwrap()
            .unwrap()
            .trs;
        assert!(
            close_trs(&end, &drawn, 1e-4),
            "tick {tick}: {end:?} vs drawn {drawn:?}"
        );
        run(&mut engine, 1);
        // ...and tick + 1's starts at the same instant (u = 0), its phase standing one tick on.
        let start =
            sim_posed_joint_probe(engine.world(), skin, SOCKET_JOINT, at(tick), at(tick + 1))
                .expect("the joint resolves");
        assert!(
            close_trs(&start, &end, 1e-5),
            "tick {tick}: {start:?} vs {end:?}"
        );
        let next = sim_posed_joint_probe(
            engine.world(),
            skin,
            SOCKET_JOINT,
            at(tick + 1),
            at(tick + 1),
        )
        .unwrap();
        moved |= !close_trs(&next, &end, 1e-3);
    }
    assert!(moved, "the blend and layer move the joint");
    assert!(
        engine.world().get::<BlendClock>(skin).unwrap().is_some(),
        "the blend runs on its clock"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// The scene of [`socket_scene`] with no `Animation`: the game starts the clip.
fn clipless_socket_scene(targets: &[String]) -> String {
    let mut text = String::from(
        "format: 1
seed: 3
physics:
  space: free
entities:
  - name: attacker
    components:
      Transform: {}
      Mesh:
        shape:
          assembly: characters/mannequin.assembly.yaml
",
    );
    for target in targets {
        text.push_str(target);
    }
    text
}

#[test]
fn a_swing_started_with_its_clip_sweeps_the_clips_first_and_last_ticks() {
    const TICKS: u64 = 12;
    let root = socket_project("together", None);
    // Clip times are ticks since the clip started. `last` sits on the chord of the clip's last
    // tick of motion; the first tick barely moves, so `first` sits just past its end pose, on the
    // line from its start pose: only a sweep that advances reaches it.
    let (mut targets, spots) = socket_targets(&root, &[TICKS - 1]);
    let probe = socket_engine(
        &root,
        &socket_scene("", &[]),
        order(socket_swing(SOCKET_JOINT, None, 20)),
    );
    for end in [TICKS - 1, TICKS] {
        let gap = distance(joint_at(&probe, end), spots[0]);
        assert!(gap > 0.045, "the pose at clip tick {end} overlaps ({gap})");
    }
    let (j0, j1) = (joint_at(&probe, 0), joint_at(&probe, 1));
    let step = distance(j0, j1);
    let first = [0, 1, 2].map(|i| j1[i] + (j1[i] - j0[i]) / step * 0.03);
    assert!(
        distance(j0, first) > 0.042,
        "pose(0) reaches `first`: {step}"
    );
    targets.push(sphere("first", first, 0.02, None));
    let mut engine = clocked_builder(&root, true).build().expect("boots");
    engine
        .load_inline_scene(&clipless_socket_scene(&targets))
        .unwrap();
    let attacker = named(engine.world(), "attacker");
    engine
        .world_mut()
        .insert(
            attacker,
            order(socket_swing(SOCKET_JOINT, None, TICKS as u32)),
        )
        .unwrap();
    run(&mut engine, START + 1);
    assert_eq!(state(&engine).unwrap().elapsed, 0.0, "the insertion tick");
    assert!(log(&engine).is_empty(), "{:?}", log(&engine));
    run(&mut engine, TICKS + 2);
    let hits = log(&engine);
    let frames: Vec<(u32, u64)> = hits.iter().map(|hit| (hit.entity, hit.frame)).collect();
    assert_eq!(
        frames,
        [
            (index(&engine, "first"), START + 1),
            (index(&engine, "t0"), START + TICKS)
        ],
        "{hits:?}"
    );
    assert!(state(&engine).unwrap().finished(TICKS as u32));
    let _ = std::fs::remove_dir_all(&root);
}

// ---- Crowd hash oracles ----

/// The crowd's sorted `L4394` and `L4395` keys.
fn crowd_keys(engine: &Engine) -> Vec<String> {
    let mut keys = reported(engine, code::MELEE_SWEEP_FAILED);
    keys.extend(reported(engine, code::MELEE_SUBSTEP_CAP));
    keys.sort_unstable();
    keys
}

/// Every attacker's logged hits, in entity order.
fn crowd_hits(engine: &Engine) -> usize {
    let world = engine.world();
    world
        .entities()
        .filter_map(|id| world.get::<HitLog>(id).ok().flatten())
        .map(|log| log.hits.len())
        .sum()
}

/// Walks every `walker*` 0.3 m along +X and turns it 20° about +Y per tick from `START`.
fn crowd_walk(world: &mut World, ctx: &SystemCtx) {
    if ctx.frame.as_u64() < START {
        return;
    }
    let walkers: Vec<EntityId> = world
        .entities()
        .filter(|&id| {
            world
                .get::<Name>(id)
                .ok()
                .flatten()
                .is_some_and(|n| n.0.starts_with("walker"))
        })
        .collect();
    for id in walkers {
        let transform = world.get_mut::<Transform>(id).unwrap().unwrap();
        transform.translation[0] += 0.3;
        transform.rotation[1] += 20.0;
    }
}

const CROWD_ARC: usize = 48;

fn crowd_arc_name(i: usize) -> String {
    if i % 6 == 1 {
        format!("walker{i}")
    } else {
        format!("a{i}")
    }
}

fn crowd_spot(i: usize) -> [f32; 3] {
    [(i % 8) as f32 * 12.0, 0.0, (i / 8) as f32 * 12.0]
}

fn crowd_offset(base: [f32; 3], at: [f32; 3]) -> [f32; 3] {
    [base[0] + at[0], base[1] + at[1], base[2] + at[2]]
}

/// 48 arc attackers (six `MELEE_PAR_CHUNK`s), each with its own sphere and three targets: one
/// inside pose(0), one on an `enemy` layer, one mid-arc. Every sixth walks and turns; `a7` ignores
/// an unknown layer (`L4394`); `a13` swings a full turn in one tick (`L4395`); every third restarts.
fn crowd_arc_engine() -> Engine {
    let mut text = String::from(
        "format: 1
seed: 3
physics:
  space: free
  layers:
    - name: enemy
    - name: debris
entities:
",
    );
    for i in 0..CROWD_ARC {
        text.push_str(&sphere(&crowd_arc_name(i), crowd_spot(i), 1.8, None));
    }
    for i in 0..CROWD_ARC {
        let base = crowd_spot(i);
        let mid = -60.0 + (i % 7) as f32 * 20.0;
        text.push_str(&sphere(
            &format!("c{i}_0"),
            crowd_offset(base, on_arc(-90.0)),
            0.1,
            None,
        ));
        text.push_str(&sphere(
            &format!("c{i}_1"),
            crowd_offset(base, on_arc(mid)),
            0.1,
            Some("enemy"),
        ));
        text.push_str(&sphere(
            &format!("c{i}_2"),
            crowd_offset(base, on_arc(75.0)),
            0.1,
            Some("debris"),
        ));
    }
    let mut engine = builder()
        .system("crowd_walk", crowd_walk)
        .build()
        .expect("boots");
    engine.load_inline_scene(&text).unwrap();
    for i in 0..CROWD_ARC {
        let mut swing = blade(-90.0, 90.0, 4 + (i % 5) as u32);
        if i % 4 == 3 {
            swing.include = LayerSet::from(vec!["enemy".to_string()]);
        }
        if i == 7 {
            swing.ignore = LayerSet::from(vec!["nope".to_string()]);
        }
        if i == 13 {
            swing = blade(-180.0, 180.0, 1);
        }
        let mut swing_order = order(swing);
        swing_order.start = START + (i % 4) as u64;
        if i % 3 == 0 {
            swing_order.restart = swing_order.start + 4;
        }
        let attacker = named(engine.world(), &crowd_arc_name(i));
        engine.world_mut().insert(attacker, swing_order).unwrap();
    }
    engine
}

/// The arc crowd's final `WorldHash`, recorded on the engine before `melee_step` fanned out: the
/// pre-fan-out oracle. A deliberately hash-moving change re-pins it.
const CROWD_ARC_HASH: u64 = 17680171455377856391;

#[test]
fn a_crowd_of_arc_swings_keeps_its_hash_trace() {
    let runs: Vec<(Vec<u64>, Vec<String>, usize)> = [1, 2, 8]
        .into_iter()
        .map(|n| {
            ludion_core::par::with_threads(n, || {
                let mut engine = crowd_arc_engine();
                let hashes = trace(&mut engine, START + 14);
                (hashes, crowd_keys(&engine), crowd_hits(&engine))
            })
        })
        .collect();
    assert_eq!(runs[0], runs[1], "1 vs 2 threads");
    assert_eq!(runs[0], runs[2], "1 vs 8 threads");
    let (hashes, keys, hits) = &runs[0];
    assert_eq!(*hits, 132, "the crowd's hits");
    assert_eq!(*hashes.last().unwrap(), CROWD_ARC_HASH, "{keys:?} {hits}");
    assert_eq!(
        keys,
        &["e13v0/1@4/cap", "e7v0/1@6"],
        "the crowd's L4394/L4395 keys"
    );
}

const CROWD_SOCKET: usize = 12;

/// 12 mannequins, each starting `spin` and a socket swing together on a staggered tick, with
/// targets on its joint's path; `m5` names an unknown joint (`L4394`).
fn crowd_socket_engine(root: &Path, spots: &[[f32; 3]]) -> Engine {
    let mut text = String::from("format: 1\nseed: 3\nphysics:\n  space: free\nentities:\n");
    for i in 0..CROWD_SOCKET {
        let [x, y, z] = crowd_spot(i);
        text.push_str(&format!(
            "  - name: m{i}
    components:
      Transform:
        translation:
          - {x:?}
          - {y:?}
          - {z:?}
      Mesh:
        shape:
          assembly: characters/mannequin.assembly.yaml
"
        ));
    }
    for i in 0..CROWD_SOCKET {
        for (k, &spot) in spots.iter().enumerate() {
            text.push_str(&sphere(
                &format!("s{i}_{k}"),
                crowd_offset(crowd_spot(i), spot),
                0.02,
                None,
            ));
        }
    }
    let mut engine = clocked_builder(root, true).build().expect("boots");
    engine.load_inline_scene(&text).unwrap();
    for i in 0..CROWD_SOCKET {
        let joint = if i == 5 { "nope" } else { SOCKET_JOINT };
        let mut swing_order = order(socket_swing(joint, None, 16 + (i % 3) as u32 * 2));
        swing_order.start = START + (i % 6) as u64;
        let attacker = named(engine.world(), &format!("m{i}"));
        engine.world_mut().insert(attacker, swing_order).unwrap();
    }
    engine
}

/// The socket crowd's final `WorldHash`, recorded on the engine before `melee_step` fanned out:
/// the pre-fan-out oracle. A deliberately hash-moving change re-pins it.
const CROWD_SOCKET_HASH: u64 = 13127815495370969679;

#[test]
fn a_crowd_of_socket_swings_keeps_its_hash_trace() {
    let root = socket_project("crowd", None);
    let (_, spots) = socket_targets(&root, &[5, 8, 11, 14]);
    let runs: Vec<(Vec<u64>, Vec<String>, usize)> = [1, 2, 8]
        .into_iter()
        .map(|n| {
            ludion_core::par::with_threads(n, || {
                let mut engine = crowd_socket_engine(&root, &spots);
                let hashes = trace(&mut engine, START + 24);
                (hashes, crowd_keys(&engine), crowd_hits(&engine))
            })
        })
        .collect();
    let _ = std::fs::remove_dir_all(&root);
    assert_eq!(runs[0], runs[1], "1 vs 2 threads");
    assert_eq!(runs[0], runs[2], "1 vs 8 threads");
    let (hashes, keys, hits) = &runs[0];
    assert_eq!(*hits, 44, "the crowd's hits");
    assert_eq!(
        *hashes.last().unwrap(),
        CROWD_SOCKET_HASH,
        "{keys:?} {hits}"
    );
    assert_eq!(keys, &["e5v0/1@8/socket"], "the crowd's L4394 keys");
}
