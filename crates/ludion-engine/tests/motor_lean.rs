//! `MotorLean` through the engine: a child pivot of a thrust motor leans in the sim, so what is
//! read below it is what is drawn, and the motor itself never notices.

use std::sync::{Arc, Mutex};

use ludion_core::codes::code;
use ludion_core::ids::EntityId;
use ludion_core::math::{euler_xyz_degrees_to_quat, quat_rotate};
use ludion_core::rng::DeterministicRng;
use ludion_core::time::GameClock;
use ludion_ecs::{SystemCtx, World};
use ludion_engine::components::{Name, Transform};
use ludion_engine::diagnostics::Diagnostics;
use ludion_engine::{Engine, move_thrust, world_transform};
use ludion_physics::{
    MotorLeanState, PhysicsWorld, QueryFilter, ThrustIntent, ThrustLinear, ThrustTurn,
    teleport_kinematic,
};
use ludion_protocol::command::EngineRestoreParams;
use ludion_protocol::{Command, ResponseBody};
use ludion_spatial::Velocity;

type Hook = Arc<dyn Fn(&mut World, &SystemCtx) + Send + Sync>;

const MUZZLE: [f32; 3] = [1.5, 0.3, -1.0];
const PIVOT: [f32; 3] = [0.0, 0.4, 0.0];

fn seq(v: [f32; 3], indent: usize) -> String {
    let pad = " ".repeat(indent);
    v.iter().map(|c| format!("{pad}- {c:?}\n")).collect()
}

fn entity(out: &mut String, name: &str, parent: Option<usize>, at: [f32; 3], yaw: f32) {
    out.push_str(&format!("  - name: {name}\n    components:\n"));
    if let Some(index) = parent {
        out.push_str(&format!(
            "      Parent:\n        index: {index}\n        generation: 0\n"
        ));
    }
    out.push_str("      Transform:\n        translation:\n");
    out.push_str(&seq(at, 10));
    out.push_str("        rotation:\n");
    out.push_str(&seq([0.0, yaw, 0.0], 10));
}

fn box_collider(out: &mut String, half: [f32; 3]) {
    out.push_str("      Collider:\n        shape:\n          box:\n            half_extents:\n");
    out.push_str(&seq(half, 14));
    out.push_str("        body: kinematic\n");
}

fn sphere_collider(out: &mut String, radius: f32) {
    out.push_str(&format!(
        "      Collider:\n        shape:\n          sphere:\n            radius: {radius:?}\n        body: kinematic\n"
    ));
}

/// What a scene holds besides the motor body.
#[derive(Clone)]
struct Rig {
    at: [f32; 3],
    yaw: f32,
    motor: String,
    lean: String,
    pivot_at: [f32; 3],
    obstacles: bool,
    /// The pivot, the muzzle and the pivot's own collider; `false` is the reference run.
    pivot: bool,
}

impl Default for Rig {
    fn default() -> Self {
        Rig {
            at: [0.0; 3],
            yaw: 20.0,
            motor: String::new(),
            lean: "{}".into(),
            pivot_at: PIVOT,
            obstacles: false,
            pivot: true,
        }
    }
}

impl Rig {
    /// Entities in order: body, (wall, floor), pivot, muzzle, hull.
    fn scene(&self) -> String {
        let mut out = String::from("format: 1\nseed: 5\nphysics:\n  space: free\nentities:\n");
        entity(&mut out, "body", None, self.at, self.yaw);
        sphere_collider(&mut out, 0.5);
        out.push_str(&format!("      ThrustMotor:\n{}", self.motor));
        if self.motor.is_empty() {
            out.push_str("        acceleration: 20.0\n");
        }
        let mut next = 1;
        if self.obstacles {
            let [x, y, z] = self.at;
            entity(&mut out, "wall", None, [x + 3.5, y, z], 0.0);
            box_collider(&mut out, [0.5, 4.0, 40.0]);
            entity(&mut out, "floor", None, [x, y - 1.1, z], 0.0);
            box_collider(&mut out, [40.0, 0.5, 40.0]);
            next = 3;
        }
        if self.pivot {
            entity(&mut out, "pivot", Some(0), self.pivot_at, 0.0);
            out.push_str(&format!("      MotorLean: {}\n", self.lean));
            entity(&mut out, "muzzle", Some(next), MUZZLE, 0.0);
            entity(&mut out, "hull", Some(next), [2.0, 0.0, 0.0], 0.0);
            sphere_collider(&mut out, 0.02);
        }
        out
    }
}

