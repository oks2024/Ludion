//! `target_assist_step` picks per hero from the `spatial3d` index, keeps a pick under stick noise,
//! switches on request, hides targets behind blocker layers, caps view checks, drops a despawned
//! target the same tick, and stays identical across reruns, thread counts and a restore.
//!
//! Heroes and targets are spawned in code (`Transform` + `TargetAssist`; `Transform` +
//! `SpatialVolume`); walls come from scene text, since they need the scene's `physics.layers`.
//! Targets sit at `y = 1` unless a test stands them on a floor.

use ludion_core::codes::code;
use ludion_core::diagnostics::DiagnosticCode;
use ludion_core::ids::EntityId;
use ludion_core::math;
use ludion_ecs::{SystemCtx, World};
use ludion_engine::components::{TargetAssist, TargetAssistInput, TargetAssistState, TargetSwitch};
use ludion_engine::diagnostics::Diagnostics;
use ludion_engine::hierarchy::TransformHierarchy;
use ludion_engine::{Engine, EngineBuilder, Transform, target_assist, target_assist_step};
use ludion_physics::LayerSet;
use ludion_protocol::command::EngineRestoreParams;
use ludion_protocol::{Command, ResponseBody};
use ludion_spatial::{SpatialVolume, VolumeShape, spatial3d};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A hero whose input the test driver writes each tick from the frame number.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
struct Scripted {
    phase: u32,
}

/// Despawned by [`kill`] once the frame reaches `at`.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
struct Doomed {
    at: u64,
}

/// Despawns every [`Doomed`] entity whose frame has come.
fn kill(world: &mut World, ctx: &SystemCtx) {
    let doomed: Vec<EntityId> = world
        .query_ids::<(&Doomed,)>()
        .filter(|(_, (doomed,))| ctx.frame.0 >= doomed.at)
        .map(|(id, _)| id)
        .collect();
    for id in doomed {
        world.despawn(id).unwrap();
    }
}

/// Writes a sweeping stick and periodic switches to every [`Scripted`] hero.
fn stick_driver(world: &mut World, ctx: &SystemCtx) {
    let heroes: Vec<(EntityId, u32)> = world
        .query_ids::<(&Scripted,)>()
        .map(|(id, (script,))| (id, script.phase))
        .collect();
    let frame = ctx.frame.0;
    for (hero, phase) in heroes {
        let deg = ((frame * 7 + u64::from(phase) * 90) % 360) as f32;
        let rad = deg * std::f32::consts::PI / 180.0;
        let switch = if frame.is_multiple_of(17) {
            Some(TargetSwitch::Left)
        } else if frame.is_multiple_of(23) {
            Some(TargetSwitch::Right)
        } else {
            None
        };
        let input = TargetAssistInput {
            stick: Some([-math::sin(rad), -math::cos(rad)]),
            switch,
        };
        world.insert(hero, input).unwrap();
    }
}

fn builder() -> EngineBuilder {
    Engine::builder()
        .components(|reg| {
            target_assist::register(reg)?;
            reg.register::<Scripted>("Scripted")?;
            reg.register::<Doomed>("Doomed")?;
            Ok(())
        })
        .system("stick_driver", stick_driver)
}

fn with_index(builder: EngineBuilder) -> EngineBuilder {
    builder.system(
        "spatial3d_rebuild",
        spatial3d::rebuild::<Transform, TransformHierarchy>,
    )
}

/// `v` as a block sequence, its dashes at `indent` spaces (scene files take block style only).
fn block(indent: usize, v: [f32; 3]) -> String {
    v.iter()
        .map(|x| format!("{}- {x:?}\n", " ".repeat(indent)))
        .collect()
}

/// A scene with the `wall` physics layer and one static box on it: centre, half extents. A wall
/// far away stands in for "no wall" (a scene needs at least one entity).
fn scene(wall_at: [f32; 3], half: [f32; 3]) -> String {
    scene_boxes(&[(wall_at, half)])
}

/// A scene with the `wall` physics layer and static boxes on it: centre, half extents.
fn scene_boxes(boxes: &[([f32; 3], [f32; 3])]) -> String {
    let mut text = String::from(
        "format: 1\nseed: 1\nphysics:\n  space: free\n  layers:\n    - name: wall\nentities:\n",
    );
    for (i, (at, half)) in boxes.iter().enumerate() {
        text += &format!(
            "  - name: wall{i}\n    components:\n      Transform:\n        translation:\n{}      \
             Collider:\n        shape:\n          box:\n            half_extents:\n{}        \
             body: static\n        layer: wall\n",
            block(10, *at),
            block(14, *half),
        );
    }
    text
}

