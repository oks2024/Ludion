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
use ludion_core::time::GameClock;
use ludion_ecs::{SystemCtx, World};
use ludion_engine::diagnostics::Diagnostics;
use ludion_engine::{
    Engine, EngineBuilder, MeleeArc, MeleePose, MeleeSwing, MeleeSwingState, Name, Transform,
    melee_step,
};
use ludion_physics::LayerSet;
use ludion_protocol::command::{EngineRestoreParams, SimStepParams};
use ludion_protocol::{Command, ResponseBody};
use ludion_spatial::Shape;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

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
    Engine::builder()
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
        .query::<(&Transform,)>()
        .system("remove_swing", remove_swing)
        .query::<(&SwingOrder,)>()
        .query::<(&mut MeleeSwing,)>()
        .system("read_hits", read_hits)
        .query::<(&MeleeSwingState,)>()
        .query::<(&HitLog,)>()
        .query::<(&mut HitLog,)>()
}

/// A static sphere collider entity.
fn sphere(name: &str, at: [f32; 3], radius: f32, layer: Option<&str>) -> String {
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
    // Tick 0 sweeps -90..-45 before physics has stepped: `early` is never seen, `late` is.
    let targets = [
        sphere("early", on_arc(-70.0), 0.1, None),
        sphere("late", on_arc(20.0), 0.1, None),
    ];
    let mut at_zero = order(blade(-90.0, 90.0, 4));
    at_zero.start = 0;
    let mut engine = engine_with(&targets, at_zero);
    run(&mut engine, 8);
    assert_eq!(struck(&engine), [index(&engine, "late")]);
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