fn named(world: &mut World, wanted: &str) -> EntityId {
    world
        .query_ids::<(&Name,)>()
        .find(|(_, (name,))| name.0 == wanted)
        .map(|(id, _)| id)
        .unwrap_or_else(|| panic!("no entity `{wanted}`"))
}

fn intent(forward: f32, yaw: f32) -> ThrustIntent {
    ThrustIntent {
        linear: ThrustLinear::Axes {
            forward,
            right: 0.0,
            up: 0.0,
        },
        turn: ThrustTurn::Rates {
            pitch: 0.0,
            yaw,
            roll: 0.0,
        },
    }
}

fn drive(forward: f32, yaw: f32) -> Hook {
    Arc::new(move |world, _| {
        let body = named(world, "body");
        let _ = move_thrust(world, body, intent(forward, yaw));
    })
}

fn booted_with(label: &str, text: &str, systems: Vec<(&'static str, Hook)>) -> Engine {
    let dir = std::env::temp_dir().join(format!("ludion-lean-{}-{label}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut builder = Engine::builder().project_root(dir);
    for (name, hook) in systems {
        builder = builder.system(name, move |world, ctx| hook(world, ctx));
    }
    let mut engine = builder.build().expect("boots");
    engine.load_inline_scene(text).unwrap();
    engine
}

fn booted(label: &str, rig: &Rig, hook: Hook) -> Engine {
    booted_with(label, &rig.scene(), vec![("drive", hook)])
}

fn advance(engine: &mut Engine, ticks: usize) {
    for _ in 0..ticks {
        engine.advance_live();
    }
}

fn transform(world: &mut World, name: &str) -> Transform {
    let id = named(world, name);
    *world.get::<Transform>(id).unwrap().expect("a pose")
}

fn lean_state(world: &mut World, name: &str) -> MotorLeanState {
    let id = named(world, name);
    *world.get::<MotorLeanState>(id).unwrap().expect("a lean")
}

fn state(engine: &mut Engine) -> MotorLeanState {
    lean_state(engine.world_mut(), "pivot")
}

fn state_bits(state: MotorLeanState) -> [u32; 5] {
    let [x, y, z] = state.velocity;
    [state.roll_deg, state.pitch_deg, x, y, z].map(f32::to_bits)
}

fn motor_bits(world: &mut World) -> Vec<u32> {
    let body = named(world, "body");
    let pose = *world.get::<Transform>(body).unwrap().expect("a pose");
    let velocity = world
        .get::<Velocity>(body)
        .unwrap()
        .copied()
        .unwrap_or_default();
    pose.translation
        .iter()
        .chain(&pose.rotation)
        .chain(&velocity.linear)
        .chain(&velocity.angular)
        .map(|c| c.to_bits())
        .collect()
}

fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|i| a[i] + b[i])
}

/// The muzzle's world position composed by hand from the stored local poses.
fn composed(world: &mut World, muzzle_local: [f32; 3]) -> [f32; 3] {
    let body = transform(world, "body");
    let pivot = transform(world, "pivot");
    let under = add(
        pivot.translation,
        quat_rotate(euler_xyz_degrees_to_quat(pivot.rotation), muzzle_local),
    );
    add(
        body.translation,
        quat_rotate(euler_xyz_degrees_to_quat(body.rotation), under),
    )
}

fn muzzle(world: &mut World) -> [f32; 3] {
    let id = named(world, "muzzle");
    world_transform(world, id).expect("a pose").trs.translation
}

#[track_caller]
fn assert_muzzle_composes(world: &mut World, context: &str) {
    let read = muzzle(world);
    let expected = composed(world, MUZZLE);
    let far = read.iter().fold(1.0_f32, |m, c| m.max(c.abs()));
    let step = (far.next_up() - far).max(1e-5);
    for axis in 0..3 {
        assert!(
            (read[axis] - expected[axis]).abs() <= step,
            "{context}: muzzle {read:?}, composed {expected:?} (step {step})"
        );
    }
}

#[test]
fn motor_lean_pivot_leans_while_the_body_and_its_collider_stay_level() {
    let rig = Rig::default();
    let mut engine = booted("level", &rig, drive(1.0, 1.0));
    advance(&mut engine, 30);
    let pivot = transform(engine.world_mut(), "pivot");
    assert!(
        pivot.rotation[0] > 0.5 && pivot.rotation[2] > 10.0,
        "nose up and rolled left: {:?}",
        pivot.rotation
    );
    let body = transform(engine.world_mut(), "body");
    let up = quat_rotate(euler_xyz_degrees_to_quat(body.rotation), [0.0, 1.0, 0.0]);
    assert!(up[1] > 0.999_99, "the motor stays level: {up:?}");
}

#[test]
fn motor_lean_leaves_the_motor_bits_as_a_run_without_the_pivot() {
    let with = Rig::default();
    let without = Rig {
        pivot: false,
        ..Rig::default()
    };
    let mut a = booted("with", &with, drive(1.0, 0.6));
    let mut b = booted("without", &without, drive(1.0, 0.6));
    for tick in 0..60 {
        a.advance_live();
        b.advance_live();
        assert_eq!(
            motor_bits(a.world_mut()),
            motor_bits(b.world_mut()),
            "tick {tick}"
        );
    }
}

#[test]
fn motor_lean_socket_is_composed_at_the_end_of_the_tick_and_read_back_on_the_next() {
    let early: Arc<Mutex<Vec<[u32; 3]>>> = Arc::default();
    let log = early.clone();
    let read: Hook = Arc::new(move |world, _| {
        let at = muzzle(world).map(f32::to_bits);
        log.lock().unwrap().push(at);
    });
    let rig = Rig::default();
    let mut engine = booted_with(
        "socket",
        &rig.scene(),
        vec![("read", read), ("drive", drive(1.0, 1.0))],
    );
    let mut ends = Vec::new();
    for tick in 0..30 {
        engine.advance_live();
        assert_muzzle_composes(engine.world_mut(), &format!("tick {tick}"));
        ends.push(muzzle(engine.world_mut()).map(f32::to_bits));
    }
    assert_eq!(early.lock().unwrap()[1..], ends[..29]);
}

#[test]
fn motor_lean_child_collider_reaches_the_solver_leaned_on_the_same_tick() {
    let rig = Rig::default();
    let mut engine = booted("collider", &rig, drive(0.0, 1.0));
    for tick in 0..10 {
        engine.advance_live();
        let world = engine.world_mut();
        let at = composed(world, [2.0, 0.0, 0.0]);
        let hull = named(world, "hull");
        let hits = world
            .resource::<PhysicsWorld>()
            .expect("a physics world")
            .closest_points(at, 0.005, &QueryFilter::new())
            .unwrap();
        assert!(
            tick == 0 || hits.iter().any(|hit| hit.entity == hull),
            "tick {tick}: the solver's hull is not at {at:?}: {hits:?}"
        );
    }
}

#[test]
fn motor_lean_held_clock_changes_no_bits_even_under_a_velocity_write() {
    let rig = Rig::default();
    let hook: Hook = Arc::new(|world, ctx| {
        let body = named(world, "body");
        let _ = move_thrust(world, body, intent(1.0, 1.0));
        let frame = ctx.frame.as_u64();
        if (10..=14).contains(&frame) {
            world.resource_mut::<GameClock>().unwrap().hold();
        }
        // A knockback while the clock is held.
        if frame == 12
            && let Ok(Some(velocity)) = world.get_mut::<Velocity>(body)
        {
            velocity.linear[0] += 9.0;
        }
    });
    let mut engine = booted("held", &rig, hook);
    advance(&mut engine, 11);
    let held = state(&mut engine);
    let pose = transform(engine.world_mut(), "pivot").rotation;
    for tick in 12..=15 {
        engine.advance_live();
        assert_eq!(
            state_bits(state(&mut engine)),
            state_bits(held),
            "tick {tick}"
        );
        assert_eq!(transform(engine.world_mut(), "pivot").rotation, pose);
    }
    advance(&mut engine, 3);
    assert_ne!(state_bits(state(&mut engine)), state_bits(held));
}

#[test]
fn motor_lean_survives_a_kinematic_teleport() {
    let teleporting: Hook = Arc::new(|world, ctx| {
        let body = named(world, "body");
        if ctx.frame.as_u64() == 20 {
            if let Ok(Some(pose)) = world.get_mut::<Transform>(body) {
                pose.translation[0] += 100.0;
            }
            teleport_kinematic(world, body);
        }
        let _ = move_thrust(world, body, intent(1.0, 1.0));
    });
    let rig = Rig::default();
    let mut moved = booted("tele", &rig, teleporting);
    let mut plain = booted("tele-plain", &rig, drive(1.0, 1.0));
    // The first tick has no solver yet, so nothing is leaned.
    advance(&mut moved, 1);
    advance(&mut plain, 1);
    for tick in 1..30 {
        moved.advance_live();
        plain.advance_live();
        assert_eq!(
            state_bits(state(&mut moved)),
            state_bits(state(&mut plain)),
            "tick {tick}"
        );
    }
    assert!(transform(moved.world_mut(), "body").translation[0] > 90.0);
}

fn hashes(engine: &mut Engine, ticks: usize) -> Vec<u64> {
    (0..ticks)
        .map(|_| {
            engine.advance_live();
            engine.world_hash().unwrap().as_u64()
        })
        .collect()
}

#[test]
fn motor_lean_two_runs_and_a_snapshot_mid_turn_agree_hash_for_hash() {
    let rig = Rig::default();
    let reference = hashes(&mut booted("ref", &rig, drive(0.5, 1.0)), 40);
    assert_eq!(
        hashes(&mut booted("again", &rig, drive(0.5, 1.0)), 40),
        reference
    );

    let mut original = booted("snap", &rig, drive(0.5, 1.0));
    assert_eq!(hashes(&mut original, 6), reference[..6]);
    let document = match original.execute(Command::EngineSnapshot).unwrap().body {
        ResponseBody::Snapshot { snapshot } => snapshot,
        other => panic!("expected a snapshot, got {other:?}"),
    };
    let mut resumed = booted("snap-resumed", &rig, drive(0.5, 1.0));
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
    assert_eq!(resumed.world_hash().unwrap().as_u64(), reference[5]);
    assert_eq!(hashes(&mut resumed, 34), reference[6..]);
}

#[test]
fn motor_lean_grandchild_stays_still_and_reports_l1795_once() {
    let mut scene = Rig {
        pivot: false,
        ..Rig::default()
    }
    .scene();
    entity(&mut scene, "mount", Some(0), [0.0; 3], 0.0);
    entity(&mut scene, "grand", Some(1), [0.0; 3], 0.0);
    scene.push_str("      MotorLean: {}\n");
    let mut engine = booted_with("grand", &scene, vec![("drive", drive(1.0, 1.0))]);
    advance(&mut engine, 10);
    assert_eq!(transform(engine.world_mut(), "grand").rotation, [0.0; 3]);
    let world = engine.world_mut();
    let grand = named(world, "grand");
    assert!(world.get::<MotorLeanState>(grand).unwrap().is_none());
    let reported = world
        .resource::<Diagnostics>()
        .unwrap()
        .reported(code::MOTOR_LEAN_UNDRIVEN)
        .count();
    assert_eq!(reported, 1);
}

#[test]
fn motor_lean_pitch_eases_and_roll_holds_while_move_thrust_is_skipped() {
    for gap in [1u64, 11, 12, 13, 14] {
        let hook: Hook = Arc::new(move |world, ctx| {
            let frame = ctx.frame.as_u64();
            if !(20..20 + gap).contains(&frame) {
                let body = named(world, "body");
                let _ = move_thrust(world, body, intent(1.0, 1.0));
            }
        });
        let mut engine = booted(&format!("skip-{gap}"), &Rig::default(), hook);
        advance(&mut engine, 20);
        let mut before = state(&mut engine);
        assert!(before.pitch_deg > 1.0, "{before:?}");
        for _ in 0..gap {
            engine.advance_live();
            let now = state(&mut engine);
            assert_eq!(now.velocity, before.velocity, "gap {gap}");
            assert!(now.pitch_deg < before.pitch_deg, "gap {gap}: {now:?}");
            assert!(now.roll_deg >= before.roll_deg, "gap {gap}: {now:?}");
            before = now;
        }
    }
}

/// Runs the full turn until `0.5` s of gameplay time have passed, under `scale_at`, and returns
/// the roll.
fn roll_after_half_a_second(label: &str, scale_at: fn(u64) -> Option<f32>) -> f32 {
    let elapsed: Arc<Mutex<f32>> = Arc::default();
    let total = elapsed.clone();
    let hook: Hook = Arc::new(move |world, ctx| {
        let body = named(world, "body");
        let _ = move_thrust(world, body, intent(0.0, 1.0));
        *total.lock().unwrap() += ctx.game_dt;
        if let Some(scale) = scale_at(ctx.frame.as_u64()) {
            world.resource_mut::<GameClock>().unwrap().scale(scale);
        }
    });
    let mut engine = booted(label, &Rig::default(), hook);
    while *elapsed.lock().unwrap() < 0.5 - 1e-4 {
        engine.advance_live();
    }
    state(&mut engine).roll_deg
}

#[test]
fn motor_lean_follows_gameplay_time_under_a_clock_scale() {
    let full = roll_after_half_a_second("scale-1", |_| None);
    for (label, scale_at) in [
        ("scale-half", (|_| Some(0.5)) as fn(u64) -> Option<f32>),
        ("scale-tenth", |_| Some(0.1)),
        ("scale-switching", |frame| {
            (frame / 7 % 2 == 0).then_some(if frame / 14 % 2 == 0 { 0.1 } else { 0.5 })
        }),
    ] {
        let roll = roll_after_half_a_second(label, scale_at);
        assert!(
            (roll - full).abs() <= 0.02 * full,
            "{label}: {roll} against {full}"
        );
    }
}

#[test]
fn motor_lean_freeze_changes_no_bits_and_resumes_without_a_jump() {
    let hook: Hook = Arc::new(|world, ctx| {
        let body = named(world, "body");
        let _ = move_thrust(world, body, intent(1.0, 1.0));
        if (6..16).contains(&ctx.frame.as_u64()) {
            world.resource_mut::<GameClock>().unwrap().hold();
            if let Some(physics) = world.resource_mut::<PhysicsWorld>() {
                physics.freeze();
            }
        }
    });
    let mut engine = booted("freeze", &Rig::default(), hook);
    advance(&mut engine, 7);
    let frozen = state(&mut engine);
    for _ in 0..10 {
        engine.advance_live();
        assert_eq!(state_bits(state(&mut engine)), state_bits(frozen));
    }
    engine.advance_live();
    let resumed = state(&mut engine);
    // One tick of the default response toward the default 25 degrees.
    let most = 25.0 * -ludion_core::math::exp_m1(-6.0 / 60.0);
    let step = resumed.roll_deg - frozen.roll_deg;
    assert!(step > 0.0 && step <= most, "{step} of {most}");
}

/// Strafes right for a second on a motor with `grip`, checking the roll on every tick.
fn strafe_run(label: &str, grip: f32) {
    let rig = Rig {
        motor: format!("        strafe_acceleration: 15.0\n        grip: {grip:?}\n"),
        lean: "\n        strafe_deg: 20.0".into(),
        ..Rig::default()
    };
    let hook: Hook = Arc::new(|world, _| {
        let body = named(world, "body");
        let mut strafe = intent(0.0, 0.0);
        strafe.linear = ThrustLinear::Axes {
            forward: 0.0,
            right: 1.0,
            up: 0.0,
        };
        let _ = move_thrust(world, body, strafe);
    });
    let mut engine = booted(label, &rig, hook);
    // The first tick has no solver yet, and the first lean has no earlier velocity to compare.
    advance(&mut engine, 2);
    for tick in 2..60 {
        engine.advance_live();
        let roll = state(&mut engine).roll_deg;
        assert!((-20.0..0.0).contains(&roll), "tick {tick}: {roll}");
    }
}

#[test]
fn motor_lean_a_drifting_strafe_rolls_into_the_push() {
    strafe_run("strafe-drift", 0.0);
}

#[test]
fn motor_lean_a_gripping_strafe_rolls_into_the_push() {
    strafe_run("strafe-grip", 8.0);
}

/// One random scenario: a body, a pivot and obstacles, driven for `TICKS` ticks against the same
/// run without the pivot.
fn scenario(seed: u64) {
    const TICKS: usize = 40;
    let mut rng = DeterministicRng::new(seed);
    let mut range = |low: f32, high: f32| low + (high - low) * rng.next_f32();
    let origin = [0.0, 1_000.0, 50_000.0][(seed % 3) as usize];
    let plane = match (seed / 3) % 3 {
        0 => "",
        1 => "        plane:\n          axes: xz\n          at: 0.0\n",
        _ => {
            "        plane:\n          axes: xz\n          at: 0.0\n          spring:\n            response: 4.0\n"
        }
    };
    let motor = format!(
        "        acceleration: 25.0\n        strafe_acceleration: 10.0\n        lift_acceleration: 8.0\n        turn_rate_deg: {:?}\n{plane}",
        range(30.0, 240.0)
    );
    let lean = format!(
        "\n        turn_deg: {:?}\n        accel_deg: {:?}\n        response: {:?}",
        range(-80.0, 80.0),
        range(-40.0, 40.0),
        range(0.5, 40.0)
    );
    let (mut roll_limit, accel_limit) = {
        let value = |key: &str| -> f32 {
            lean.split(key)
                .nth(1)
                .and_then(|rest| rest.split_whitespace().next())
                .and_then(|text| text.parse().ok())
                .expect("a number")
        };
        (value("turn_deg:").abs(), value("accel_deg:").abs())
    };
    let mut rig = Rig {
        at: [origin, 0.0, origin],
        yaw: range(-180.0, 180.0),
        motor,
        lean,
        pivot_at: [range(-1.0, 1.0), range(-0.5, 1.5), range(-1.0, 1.0)],
        obstacles: true,
        pivot: true,
    };
    let linear = [range(-1.0, 1.0), range(-1.0, 1.0), range(-1.0, 1.0)];
    let turn = [range(-0.5, 0.5), range(-1.0, 1.0), range(-0.5, 0.5)];
    let (wall_speed, floor_speed, lift) = (range(1.0, 4.0), range(-2.0, 2.0), range(0.0, 0.3));
    // Drawn last, so the rest of a seed's scene does not depend on it.
    let strafe_deg = range(-60.0, 60.0);
    rig.lean
        .push_str(&format!("\n        strafe_deg: {strafe_deg:?}"));
    roll_limit = (roll_limit + strafe_deg.abs()).min(90.0);
    let hook = move || -> Hook {
        Arc::new(move |world, ctx| {
            let wall = named(world, "wall");
            if let Ok(Some(pose)) = world.get_mut::<Transform>(wall) {
                pose.translation[0] -= wall_speed * ctx.game_dt;
            }
            let floor = named(world, "floor");
            if let Ok(Some(pose)) = world.get_mut::<Transform>(floor) {
                pose.translation[0] += floor_speed * ctx.game_dt;
                pose.translation[1] += lift * ctx.game_dt;
            }
            let body = named(world, "body");
            let intent = ThrustIntent {
                linear: ThrustLinear::Axes {
                    forward: linear[0],
                    right: linear[1],
                    up: linear[2],
                },
                turn: ThrustTurn::Rates {
                    pitch: turn[0],
                    yaw: turn[1],
                    roll: turn[2],
                },
            };
            let _ = move_thrust(world, body, intent);
        })
    };
    let reference = Rig {
        pivot: false,
        ..rig.clone()
    };
    let mut a = booted(&format!("seed-{seed}"), &rig, hook());
    let mut b = booted(&format!("seed-{seed}-ref"), &reference, hook());
    for tick in 0..TICKS {
        a.advance_live();
        b.advance_live();
        let context = format!("seed {seed} tick {tick}");
        assert_eq!(
            motor_bits(a.world_mut()),
            motor_bits(b.world_mut()),
            "{context}"
        );
        // The first tick has no solver yet, so nothing is leaned.
        if tick == 0 {
            continue;
        }
        let now = state(&mut a);
        assert!(
            now.roll_deg.abs() <= roll_limit && now.pitch_deg.abs() <= accel_limit,
            "{context}: {now:?} past {roll_limit} and {accel_limit}"
        );
        assert_muzzle_composes(a.world_mut(), &context);
    }
}

#[test]
fn motor_lean_holds_across_random_scenes() {
    for seed in 0..45 {
        scenario(seed);
    }
}