const NO_WALL: ([f32; 3], [f32; 3]) = ([100.0, 0.0, 100.0], [0.5, 0.5, 0.5]);

fn engine_in(wall: ([f32; 3], [f32; 3])) -> Engine {
    let mut engine = with_index(builder())
        .system("target_assist_step", target_assist_step)
        .build()
        .expect("boots");
    engine
        .load_inline_scene(&scene(wall.0, wall.1))
        .expect("the scene loads");
    engine
}

fn walls() -> LayerSet {
    LayerSet::from(vec!["wall".to_string()])
}

fn hero(world: &mut World, at: [f32; 3], assist: TargetAssist) -> EntityId {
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
    world.insert(id, assist).unwrap();
    id
}

fn target(world: &mut World, at: [f32; 3]) -> EntityId {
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
            SpatialVolume {
                shape: VolumeShape::Sphere { radius: 0.4 },
                layers: 1,
            },
        )
        .unwrap();
    id
}

/// The point at `yaw_deg` (0 looks along −Z, positive turns left) and horizontal range `r` from
/// the origin, at `y = 1`.
fn at_yaw(yaw_deg: f32, r: f32) -> [f32; 3] {
    let rad = yaw_deg * std::f32::consts::PI / 180.0;
    [-math::sin(rad) * r, 1.0, -math::cos(rad) * r]
}

/// The stick pointing at `yaw_deg`.
fn stick(yaw_deg: f32) -> [f32; 2] {
    let p = at_yaw(yaw_deg, 1.0);
    [p[0], p[2]]
}

fn set_input(engine: &mut Engine, hero: EntityId, input: TargetAssistInput) {
    engine.world_mut().insert(hero, input).unwrap();
}

fn state(engine: &Engine, hero: EntityId) -> TargetAssistState {
    *engine
        .world()
        .get::<TargetAssistState>(hero)
        .unwrap()
        .expect("the step wrote a state")
}

fn run(engine: &mut Engine, ticks: u64) {
    for _ in 0..ticks {
        engine.advance_live();
    }
}

fn reported(engine: &Engine, code: DiagnosticCode) -> usize {
    engine
        .world()
        .resource::<Diagnostics>()
        .unwrap()
        .reported(code)
        .count()
}

#[test]
fn two_heroes_choose_apart() {
    let mut engine = engine_in(NO_WALL);
    let world = engine.world_mut();
    let ring: Vec<EntityId> = (0..8)
        .map(|i| target(world, at_yaw(i as f32 * 45.0, 3.0)))
        .collect();
    let east = hero(world, [0.0; 3], TargetAssist::default());
    let west = hero(world, [0.0, 0.0, 0.01], TargetAssist::default());
    set_input(
        &mut engine,
        east,
        TargetAssistInput {
            stick: Some([1.0, 0.0]),
            switch: None,
        },
    );
    set_input(
        &mut engine,
        west,
        TargetAssistInput {
            stick: Some([-1.0, 0.0]),
            switch: None,
        },
    );
    run(&mut engine, 2);
    // Yaw −90 is +X, yaw 90 is −X.
    assert_eq!(state(&engine, east).target, Some(ring[6]));
    assert_eq!(state(&engine, west).target, Some(ring[2]));
}

#[test]
fn stick_switch_and_keep() {
    let mut engine = engine_in(NO_WALL);
    let world = engine.world_mut();
    let ahead = target(world, at_yaw(0.0, 3.0));
    let left = target(world, at_yaw(30.0, 3.0));
    let right = target(world, at_yaw(-30.0, 3.0));
    let me = hero(world, [0.0; 3], TargetAssist::default());
    set_input(
        &mut engine,
        me,
        TargetAssistInput {
            stick: Some(stick(0.0)),
            switch: None,
        },
    );
    run(&mut engine, 2);
    assert_eq!(state(&engine, me).target, Some(ahead));

    // At −16° the right target is 2° closer to the aim: without the keep bonus it would win.
    set_input(
        &mut engine,
        me,
        TargetAssistInput {
            stick: Some(stick(-16.0)),
            switch: None,
        },
    );
    run(&mut engine, 3);
    assert_eq!(state(&engine, me).target, Some(ahead), "kept under noise");
    assert_ne!(state(&engine, me).target, Some(right));

    set_input(
        &mut engine,
        me,
        TargetAssistInput {
            stick: Some(stick(-16.0)),
            switch: Some(TargetSwitch::Left),
        },
    );
    run(&mut engine, 1);
    assert_eq!(state(&engine, me).target, Some(left), "switched left");
    let input = *engine
        .world()
        .get::<TargetAssistInput>(me)
        .unwrap()
        .unwrap();
    assert_eq!(input.switch, None, "the switch is one-shot");
}

