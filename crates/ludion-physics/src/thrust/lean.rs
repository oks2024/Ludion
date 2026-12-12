//! [`MotorLean`]: a child of a thrust motor that rolls into turns and sideways pushes and pitches
//! with forward acceleration.

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::math::{exp_m1, quat_rotate, sqrt};
use ludion_ecs::SemanticValidate;
use ludion_spatial::Velocity;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::component::ThrustMotor;
use super::contact::{dot, sub};
use super::integrate::respond;

const FORWARD: [f32; 3] = [0.0, 0.0, -1.0];
const UP: [f32; 3] = [0.0, 1.0, 0.0];
const RIGHT: [f32; 3] = [1.0, 0.0, 0.0];
/// An angle this close to its target, in degrees, is the target: a steady lean stops changing.
const SNAP_DEG: f32 = 1e-3;

/// Tunables of a pivot that leans with the [`ThrustMotor`](super::ThrustMotor) it hangs from: it
/// rolls into turns and sideways pushes and pitches with forward acceleration. Put it on a **direct child** of the motor
/// entity, and put the mesh on that child or below it; the motor's own collider stays level.
///
/// Each tick the engine writes the pivot's `Transform.rotation` as `[pitch, 0, roll]`, overwriting
/// any edit: put a fixed offset on a child of the pivot. The lean is part of the sim, so
/// `world_transform` of a muzzle or a seat below the pivot is the drawn pose.
///
/// **Same-tick reads.** No system order gives this tick's body with this tick's lean: the lean is
/// written after every game system, so a socket read after `move_thrust` mixes this tick's body with
/// last tick's lean. Read the socket **before** `move_thrust`, in a system registered ahead of the
/// one that drives the motor: body and lean are then both last tick's, exactly the pose last drawn.
///
/// The roll follows the motor's turn rate about its up, the pitch the change of its
/// [`Velocity`](ludion_spatial::Velocity) along its forward, each as a fraction of the motor's
/// limit. A tick that skips `move_thrust` leaves the velocity unchanged, so the pitch and the strafe
/// lean ease to 0 and the roll holds its turn. A teleport keeps the lean.
///
/// `strafe_deg` adds a roll into the motor's sideways push: a positive angle puts the right side down
/// for a push to the right (a negative roll), a negative one leans away, and a turn alone shows in it
/// by under a degree at ordinary settings. The lean follows acceleration, so that of a held strafe
/// fades as the body nears its steady sideways speed, like the pitch: faster with more `grip` and
/// `drag`, and smoothed by `response`. A game that wants a held tilt writes the rotation of a pivot of
/// its own, one without `MotorLean`. A motor with a `strafe_acceleration` of 0 cannot push sideways
/// and gives none. The turn roll and the strafe roll add up, held within `-90..=90`.
///
/// The tilt stays as it was after `MotorLean` is removed, after the motor or its `ThrustMotor` is
/// removed, and after the pivot is reparented to something that is not a motor. To reset it, zero the
/// pivot's `Transform.rotation` and remove `MotorLeanState`; a pivot that still leans then starts
/// level again.
///
/// ```yaml
/// components:
///   Parent:
///     index: 0
///     generation: 0
///   Transform: {}
///   MotorLean:
///     turn_deg: 30.0
///     strafe_deg: 12.0
///     accel_deg: 8.0
///     response: 6.0
/// ```
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq)]
#[serde(default)]
pub struct MotorLean {
    /// The roll at the motor's full turn rate, in degrees; negative leans out of the turn
    /// (default `25`; finite, within `-90..=90`).
    pub turn_deg: f32,
    /// The roll at the motor's full sideways push, in degrees, into the push; negative leans away
    /// from it (default `0`: none; finite, within `-90..=90`).
    #[serde(skip_serializing_if = "is_zero")]
    pub strafe_deg: f32,
    /// The pitch at the motor's full forward acceleration, in degrees, nose up; negative drops the
    /// nose instead (default `5`; finite, within `-90..=90`).
    pub accel_deg: f32,
    /// How fast the lean follows its target, in 1/s (default `6`; finite, `> 0`).
    pub response: f32,
}

