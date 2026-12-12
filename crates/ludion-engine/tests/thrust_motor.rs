//! The thrust motor through the engine: its state rides the snapshot and the world hash, a run is
//! reproducible, and a slow turn through world +X survives the `Transform` Euler round trip.

use std::cell::Cell;

use ludion_core::ids::EntityId;
use ludion_ecs::{SystemCtx, World};
use ludion_engine::components::Transform;
use ludion_engine::{Engine, NavConfig, NavSteering, move_thrust, nav_steer, nav_update};
use ludion_physics::{ThrustIntent, ThrustLinear, ThrustMotor, ThrustMotorState, ThrustTurn};
use ludion_protocol::command::EngineRestoreParams;
use ludion_protocol::{Command, ResponseBody};

fn scene(yaw_deg: f32, turn_rate_deg: f32) -> String {
    format!(
        "format: 1
seed: 5
physics:
  space: free
entities:
  - name: body
    components:
      Transform:
        rotation:
          - 0.0
          - {yaw_deg:?}
          - 0.0
      Collider:
        shape:
          sphere:
            radius: 0.5
        body: kinematic
      ThrustMotor:
        turn_rate_deg: {turn_rate_deg:?}
"
    )
}

fn body(world: &mut World) -> EntityId {
    world
        .query_ids::<(&ThrustMotor,)>()
        .next()
        .map(|(entity, _)| entity)
        .expect("a thrust motor")
}

fn steer(world: &mut World, _ctx: &SystemCtx) {
    let body = body(world);
    let _ = move_thrust(
        world,
        body,
        ThrustIntent {
            linear: ThrustLinear::Axes {
                forward: 0.5,
                right: 0.0,
                up: 0.0,
            },
            turn: ThrustTurn::Rates {
                pitch: 0.0,
                yaw: 0.3,
                roll: 0.0,
            },
        },
    );
}

thread_local! {
    /// Seconds of successful `turn_right` calls.
    static TURNED: Cell<f32> = const { Cell::new(0.0) };
}

fn turn_right(world: &mut World, ctx: &SystemCtx) {
    let body = body(world);
    let intent = ThrustIntent {
        turn: ThrustTurn::Rates {
            pitch: 0.0,
            yaw: -1.0,
            roll: 0.0,
        },
        ..ThrustIntent::default()
    };
    if move_thrust(world, body, intent).is_ok() {
        TURNED.with(|turned| turned.set(turned.get() + ctx.dt));
    }
}