/// The best target straight ahead at 2 m behind a thin wall; the runner-up at −30° and 3 m clears
/// the wall's edge.
fn wall_case(blocked_by: &[&str]) -> (Engine, EntityId, EntityId, EntityId) {
    let mut engine = engine_in(([0.0, 1.0, -1.0], [0.2, 1.0, 0.1]));
    let world = engine.world_mut();
    let best = target(world, at_yaw(0.0, 2.0));
    let runner_up = target(world, at_yaw(-30.0, 3.0));
    let me = hero(
        world,
        [0.0; 3],
        TargetAssist {
            blocked_by: LayerSet::from(
                blocked_by.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
            ),
            ..TargetAssist::default()
        },
    );
    run(&mut engine, 3);
    (engine, me, best, runner_up)
}

#[test]
fn wall_hides_target() {
    let (engine, me, _, runner_up) = wall_case(&["wall"]);
    assert_eq!(state(&engine, me).target, Some(runner_up));
    assert_eq!(state(&engine, me).view_checks, 2);

    let (engine, me, best, _) = wall_case(&[]);
    assert_eq!(state(&engine, me).target, Some(best));
    assert_eq!(state(&engine, me).view_checks, 1);
}

#[test]
fn despawn_mid_keep_drops_same_tick() {
    let mut engine = engine_in(NO_WALL);
    let world = engine.world_mut();
    let kept = target(world, at_yaw(0.0, 3.0));
    let other = target(world, at_yaw(20.0, 3.0));
    let me = hero(world, [0.0; 3], TargetAssist::default());
    run(&mut engine, 2);
    assert_eq!(state(&engine, me).target, Some(kept));
    engine.world_mut().despawn(kept).unwrap();
    run(&mut engine, 1);
    assert_eq!(state(&engine, me).target, Some(other));
}

#[test]
fn kept_target_beyond_k_survives() {
    let mut engine = engine_in(NO_WALL);
    let world = engine.world_mut();
    let kept = target(world, at_yaw(0.0, 3.5));
    let me = hero(
        world,
        [0.0; 3],
        TargetAssist {
            max_candidates: 2,
            ..TargetAssist::default()
        },
    );
    run(&mut engine, 2);
    assert_eq!(state(&engine, me).target, Some(kept));
    // Three nearer targets behind the hero, outside the cone, fill the k = 2 nearest.
    let world = engine.world_mut();
    for yaw in [170.0, 180.0, -170.0] {
        target(world, at_yaw(yaw, 1.0));
    }
    run(&mut engine, 3);
    assert_eq!(state(&engine, me).target, Some(kept));
}

#[test]
fn kept_target_inside_distance_slack_stays() {
    let mut engine = engine_in(NO_WALL);
    let world = engine.world_mut();
    let kept = target(world, at_yaw(0.0, 3.0));
    let me = hero(world, [0.0; 3], TargetAssist::default());
    run(&mut engine, 2);
    assert_eq!(state(&engine, me).target, Some(kept));
    // 3D distance √17 ≈ 4.12: past `max_distance` 4.0, inside 4.0 + `keep_distance_slack` 0.5.
    engine
        .world_mut()
        .get_mut::<Transform>(kept)
        .unwrap()
        .unwrap()
        .translation = at_yaw(0.0, 4.0);
    run(&mut engine, 3);
    assert_eq!(
        state(&engine, me).target,
        Some(kept),
        "kept inside the slack"
    );
    // Past the slack it drops.
    engine
        .world_mut()
        .get_mut::<Transform>(kept)
        .unwrap()
        .unwrap()
        .translation = at_yaw(0.0, 4.6);
    run(&mut engine, 1);
    assert_eq!(state(&engine, me).target, None, "dropped past the slack");
}