impl Default for MotorLean {
    fn default() -> Self {
        MotorLean {
            turn_deg: 25.0,
            strafe_deg: 0.0,
            accel_deg: 5.0,
            response: 6.0,
        }
    }
}

/// The angles of a [`MotorLean`] pivot and the velocity they were last computed from.
/// Engine-written; it rides the world hash and the snapshot.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, Default, PartialEq)]
#[serde(default)]
pub struct MotorLeanState {
    /// The roll, in degrees; positive is left side down.
    pub roll_deg: f32,
    /// The pitch, in degrees; positive is nose up.
    pub pitch_deg: f32,
    /// The motor's linear velocity on the last tick, world space.
    pub velocity: [f32; 3],
}

fn is_zero(value: &f32) -> bool {
    *value == 0.0
}

/// The first field of `lean` out of range as `(pointer, reason)`.
fn check(lean: &MotorLean) -> Result<(), (&'static str, String)> {
    for (pointer, name, value) in [
        ("/turn_deg", "turn_deg", lean.turn_deg),
        ("/strafe_deg", "strafe_deg", lean.strafe_deg),
        ("/accel_deg", "accel_deg", lean.accel_deg),
    ] {
        if !(-90.0..=90.0).contains(&value) {
            return Err((
                pointer,
                format!("`{name}` is {value}; it must be finite and within -90..=90"),
            ));
        }
    }
    if !(lean.response.is_finite() && lean.response > 0.0) {
        return Err((
            "/response",
            format!("`response` is {}; it must be finite and > 0", lean.response),
        ));
    }
    Ok(())
}

/// Why `lean` is out of range, naming the field: `None` when it is sound. The run-time twin of the
/// `L1794` check a scene file gets.
pub fn motor_lean_fault(lean: &MotorLean) -> Option<String> {
    check(lean).err().map(|(_, reason)| reason)
}

impl SemanticValidate for MotorLean {
    /// Rejects the first out-of-range field (`L1794`) at its pointer: `turn_deg`, `strafe_deg` and
    /// `accel_deg` within `-90..=90`, `response` finite and positive. A value that does not deserialize is left
    /// to the schema.
    fn validate_semantics(value: &Value) -> Vec<Diagnostic> {
        let Ok(lean) = serde_json::from_value::<MotorLean>(value.clone()) else {
            return Vec::new();
        };
        match check(&lean) {
            Ok(()) => Vec::new(),
            Err((pointer, reason)) => vec![
                Diagnostic::new(code::MOTOR_LEAN_INVALID, reason)
                    .with_path(pointer.to_string())
                    .with_help(
                        "keep `turn_deg`, `strafe_deg` and `accel_deg` within -90..=90 and \
                         `response` finite and > 0",
                    ),
            ],
        }
    }
}

/// `value / limit` clamped to `-1..=1`; `0` for no limit or a non-finite result.
fn fraction(value: f32, limit: f32) -> f32 {
    if limit <= 0.0 {
        return 0.0;
    }
    let fraction = value / limit;
    if fraction.is_finite() {
        fraction.clamp(-1.0, 1.0)
    } else {
        0.0
    }
}

fn ease(angle: f32, target: f32, blend: f32) -> f32 {
    let next = angle + (target - angle) * blend;
    if (target - next).abs() <= SNAP_DEG {
        target
    } else {
        next
    }
}

/// The smaller in magnitude of two values of one sign; `0` otherwise.
fn nearest_zero(a: f32, b: f32) -> f32 {
    if a > 0.0 && b > 0.0 {
        a.min(b)
    } else if a < 0.0 && b < 0.0 {
        a.max(b)
    } else {
        0.0
    }
}