fn booted(name: &str, text: &str, system: fn(&mut World, &SystemCtx)) -> Engine {
    let dir = std::env::temp_dir().join(format!("ludion-thrust-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut engine = Engine::builder()
        .project_root(dir)
        .system("thrust", system)
        .build()
        .expect("boots");
    engine.load_inline_scene(text).unwrap();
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
fn two_runs_give_the_same_hash_trace() {
    let text = scene(10.0, 90.0);
    let a = trace(&mut booted("repeat-a", &text, steer), 60);
    let b = trace(&mut booted("repeat-b", &text, steer), 60);
    assert_eq!(a, b);
    assert_ne!(a[0], a[59], "the body moved");
}

#[test]
fn a_snapshot_mid_turn_continues_hash_for_hash() {
    let text = scene(10.0, 90.0);
    let reference = trace(&mut booted("ref", &text, steer), 40);

    let mut original = booted("snap", &text, steer);
    assert_eq!(trace(&mut original, 20), reference[..20]);
    let document = match original.execute(Command::EngineSnapshot).unwrap().body {
        ResponseBody::Snapshot { snapshot } => snapshot,
        other => panic!("expected a snapshot, got {other:?}"),
    };

    let mut resumed = booted("snap-resumed", &text, steer);
    match resumed
        .execute(Command::EngineRestore(EngineRestoreParams {
            snapshot: document,
        }))
        .unwrap()
        .body
    {
        ResponseBody::Restored { .. } => {}
        other => panic!("expected a restore, got {other:?}"),
    }
    assert_eq!(resumed.world_hash().unwrap().as_u64(), reference[19]);
    assert_eq!(trace(&mut resumed, 20), reference[20..]);
}

/// The heading of local `-Z`, degrees about `+Y` (positive turns the nose left).
fn heading_deg(transform: &Transform) -> f32 {
    use ludion_physics::PhysicsPose;
    let [x, y, z, w] = transform.rotation_quat();
    // Rotate (0, 0, -1) by the quaternion.
    let forward_x = -2.0 * (x * z + w * y);
    let forward_z = -(1.0 - 2.0 * (x * x + y * y));
    ludion_core::math::atan2(-forward_x, -forward_z).to_degrees()
}

#[test]
fn a_slow_turn_through_world_plus_x_keeps_turning() {
    let mut engine = booted("slow", &scene(-80.0, 2.0), turn_right);
    TURNED.with(|turned| turned.set(0.0));
    for _ in 0..600 {
        engine.advance_live();
    }
    let turned = TURNED.with(Cell::get);
    assert!(turned > 9.0, "the motor ran for {turned} s");
    let entity = body(engine.world_mut());
    let transform = engine
        .world_mut()
        .get::<Transform>(entity)
        .unwrap()
        .cloned()
        .unwrap();
    let expected = -80.0 - 2.0 * turned;
    let heading = heading_deg(&transform);
    assert!(
        (heading - expected).abs() < 0.1,
        "heading {heading}, expected {expected} after {turned} s (rotation {:?})",
        transform.rotation
    );
}

/// Sends each thrust motor's `NavSteering.velocity` to `move_thrust` as it is, turning toward it.
fn follow_steering(world: &mut World, _ctx: &SystemCtx) {
    let body = body(world);
    let velocity = world
        .get::<NavSteering>(body)
        .ok()
        .flatten()
        .map_or([0.0; 3], |steering| steering.velocity);
    let moving = velocity.iter().any(|c| *c != 0.0);
    let intent = ThrustIntent {
        linear: ThrustLinear::Velocity(velocity),
        turn: if moving {
            ThrustTurn::Face {
                direction: velocity,
                up: None,
            }
        } else {
            ThrustTurn::default()
        },
    };
    let _ = move_thrust(world, body, intent);
}

/// A 3-vector as a block-style YAML sequence at `indent` spaces.
fn seq(v: [f32; 3], indent: usize) -> String {
    v.iter()
        .map(|c| format!("{:indent$}- {c:?}\n", ""))
        .collect()
}

const GOAL: [f32; 3] = [20.0, 0.5, 12.0];

fn nav_scene() -> String {
    let mut out = String::from("format: 1\nseed: 3\nphysics:\n  space: free\nentities:\n");
    out += &solid("ground", [12.0, -0.5, 12.0], [12.0, 0.5, 12.0]);
    out += &solid("wall", [12.0, 1.0, 11.0], [0.5, 1.0, 6.0]);
    out += "  - name: body\n    components:\n      Transform:\n        translation:\n";
    out += &seq([4.0, 0.5, 11.0], 10);
    out += "      Collider:\n        shape:\n          sphere:\n            radius: 0.4\n        body: kinematic\n";
    out += "      ThrustMotor:\n        max_speed: 6.0\n        acceleration: 30.0\n        strafe_acceleration: 30.0\n        turn_rate_deg: 360.0\n        plane:\n          axes: xz\n          at: 0.5\n";
    out += "      SpatialVolume:\n        layers: 2\n      NavAgent:\n        speed: 4.0\n        target:\n";
    out + &seq(GOAL, 10)
}

/// A static box entity named `name`.
fn solid(name: &str, at: [f32; 3], half: [f32; 3]) -> String {
    format!(
        "  - name: {name}\n    components:\n      Transform:\n        translation:\n{}      Collider:\n        shape:\n          box:\n            half_extents:\n{}        body: static\n",
        seq(at, 10),
        seq(half, 14)
    )
}

#[test]
fn a_thrust_motor_follows_nav_steering_around_a_box_to_its_goal() {
    let dir = std::env::temp_dir().join(format!("ludion-thrust-{}-nav", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut engine = Engine::builder()
        .project_root(dir)
        .nav(NavConfig {
            nx: 24,
            nz: 24,
            y_min: -2.0,
            y_max: 8.0,
            ..NavConfig::default()
        })
        .system("nav_update", nav_update)
        .system("nav_steer", nav_steer)
        .system("thrust", follow_steering)
        .build()
        .expect("boots");
    engine.load_inline_scene(&nav_scene()).unwrap();
    let mut went_around = false;
    for _ in 0..900 {
        engine.advance_live();
        let entity = body(engine.world_mut());
        let at = engine
            .world_mut()
            .get::<Transform>(entity)
            .unwrap()
            .unwrap()
            .translation;
        if at[0] > 11.0 && at[0] < 13.0 {
            went_around |= at[2] > 17.0 || at[2] < 5.0;
        }
        if (at[0] - GOAL[0]).abs() < 1.0 && (at[2] - GOAL[2]).abs() < 1.0 {
            assert!(went_around, "the body reached the goal through the wall");
            return;
        }
    }
    let entity = body(engine.world_mut());
    let at = engine
        .world_mut()
        .get::<Transform>(entity)
        .unwrap()
        .unwrap()
        .translation;
    panic!("the body did not reach {GOAL:?}: it is at {at:?}");
}

fn wall_scene() -> String {
    let mut out = String::from("format: 1\nseed: 5\nphysics:\n  space: free\nentities:\n");
    out += &solid("wall", [50000.0, 0.0, 49994.0], [400.0, 50.0, 1.0]);
    out += "  - name: body\n    components:\n      Transform:\n        translation:\n";
    out += &seq([50000.0, 0.0, 50000.0], 10);
    out += "      Collider:\n        shape:\n          sphere:\n            radius: 0.5\n        body: kinematic\n";
    out += "      ThrustMotor:\n        strafe_acceleration: 20.0\n        plane:\n          axes: xz\n          at: 0.0\n";
    out
}

fn slide_wall(world: &mut World, _ctx: &SystemCtx) {
    let body = body(world);
    let intent = ThrustIntent {
        linear: ThrustLinear::Velocity([0.37, 0.0, -1.0]),
        ..ThrustIntent::default()
    };
    let _ = move_thrust(world, body, intent);
}

#[test]
fn a_snapshot_while_sliding_along_a_wall_at_50_km_continues_hash_for_hash() {
    let text = wall_scene();
    let reference = trace(&mut booted("far-ref", &text, slide_wall), 500);

    let mut original = booted("far-snap", &text, slide_wall);
    assert_eq!(trace(&mut original, 400), reference[..400]);
    let owed = {
        let entity = body(original.world_mut());
        original
            .world_mut()
            .get::<ThrustMotorState>(entity)
            .unwrap()
            .cloned()
            .expect("the motor keeps a state")
    };
    assert_ne!(owed.remainder, [0.0; 3], "a remainder rides the snapshot");
    let document = match original.execute(Command::EngineSnapshot).unwrap().body {
        ResponseBody::Snapshot { snapshot } => snapshot,
        other => panic!("expected a snapshot, got {other:?}"),
    };

    let mut resumed = booted("far-resumed", &text, slide_wall);
    match resumed
        .execute(Command::EngineRestore(EngineRestoreParams {
            snapshot: document,
        }))
        .unwrap()
        .body
    {
        ResponseBody::Restored { .. } => {}
        other => panic!("expected a restore, got {other:?}"),
    }
    assert_eq!(resumed.world_hash().unwrap().as_u64(), reference[399]);
    assert_eq!(trace(&mut resumed, 100), reference[400..]);
}

fn child_scene(with_collider: bool) -> String {
    let mut out = scene(0.0, 90.0);
    out += "  - name: hull\n    components:\n      Parent:\n        index: 0\n        generation: 0\n      Transform: {}\n";
    if with_collider {
        out += "      Collider:\n        shape:\n          box:\n            half_extents:\n";
        out += &seq([0.3; 3], 14);
        out += "        body: kinematic\n";
    }
    out
}

fn root_poses(engine: &mut Engine, ticks: usize) -> Vec<[u32; 6]> {
    (0..ticks)
        .map(|_| {
            engine.advance_live();
            let world = engine.world_mut();
            let body = body(world);
            let t = world.get::<Transform>(body).unwrap().expect("a pose");
            let [x, y, z] = t.translation;
            let [rx, ry, rz] = t.rotation;
            [x, y, z, rx, ry, rz].map(f32::to_bits)
        })
        .collect()
}

#[test]
fn a_kinematic_child_under_the_motor_never_changes_its_trace() {
    let bare = root_poses(&mut booted("child-bare", &child_scene(false), steer), 60);
    let with = root_poses(&mut booted("child-solid", &child_scene(true), steer), 60);
    assert_eq!(bare, with);
    assert_ne!(bare[0], bare[59], "the body moved");
}

/// A body at rest and a kinematic wall centred at `wall_x` that a system carries toward it at
/// 3 m/s of gameplay time from the first tick. Drag slows the body between contacts, so the wall
/// keeps reaching it, and each contact reads a speed that depends on how long the solver's steps
/// and the clock's ticks were.
fn pushed_scene(wall_x: f32) -> String {
    format!(
        "format: 1
seed: 5
physics:
  space: free
entities:
  - name: wall
    components:
      Transform:
        translation:
          - {wall_x:?}
          - 0.0
          - 0.0
      Collider:
        shape:
          box:
            half_extents:
              - 0.5
              - 5.0
              - 5.0
        body: kinematic
  - name: body
    components:
      Transform: {{}}
      Collider:
        shape:
          sphere:
            radius: 0.5
        body: kinematic
      ThrustMotor:
        drag: 1.0
        grip: 0.0
        max_speed: 20.0
"
    )
}

/// Slows the solver for frames 5 to 14 and skips its step for frames 20 to 24, while the wall keeps
/// moving at 3 m/s of gameplay time.
fn push_through_slow_time(world: &mut World, ctx: &SystemCtx) {
    let driven = body(world);
    let wall: EntityId = world
        .query_ids::<(&Transform,)>()
        .map(|(entity, _)| entity)
        .find(|entity| *entity != driven)
        .expect("the wall");
    if let Ok(Some(transform)) = world.get_mut::<Transform>(wall) {
        transform.translation[0] += 3.0 * ctx.game_dt;
    }
    let _ = move_thrust(world, driven, ThrustIntent::default());
    let frame = ctx.frame.as_u64();
    if let Some(physics) = world.resource_mut::<ludion_physics::PhysicsWorld>() {
        match frame {
            5..=14 => physics.scale_time(0.25).unwrap(),
            20..=24 => physics.freeze(),
            _ => {}
        }
    }
}

/// The hash trace of `ticks` frames of the pushed scene, after checking that the wall did carry
/// the body: a body nothing moves would make every snapshot trivially continue.
fn pushed_trace(name: &str, text: &str, system: fn(&mut World, &SystemCtx)) -> Vec<u64> {
    let mut engine = booted(name, text, system);
    let hashes = trace(&mut engine, 90);
    let entity = body(engine.world_mut());
    let at = engine
        .world_mut()
        .get::<Transform>(entity)
        .unwrap()
        .expect("a pose")
        .translation;
    assert!(at[0] > 0.5, "the wall never carried the body: {at:?}");
    hashes
}

#[test]
fn a_snapshot_mid_scaled_time_and_after_a_freeze_continues_hash_for_hash() {
    // 0.25 m of room: the wall touches the body on frames 5, 10, 15, 20 and 26.
    let text = pushed_scene(-1.25);
    let reference = pushed_trace("slow-ref", &text, push_through_slow_time);
    for (name, at) in [
        ("mid-scale", 10),
        ("scale-ended", 15),
        ("frozen", 22),
        ("after-frozen", 24),
        ("after-freeze", 30),
    ] {
        let mut original = booted(name, &text, push_through_slow_time);
        assert_eq!(trace(&mut original, at), reference[..at]);
        let document = match original.execute(Command::EngineSnapshot).unwrap().body {
            ResponseBody::Snapshot { snapshot } => snapshot,
            other => panic!("{name}: expected a snapshot, got {other:?}"),
        };
        let mut resumed = booted(&format!("{name}-resumed"), &text, push_through_slow_time);
        match resumed
            .execute(Command::EngineRestore(EngineRestoreParams {
                snapshot: document,
            }))
            .unwrap()
            .body
        {
            ResponseBody::Restored { .. } => {}
            other => panic!("{name}: expected a restore, got {other:?}"),
        }
        assert_eq!(resumed.world_hash().unwrap().as_u64(), reference[at - 1]);
        assert_eq!(trace(&mut resumed, 90 - at), reference[at..], "{name}");
    }
}

/// `push_through_slow_time` with the motor left undriven on frames 8 to 22: the clock's last pose
/// change spans ticks the motor did not see, so a restore must carry it.
fn push_through_skipped_calls(world: &mut World, ctx: &SystemCtx) {
    let driven = body(world);
    let wall: EntityId = world
        .query_ids::<(&Transform,)>()
        .map(|(entity, _)| entity)
        .find(|entity| *entity != driven)
        .expect("the wall");
    if let Ok(Some(transform)) = world.get_mut::<Transform>(wall) {
        transform.translation[0] += 3.0 * ctx.game_dt;
    }
    let frame = ctx.frame.as_u64();
    if !(8..=22).contains(&frame) {
        let _ = move_thrust(world, driven, ThrustIntent::default());
    }
    if let Some(physics) = world.resource_mut::<ludion_physics::PhysicsWorld>() {
        match frame {
            5..=14 => physics.scale_time(0.25).unwrap(),
            20..=24 => physics.freeze(),
            _ => {}
        }
    }
}

#[test]
fn a_snapshot_after_calls_were_skipped_continues_hash_for_hash() {
    // 1.25 m of room: the wall arrives after the calls resume, on frame 26, so it does not run
    // over a body nothing drives, and the first read spans the frozen ticks.
    let text = pushed_scene(-2.25);
    let reference = pushed_trace("skip-ref", &text, push_through_skipped_calls);
    for (name, at) in [
        ("skip-mid-scale", 10),
        ("skip-scale-ended", 15),
        ("skip-frozen", 22),
        ("skip-after-frozen", 24),
        ("skip-resumed-calls", 30),
    ] {
        let mut original = booted(name, &text, push_through_skipped_calls);
        assert_eq!(trace(&mut original, at), reference[..at]);
        let document = match original.execute(Command::EngineSnapshot).unwrap().body {
            ResponseBody::Snapshot { snapshot } => snapshot,
            other => panic!("{name}: expected a snapshot, got {other:?}"),
        };
        let mut resumed = booted(
            &format!("{name}-resumed"),
            &text,
            push_through_skipped_calls,
        );
        match resumed
            .execute(Command::EngineRestore(EngineRestoreParams {
                snapshot: document,
            }))
            .unwrap()
            .body
        {
            ResponseBody::Restored { .. } => {}
            other => panic!("{name}: expected a restore, got {other:?}"),
        }
        assert_eq!(resumed.world_hash().unwrap().as_u64(), reference[at - 1]);
        assert_eq!(trace(&mut resumed, 90 - at), reference[at..], "{name}");
    }
}