#[test]
fn crowd_view_checks_capped() {
    let mut engine = engine_in(([0.0, 1.0, -0.5], [10.0, 5.0, 0.05]));
    let world = engine.world_mut();
    for i in 0..50 {
        for j in 0..40 {
            let x = -1.2 + 2.4 * i as f32 / 49.0;
            let z = -1.0 - 2.0 * j as f32 / 39.0;
            target(world, [x, 1.0, z]);
        }
    }
    let me = hero(
        world,
        [0.0; 3],
        TargetAssist {
            max_view_checks: 3,
            max_candidates: 1024,
            blocked_by: LayerSet::from(vec!["wall".to_string()]),
            ..TargetAssist::default()
        },
    );
    run(&mut engine, 2);
    for _ in 0..5 {
        run(&mut engine, 1);
        let s = state(&engine, me);
        assert_eq!(s.view_checks, 3);
        assert_eq!(s.target, None);
    }
}

/// Two scripted heroes over a ring of targets, part of it behind a wall.
fn scripted() -> Engine {
    let mut engine = engine_in(([0.0, 1.0, -1.5], [0.6, 1.0, 0.1]));
    let world = engine.world_mut();
    for i in 0..12 {
        target(world, at_yaw(i as f32 * 30.0, 2.0 + (i % 3) as f32 * 0.6));
    }
    for (phase, at) in [(0u32, [0.0, 0.0, 0.0]), (1, [0.5, 0.0, 0.5])] {
        let id = hero(
            world,
            at,
            TargetAssist {
                blocked_by: LayerSet::from(vec!["wall".to_string()]),
                ..TargetAssist::default()
            },
        );
        world.insert(id, Scripted { phase }).unwrap();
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
fn rerun_same_hash_trace() {
    let a = trace(&mut scripted(), 120);
    let b = trace(&mut scripted(), 120);
    assert_eq!(a, b);
}

#[test]
fn thread_count_invariant() {
    let one = ludion_core::par::with_threads(1, || trace(&mut scripted(), 120));
    let eight = ludion_core::par::with_threads(8, || trace(&mut scripted(), 120));
    assert_eq!(one, eight);
}

fn snapshot_of(engine: &mut Engine) -> Value {
    match engine.execute(Command::EngineSnapshot).unwrap().body {
        ResponseBody::Snapshot { snapshot } => snapshot,
        other => panic!("expected a snapshot, got {other:?}"),
    }
}

#[test]
fn restore_mid_keep_continues() {
    let whole = trace(&mut scripted(), 120);
    let mut first = scripted();
    let split = 60;
    assert_eq!(trace(&mut first, split as u64), whole[..split]);
    let snapshot = snapshot_of(&mut first);
    let mut restored = engine_in(NO_WALL);
    restored
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .expect("restores");
    assert_eq!(
        trace(&mut restored, (whole.len() - split) as u64),
        whole[split..],
        "the restored run matches"
    );
}

#[test]
fn no_index_warns_l1346() {
    let mut engine = builder()
        .system("target_assist_step", target_assist_step)
        .build()
        .expect("boots");
    engine
        .load_inline_scene(&scene(NO_WALL.0, NO_WALL.1))
        .unwrap();
    let world = engine.world_mut();
    target(world, at_yaw(0.0, 2.0));
    let me = hero(world, [0.0; 3], TargetAssist::default());
    run(&mut engine, 3);
    assert_eq!(reported(&engine, code::TARGET_ASSIST_NO_INDEX), 1);
    assert!(
        engine
            .world()
            .get::<TargetAssistState>(me)
            .unwrap()
            .is_none()
    );
}

#[test]
fn unknown_blocked_layer_reports_l1345() {
    let mut engine = engine_in(NO_WALL);
    let world = engine.world_mut();
    target(world, at_yaw(0.0, 2.0));
    let me = hero(
        world,
        [0.0; 3],
        TargetAssist {
            blocked_by: LayerSet::from(vec!["smoke".to_string()]),
            ..TargetAssist::default()
        },
    );
    run(&mut engine, 3);
    assert_eq!(reported(&engine, code::TARGET_ASSIST_INVALID), 1);
    assert_eq!(state(&engine, me), TargetAssistState::default());
}

#[test]
fn killed_between_rebuild_and_step_is_never_picked() {
    let mut engine = with_index(builder())
        .system("kill", kill)
        .system("target_assist_step", target_assist_step)
        .build()
        .expect("boots");
    engine
        .load_inline_scene(&scene(NO_WALL.0, NO_WALL.1))
        .expect("the scene loads");
    let world = engine.world_mut();
    let best = target(world, at_yaw(0.0, 2.0));
    let other = target(world, at_yaw(20.0, 3.0));
    let me = hero(world, [0.0; 3], TargetAssist::default());
    run(&mut engine, 2);
    assert_eq!(state(&engine, me).target, Some(best));

    // The index still holds `best` when the step runs, since `kill` runs after the rebuild.
    engine.world_mut().insert(best, Doomed { at: 0 }).unwrap();
    run(&mut engine, 1);
    assert!(!engine.world().is_alive(best));
    let picked = state(&engine, me).target;
    assert_ne!(picked, Some(best));
    assert_eq!(picked, Some(other));
    assert!(picked.is_none_or(|id| engine.world().is_alive(id)));
}

#[test]
fn cone_target_found_behind_a_crowd() {
    let crowd_case = |max_candidates: u32| {
        let mut engine = engine_in(NO_WALL);
        let world = engine.world_mut();
        let aimed = target(world, at_yaw(0.0, 3.5));
        // 40 enemies nearer than `aimed`, all behind the hero and outside the cone.
        for i in 0..40 {
            let yaw = 140.0 + 2.0 * i as f32;
            target(world, at_yaw(yaw, 1.0 + 0.02 * i as f32));
        }
        let me = hero(
            world,
            [0.0; 3],
            TargetAssist {
                max_candidates,
                ..TargetAssist::default()
            },
        );
        set_input(
            &mut engine,
            me,
            TargetAssistInput {
                stick: Some(stick(0.0)),
                switch: None,
            },
        );
        run(&mut engine, 2);
        (state(&engine, me).target, aimed)
    };
    let defaults = TargetAssist::default().max_candidates;
    let (picked, aimed) = crowd_case(defaults);
    assert_eq!(picked, Some(aimed), "every in-range candidate is scored");
    // Over the cap only the nearest 8 are kept, all in the crowd behind: nothing qualifies.
    let (picked, aimed) = crowd_case(8);
    assert_ne!(picked, Some(aimed));
    assert_eq!(picked, None);
}

#[test]
fn blocked_floor_does_not_hide_targets() {
    let floor = ([0.0, -0.5, 0.0], [20.0, 0.5, 20.0]);
    let wall = ([0.0, 1.0, -1.0], [0.2, 1.0, 0.1]);
    let mut engine = with_index(builder())
        .system("target_assist_step", target_assist_step)
        .build()
        .expect("boots");
    engine
        .load_inline_scene(&scene_boxes(&[floor, wall]))
        .expect("the scene loads");
    let world = engine.world_mut();
    // Both stand on the floor's top face; `hidden` is straight ahead behind the wall.
    let hidden = target(world, [0.0, 0.0, -2.0]);
    let side = at_yaw(-40.0, 2.0);
    let side = target(world, [side[0], 0.0, side[2]]);
    let me = hero(
        world,
        [0.0; 3],
        TargetAssist {
            blocked_by: walls(),
            ..TargetAssist::default()
        },
    );
    // Aiming at the feet ends the ray on the floor itself: contact, not cover.
    let at_feet = hero(
        world,
        [0.0, 0.0, 0.01],
        TargetAssist {
            blocked_by: walls(),
            target_height: 0.0,
            ..TargetAssist::default()
        },
    );
    run(&mut engine, 3);
    assert_eq!(state(&engine, me).target, Some(side));
    assert_eq!(state(&engine, at_feet).target, Some(side));
    assert_ne!(state(&engine, me).target, Some(hidden));
}

#[test]
fn non_finite_candidate_is_skipped() {
    let mut engine = engine_in(NO_WALL);
    let world = engine.world_mut();
    let broken = target(world, at_yaw(0.0, 3.0));
    let other = target(world, at_yaw(20.0, 3.0));
    let me = hero(world, [0.0; 3], TargetAssist::default());
    world
        .get_mut::<Transform>(broken)
        .unwrap()
        .unwrap()
        .translation = [f32::NAN, 1.0, -3.0];
    run(&mut engine, 2);
    assert_eq!(state(&engine, me).target, Some(other));
}