/// The motor's sideways push over one tick, in m/s², positive to the right: its own sideways decay
/// solved for the thrust. Grip turns the velocity with the body, so a turn's centripetal part drops
/// out. Both guards only bring the value toward zero.
fn sideways_push(
    motor: &ThrustMotor,
    rotation: [f32; 4],
    before: [f32; 3],
    after: [f32; 3],
    dt: f32,
) -> f32 {
    let right = quat_rotate(rotation, RIGHT);
    // A motor in a plane works on the in-plane velocity only; the body's up is the plane's normal.
    let up = motor.plane.is_some().then(|| quat_rotate(rotation, UP));
    let flatten = |v: [f32; 3]| match up {
        Some(n) => sub(v, n.map(|c| c * dot(v, n))),
        None => v,
    };
    let (before, after) = (flatten(before), flatten(after));
    let speed = sqrt(dot(after, after));
    // A body stopped outright, by a contact or a cap of 0, was not pushed.
    if speed == 0.0 {
        return 0.0;
    }
    let k = motor.drag + motor.grip;
    // `respond` is linear in speed and thrust.
    let gain = 1.0 / respond(0.0, 1.0, k, dt);
    let (r0, r1) = (dot(before, right), dot(after, right));
    let mut push = (r1 - respond(r0, 0.0, k, dt)) * gain;
    // The speed cap shortens a turning body's sideways slip too, which looks like a push: take the
    // value nearest zero that the most it can have cut allows.
    if speed >= motor.max_speed * (1.0 - 1e-4) {
        let lift = if motor.plane.is_some() {
            0.0
        } else {
            motor.lift_acceleration
        };
        let thrust = [motor.acceleration, motor.strafe_acceleration, lift];
        let cut = (sqrt(dot(before, before)) + sqrt(dot(thrust, thrust)) * dt - speed).max(0.0);
        push = nearest_zero(push, push + r1 * cut / speed * gain);
    }
    // Never more than the change of velocity: a tick without a move changes none, and grip ending
    // a slide is not a push the other way.
    nearest_zero(push, (r1 - r0) / dt)
}

/// One tick of `dt > 0` seconds of `lean` on a motor whose pose rotation is `rotation` (a unit
/// quaternion, `[x, y, z, w]`) and whose velocity is `velocity`. Without a `state` the lean starts
/// level and the previous velocity is the current one.
pub fn lean_step(
    lean: &MotorLean,
    motor: &ThrustMotor,
    rotation: [f32; 4],
    velocity: &Velocity,
    state: Option<&MotorLeanState>,
    dt: f32,
) -> MotorLeanState {
    let previous = state.copied().unwrap_or(MotorLeanState {
        velocity: velocity.linear,
        ..MotorLeanState::default()
    });
    let turn = fraction(
        dot(velocity.angular, quat_rotate(rotation, UP)),
        motor.turn_rate_deg.to_radians(),
    );
    let change = dot(
        sub(velocity.linear, previous.velocity),
        quat_rotate(rotation, FORWARD),
    );
    let thrust = fraction(change / dt, motor.acceleration);
    let mut roll = turn * lean.turn_deg;
    // Not computed at 0: subtracting a zero could turn a `-0.0` target into `0.0`.
    if lean.strafe_deg != 0.0 {
        let push = sideways_push(motor, rotation, previous.velocity, velocity.linear, dt);
        let strafe = fraction(push, motor.strafe_acceleration);
        roll = (roll - strafe * lean.strafe_deg).clamp(-90.0, 90.0);
    }
    let blend = -exp_m1(-lean.response * dt);
    MotorLeanState {
        roll_deg: ease(previous.roll_deg, roll, blend),
        pitch_deg: ease(previous.pitch_deg, thrust * lean.accel_deg, blend),
        velocity: velocity.linear,
    }
}

#[cfg(test)]
mod tests {
    use super::super::component::{
        ThrustIntent, ThrustLinear, ThrustPlane, ThrustSpring, ThrustTurn,
    };
    use super::super::integrate::integrate;
    use super::*;
    use ludion_core::math::{euler_xyz_degrees_to_quat, sqrt};
    use ludion_core::rng::DeterministicRng;
    use ludion_spatial::Plane;
    use serde_json::json;

    const DT: f32 = 1.0 / 60.0;
    const LEVEL: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

    fn motor() -> ThrustMotor {
        ThrustMotor::default()
    }

    /// A yaw at `turn` of the default motor's turn rate and a forward speed.
    fn velocity(turn: f32, forward: f32) -> Velocity {
        Velocity {
            linear: [0.0, 0.0, -forward],
            angular: [0.0, turn * motor().turn_rate_deg.to_radians(), 0.0],
        }
    }

    fn step(
        lean: &MotorLean,
        velocity: Velocity,
        state: Option<&MotorLeanState>,
        dt: f32,
    ) -> MotorLeanState {
        lean_step(lean, &motor(), LEVEL, &velocity, state, dt)
    }

    /// One tick from rest to `forward` m/s and a turn at `turn` of the rate.
    fn first_tick(lean: &MotorLean, turn: f32, forward: f32) -> MotorLeanState {
        let rest = MotorLeanState::default();
        step(lean, velocity(turn, forward), Some(&rest), DT)
    }

    #[test]
    fn a_left_turn_rolls_left_and_a_right_turn_right() {
        let lean = MotorLean::default();
        assert!(first_tick(&lean, 1.0, 0.0).roll_deg > 0.0);
        assert!(first_tick(&lean, -1.0, 0.0).roll_deg < 0.0);
    }

    #[test]
    fn acceleration_lifts_the_nose_and_braking_drops_it() {
        let lean = MotorLean::default();
        assert!(first_tick(&lean, 0.0, 0.1).pitch_deg > 0.0);
        let cruising = MotorLeanState {
            velocity: velocity(0.0, 5.0).linear,
            ..MotorLeanState::default()
        };
        let braked = step(&lean, velocity(0.0, 4.9), Some(&cruising), DT);
        assert!(braked.pitch_deg < 0.0);
    }

    #[test]
    fn negative_angles_flip_both() {
        let lean = MotorLean {
            turn_deg: -25.0,
            accel_deg: -5.0,
            ..MotorLean::default()
        };
        let state = first_tick(&lean, 1.0, 0.1);
        assert!(state.roll_deg < 0.0 && state.pitch_deg < 0.0, "{state:?}");
    }

    #[test]
    fn a_held_full_rate_settles_at_the_turn_angle_without_passing_it() {
        let lean = MotorLean::default();
        let mut state = MotorLeanState::default();
        for tick in 0..240 {
            state = step(&lean, velocity(3.0, 0.0), Some(&state), DT);
            assert!(state.roll_deg <= lean.turn_deg, "tick {tick}: {state:?}");
        }
        assert!((state.roll_deg - lean.turn_deg).abs() <= 1e-3, "{state:?}");
    }

    #[test]
    fn a_velocity_jump_moves_the_pitch_by_one_smoothed_tick_at_most() {
        let lean = MotorLean::default();
        let bound = lean.accel_deg * -exp_m1(-lean.response * DT);
        for jump in [200.0, -200.0] {
            let pitch = first_tick(&lean, 0.0, jump).pitch_deg;
            assert!(pitch.abs() <= bound && pitch != 0.0, "{jump}: {pitch}");
        }
    }

    #[test]
    fn two_half_ticks_equal_one_whole() {
        let lean = MotorLean::default();
        let rest = MotorLeanState::default();
        let whole = step(&lean, velocity(0.5, 0.0), Some(&rest), DT);
        let half = step(&lean, velocity(0.5, 0.0), Some(&rest), DT / 2.0);
        let two = step(&lean, velocity(0.5, 0.0), Some(&half), DT / 2.0);
        assert!((whole.roll_deg - two.roll_deg).abs() < 1e-4);
        // The same acceleration over half the time is half the change of speed.
        let whole = step(&lean, velocity(0.0, 0.2), Some(&rest), DT);
        let half = step(&lean, velocity(0.0, 0.1), Some(&rest), DT / 2.0);
        let two = step(&lean, velocity(0.0, 0.2), Some(&half), DT / 2.0);
        assert!(
            (whole.pitch_deg - two.pitch_deg).abs() < 1e-4,
            "{whole:?} {two:?}"
        );
    }

    #[test]
    fn a_motor_with_no_turn_rate_or_acceleration_stays_level() {
        let motor = ThrustMotor {
            turn_rate_deg: 0.0,
            acceleration: 0.0,
            ..ThrustMotor::default()
        };
        let rest = MotorLeanState::default();
        let state = lean_step(
            &MotorLean::default(),
            &motor,
            LEVEL,
            &velocity(1.0, 5.0),
            Some(&rest),
            DT,
        );
        assert_eq!((state.roll_deg, state.pitch_deg), (0.0, 0.0));
    }

    #[test]
    fn each_bad_field_is_refused_at_its_pointer() {
        assert!(MotorLean::validate_semantics(&json!({})).is_empty());
        assert!(motor_lean_fault(&MotorLean::default()).is_none());
        for (value, pointer) in [
            (json!({ "turn_deg": 91.0 }), "/turn_deg"),
            (json!({ "accel_deg": -90.5 }), "/accel_deg"),
            (json!({ "strafe_deg": 91.0 }), "/strafe_deg"),
            (json!({ "strafe_deg": -90.5 }), "/strafe_deg"),
            (json!({ "response": 0.0 }), "/response"),
            (json!({ "response": -1.0 }), "/response"),
        ] {
            let found: Vec<_> = MotorLean::validate_semantics(&value)
                .into_iter()
                .map(|d| (d.code.as_str().to_string(), d.path))
                .collect();
            assert_eq!(
                found,
                vec![("L1794".to_string(), Some(pointer.to_string()))]
            );
        }
        let nan = MotorLean {
            turn_deg: f32::NAN,
            ..MotorLean::default()
        };
        assert!(motor_lean_fault(&nan).is_some());
        let nan = MotorLean {
            strafe_deg: f32::NAN,
            ..MotorLean::default()
        };
        assert!(motor_lean_fault(&nan).is_some());
    }

    /// A seeded scenario for the motor and the lean: heading, plane or free with any attitude,
    /// turn rate, drag, grip, speed cap, start velocity and clock scale.
    struct Run {
        motor: ThrustMotor,
        rotation: [f32; 4],
        velocity: [f32; 3],
        intent: ThrustIntent,
        dt: f32,
    }

    impl Run {
        fn new(seed: u64) -> Run {
            let mut rng = DeterministicRng::new(seed);
            let mut range = |low: f32, high: f32| low + (high - low) * rng.next_f32();
            let drag = if range(0.0, 1.0) < 0.25 {
                0.0
            } else {
                range(0.0, 1.0)
            };
            let grip = if range(0.0, 1.0) < 0.25 {
                0.0
            } else {
                range(0.5, 30.0)
            };
            let mut pick = |values: &[f32]| {
                values[((range(0.0, values.len() as f32)) as usize).min(values.len() - 1)]
            };
            let max_speed = pick(&[0.0, 8.0, 20.0, 60.0, 1000.0]);
            let scale = pick(&[1.0, 0.5, 0.1]);
            let flat = pick(&[0.0, 1.0]) == 1.0;
            let motor = ThrustMotor {
                max_speed,
                acceleration: range(5.0, 40.0),
                strafe_acceleration: range(2.0, 20.0),
                lift_acceleration: range(0.0, 15.0),
                drag,
                grip,
                turn_rate_deg: range(30.0, 240.0),
                plane: flat.then_some(ThrustPlane {
                    axes: Plane::Xz,
                    at: 0.0,
                    spring: None,
                }),
                ..ThrustMotor::default()
            };
            let heading = range(-180.0, 180.0);
            let (pitch, roll) = if flat {
                (0.0, 0.0)
            } else {
                (range(-60.0, 60.0), range(-60.0, 60.0))
            };
            let rotation = euler_xyz_degrees_to_quat([pitch, heading, roll]);
            let speed = range(0.0, 40.0);
            let aim = [range(-1.0, 1.0), range(-1.0, 1.0), range(-1.0, 1.0)];
            let norm = sqrt(dot(aim, aim)).max(1e-3);
            let mut velocity = aim.map(|c| c * speed / norm);
            if flat {
                velocity[1] = 0.0;
            }
            let intent = ThrustIntent {
                linear: ThrustLinear::Axes {
                    forward: range(-1.0, 1.0),
                    right: range(-1.0, 1.0),
                    up: range(-1.0, 1.0),
                },
                turn: ThrustTurn::Rates {
                    pitch: range(-0.5, 0.5),
                    yaw: range(-1.0, 1.0),
                    roll: range(-0.5, 0.5),
                },
            };
            Run {
                motor,
                rotation,
                velocity,
                intent,
                dt: DT * scale,
            }
        }

        /// Advances the motor one tick and returns the rotation and velocity the lean reads.
        fn tick(&mut self, angular: &mut [f32; 3]) -> ([f32; 4], Velocity) {
            let step = integrate(
                &self.motor,
                [0.0; 3],
                self.rotation,
                self.velocity,
                *angular,
                &self.intent,
                self.dt,
                [0.0; 3],
            );
            self.rotation = step.rotation;
            self.velocity = step.velocity;
            *angular = step.angular;
            let velocity = Velocity {
                linear: step.velocity,
                angular: step.angular,
            };
            (step.rotation, velocity)
        }
    }

    #[test]
    fn with_no_strafe_angle_every_lean_keeps_its_bits() {
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        for seed in 0..40 {
            let mut run = Run::new(seed);
            let lean = MotorLean::default();
            let mut angular = [0.0; 3];
            let mut state = None;
            for tick in 0..60 {
                if tick == 30 {
                    // The second half brakes and turns the other way.
                    if let ThrustLinear::Axes { forward, .. } = &mut run.intent.linear {
                        *forward = -*forward;
                    }
                    if let ThrustTurn::Rates { yaw, .. } = &mut run.intent.turn {
                        *yaw = -*yaw;
                    }
                }
                let (rotation, velocity) = run.tick(&mut angular);
                let next = lean_step(
                    &lean,
                    &run.motor,
                    rotation,
                    &velocity,
                    state.as_ref(),
                    run.dt,
                );
                let [x, y, z] = next.velocity;
                for value in [next.roll_deg, next.pitch_deg, x, y, z] {
                    for byte in value.to_bits().to_le_bytes() {
                        hash = (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3);
                    }
                }
                state = Some(next);
            }
        }
        assert_eq!(hash, 0x573f_10a8_a193_1b25, "{hash:#018x}");
    }

    const STRAFE_DEG: f32 = 30.0;

    /// A lean that shows only the strafe part, with no smoothing: the roll is its target.
    fn strafe_only(strafe_deg: f32) -> MotorLean {
        MotorLean {
            turn_deg: 0.0,
            strafe_deg,
            accel_deg: 0.0,
            response: 1e9,
        }
    }

    fn strafing_motor(strafe_acceleration: f32) -> ThrustMotor {
        ThrustMotor {
            strafe_acceleration,
            ..ThrustMotor::default()
        }
    }

    /// The strafe roll of one tick from `from` to `to`, world velocities on a level motor.
    fn strafe_roll(motor: &ThrustMotor, strafe_deg: f32, from: [f32; 3], to: [f32; 3]) -> f32 {
        let state = MotorLeanState {
            velocity: from,
            ..MotorLeanState::default()
        };
        let velocity = Velocity {
            linear: to,
            angular: [0.0; 3],
        };
        let lean = strafe_only(strafe_deg);
        lean_step(&lean, motor, LEVEL, &velocity, Some(&state), DT).roll_deg
    }

    /// Drives `run` for `ticks` and hands each strafe roll to `seen`.
    fn strafe_rolls(mut run: Run, ticks: usize, mut seen: impl FnMut(usize, f32)) {
        let lean = strafe_only(STRAFE_DEG);
        let mut angular = [0.0; 3];
        let mut state = MotorLeanState {
            velocity: run.velocity,
            ..MotorLeanState::default()
        };
        for tick in 0..ticks {
            let (rotation, velocity) = run.tick(&mut angular);
            state = lean_step(&lean, &run.motor, rotation, &velocity, Some(&state), run.dt);
            seen(tick, state.roll_deg);
        }
    }

    fn set_sideways(run: &mut Run, sideways: f32) {
        if let ThrustLinear::Axes { right, .. } = &mut run.intent.linear {
            *right = sideways;
        }
    }

    #[test]
    fn a_turn_with_no_sideways_intent_leans_no_strafe() {
        let mut worst = (0.0_f32, 0, 0);
        for seed in 0..240 {
            let mut run = Run::new(seed);
            set_sideways(&mut run, 0.0);
            strafe_rolls(run, 120, |tick, roll| {
                if roll.abs() > worst.0 {
                    worst = (roll.abs(), seed, tick);
                }
            });
        }
        assert!(
            worst.0 <= 0.01 * STRAFE_DEG,
            "(degrees, seed, tick): {worst:?}"
        );
    }

    #[test]
    fn a_spring_speed_along_the_plane_normal_is_not_read_by_the_cap() {
        let spring = ThrustSpring {
            response: 30.0,
            max_offset: 5.0,
        };
        let motor = ThrustMotor {
            acceleration: 40.0,
            strafe_acceleration: 10.0,
            drag: 0.0,
            grip: 0.0,
            plane: Some(ThrustPlane {
                axes: Plane::Xz,
                at: 5.0,
                spring: Some(spring),
            }),
            ..ThrustMotor::default()
        };
        strafe_rolls(steady_turn(motor), 1, |_, roll| {
            assert!(roll.abs() <= 0.01 * STRAFE_DEG, "{roll}");
        });
    }

    /// `motor` at `max_speed` in a full left turn under forward thrust.
    fn steady_turn(motor: ThrustMotor) -> Run {
        Run {
            velocity: [0.0, 0.0, -motor.max_speed],
            motor,
            rotation: LEVEL,
            intent: ThrustIntent {
                linear: ThrustLinear::Axes {
                    forward: 1.0,
                    right: 0.0,
                    up: 0.0,
                },
                turn: ThrustTurn::Rates {
                    pitch: 0.0,
                    yaw: 1.0,
                    roll: 0.0,
                },
            },
            dt: DT,
        }
    }

    /// A full turn at `max_speed` under forward thrust.
    fn leans_no_strafe_in_a_steady_turn(grip: f32) {
        let run = steady_turn(ThrustMotor {
            acceleration: 40.0,
            strafe_acceleration: 10.0,
            grip,
            ..ThrustMotor::default()
        });
        strafe_rolls(run, 120, |tick, roll| {
            assert!(roll.abs() <= 0.01 * STRAFE_DEG, "tick {tick}: {roll}");
        });
    }

    #[test]
    fn a_steady_turn_of_a_drifting_body_leans_no_strafe() {
        leans_no_strafe_in_a_steady_turn(0.0);
    }

    #[test]
    fn a_steady_turn_of_a_gripping_body_leans_no_strafe() {
        leans_no_strafe_in_a_steady_turn(8.0);
    }

    #[test]
    fn a_strafe_never_leans_the_wrong_way_or_past_its_intent() {
        for seed in 0..240 {
            let run = Run::new(seed);
            let ThrustLinear::Axes { right, .. } = run.intent.linear else {
                panic!("an axes intent");
            };
            strafe_rolls(run, 120, |tick, roll| {
                // A push to the right is a negative roll.
                let along = -roll * right.signum();
                assert!(
                    along >= 0.0 && along <= (right.abs() + 0.01) * STRAFE_DEG,
                    "seed {seed} tick {tick}: roll {roll} for intent {right}"
                );
            });
        }
    }

    #[test]
    fn a_turn_does_not_change_the_lean_of_a_strafe_from_rest() {
        for seed in 0..240 {
            let lean_of = |turning: f32| {
                let mut run = Run::new(seed);
                run.motor.grip = 0.0;
                run.motor.max_speed = 1000.0;
                run.velocity = [0.0; 3];
                if let ThrustTurn::Rates { pitch, yaw, roll } = &mut run.intent.turn {
                    (*pitch, *yaw, *roll) = (*pitch * turning, *yaw * turning, *roll * turning);
                }
                let mut first = 0.0;
                strafe_rolls(run, 1, |_, roll| first = roll);
                first
            };
            let straight = lean_of(0.0);
            assert!(straight != 0.0, "seed {seed}");
            for turning in [1.0, -1.0] {
                let turned = lean_of(turning);
                assert!(
                    (turned - straight).abs() <= 0.1 * straight.abs(),
                    "seed {seed}: {turned} against {straight}"
                );
            }
        }
    }

    #[test]
    fn a_push_rolls_into_it_and_a_negative_angle_away() {
        let motor = strafing_motor(10.0);
        let (right, left) = ([0.1, 0.0, 0.0], [-0.1, 0.0, 0.0]);
        assert!(strafe_roll(&motor, STRAFE_DEG, [0.0; 3], right) < 0.0);
        assert!(strafe_roll(&motor, STRAFE_DEG, [0.0; 3], left) > 0.0);
        assert!(strafe_roll(&motor, -STRAFE_DEG, [0.0; 3], right) > 0.0);
        assert!(strafe_roll(&motor, -STRAFE_DEG, [0.0; 3], left) < 0.0);
    }

    #[test]
    fn a_motor_that_cannot_strafe_leans_no_strafe() {
        let motor = strafing_motor(0.0);
        let roll = strafe_roll(&motor, STRAFE_DEG, [0.0; 3], [0.1, 0.0, 0.0]);
        assert_eq!(roll, 0.0);
    }

    #[test]
    fn a_skipped_move_while_sliding_leans_no_strafe() {
        let motor = ThrustMotor {
            grip: 8.0,
            ..strafing_motor(10.0)
        };
        let slide = [5.0, 0.0, 0.0];
        assert_eq!(strafe_roll(&motor, STRAFE_DEG, slide, slide), 0.0);
    }

    #[test]
    fn a_body_stopped_dead_leans_no_strafe() {
        let motor = strafing_motor(10.0);
        let roll = strafe_roll(&motor, STRAFE_DEG, [5.0, 0.0, 0.0], [0.0; 3]);
        assert_eq!(roll, 0.0);
    }

    #[test]
    fn a_full_turn_and_a_full_strafe_together_stop_at_a_quarter_roll() {
        let lean = MotorLean {
            turn_deg: 90.0,
            strafe_deg: -90.0,
            ..strafe_only(0.0)
        };
        for side in [1.0, -1.0] {
            // A left turn with a push to the right, and the mirror of it.
            let state = MotorLeanState::default();
            let velocity = Velocity {
                linear: [side * 5.0, 0.0, 0.0],
                ..velocity(side, 0.0)
            };
            let roll = lean_step(
                &lean,
                &strafing_motor(10.0),
                LEVEL,
                &velocity,
                Some(&state),
                DT,
            )
            .roll_deg;
            assert_eq!(roll, side * 90.0);
        }
    }

    #[test]
    fn without_a_strafe_angle_a_level_target_keeps_its_sign() {
        let lean = MotorLean {
            turn_deg: -25.0,
            ..MotorLean::default()
        };
        let rest = MotorLeanState::default();
        let pushed = Velocity {
            linear: [-0.1, 0.0, 0.0],
            angular: [0.0; 3],
        };
        let state = lean_step(
            &lean,
            &strafing_motor(10.0),
            LEVEL,
            &pushed,
            Some(&rest),
            DT,
        );
        assert_eq!(state.roll_deg.to_bits(), (-0.0_f32).to_bits());
    }

    #[test]
    fn the_strafe_angle_is_written_only_when_set() {
        let written = |lean: MotorLean| serde_json::to_value(lean).unwrap();
        assert!(written(MotorLean::default()).get("strafe_deg").is_none());
        let strafing = MotorLean {
            strafe_deg: 20.0,
            ..MotorLean::default()
        };
        assert_eq!(written(strafing)["strafe_deg"], json!(20.0));
    }
}
