//! The thrust motor's maths: one tick of turn, thrust, drag and grip, with no `World`.
//!
//! Axes: forward is local `-Z`, right `+X`, up `+Y`. A tick runs in this order: turn; thrust, drag and
//! grip along the new local axes; the speed cap; `displacement = velocity * dt`. Turning first makes
//! thrust answer the new heading in the same tick.
//!
//! Each local axis integrates in closed form, exact at any `dt`:
//! `v' = v * exp(-k*dt) + a * (1 - exp(-k*dt)) / k` (`v + a*dt` when `k == 0`), with `k = drag` on
//! forward and `k = drag + grip` on right and up. The terminal speed under constant thrust is
//! `min(max_speed, a / k)`: forward `acceleration / drag`, sideways `strafe_acceleration / (drag + grip)`.

use core::f32::consts::{FRAC_PI_2, PI};

use ludion_core::math::{atan2, exp, exp_m1, quat_mul, quat_rotate, sin_cos, sqrt};
use ludion_spatial::Plane;

use super::component::{
    ThrustIntent, ThrustLinear, ThrustMotor, ThrustPlane, ThrustSpring, ThrustTurn,
};

const IDENTITY: [f32; 4] = [0.0, 0.0, 0.0, 1.0];
const FORWARD: [f32; 3] = [0.0, 0.0, -1.0];
const RIGHT: [f32; 3] = [1.0, 0.0, 0.0];
const UP: [f32; 3] = [0.0, 1.0, 0.0];
/// Below this the nose is taken to lie along a plane's normal and the heading comes from the up.
const NOSE_ON_NORMAL: f32 = 1e-3;
/// A rotation error with a quaternion `w` this close to zero is a half turn: its axis is kept as built,
/// so a body directly behind its goal turns left rather than whichever way rounding picks. A turn
/// angle is twice that `w`, so a planar turn treats an error within twice the band of a half turn
/// the same way.
const HALF_TURN_BAND: f32 = 1e-5;
/// A sprung body this close to `at`, in metres, and this slow along the normal, in m/s, with no
/// lift, comes to rest: the spring alone would creep toward `at` forever.
const SETTLE_OFFSET: f32 = 1e-4;
const SETTLE_SPEED: f32 = 1e-3;

/// One integrated tick.
#[derive(Clone, Copy, Debug)]
pub(super) struct Step {
    pub rotation: [f32; 4],
    pub velocity: [f32; 3],
    pub angular: [f32; 3],
    pub displacement: [f32; 3],
    /// What puts the body back on its plane's coordinate, or within a spring's limit: along the
    /// plane's normal, zero off a plane.
    pub snap: [f32; 3],
    /// The speed a spring gave this tick, along the normal; zero without one.
    pub pull: [f32; 3],
    /// A spring brought the body to rest on `at` this tick.
    pub settled: bool,
}

/// Integrates one tick of `dt > 0` seconds from a world `position`, `rotation`, `velocity` and
/// `angular` velocity under `intent`. `owed` is the move the position is too coarse to hold.
#[allow(clippy::too_many_arguments)]
pub(super) fn integrate(
    motor: &ThrustMotor,
    position: [f32; 3],
    rotation: [f32; 4],
    velocity: [f32; 3],
    angular: [f32; 3],
    intent: &ThrustIntent,
    dt: f32,
    owed: [f32; 3],
) -> Step {
    let original = rotation;
    let q = normalize_quat(rotation);
    let turn = Turn {
        rate: motor.turn_rate_deg.to_radians(),
        accel: motor.turn_acceleration_deg.map(f32::to_radians),
        dt,
    };
    let (turned, angular) = match &motor.plane {
        Some(plane) => turn_planar(plane.axes, q, angular, &intent.turn, &turn),
        None => turn_free(q, angular, &intent.turn, &turn),
    };
    // A body that is not turning keeps the caller's exact rotation bits, so coasting never re-rounds
    // the heading; only a pose off its plane is snapped onto it.
    let still = angular == [0.0; 3] && motor.plane.as_ref().is_none_or(|p| in_plane(p.axes, q));
    let rotation = if still { original } else { turned };
    let incoming = velocity;
    let (mut velocity, mut displacement) = translate(motor, rotation, velocity, intent, dt);
    let mut snap = [0.0; 3];
    let mut pull = [0.0; 3];
    let mut settled = false;
    if let Some(plane) = &motor.plane {
        if let Some(tune) = plane.spring {
            let lift = match intent.linear {
                ThrustLinear::Axes { up, .. } => up.clamp(-1.0, 1.0) * motor.lift_acceleration,
                ThrustLinear::Velocity(_) => 0.0,
            };
            let sprung = spring(plane, tune, position, owed, incoming, lift, dt);
            velocity = add(velocity, sprung.velocity);
            displacement = scale(velocity, dt);
            snap = sprung.snap;
            pull = sprung.pull;
            settled = sprung.settled;
        } else {
            let n = plane.axes.normal();
            snap = scale(n, plane.at - dot(position, n));
        }
    }
    Step {
        rotation,
        velocity,
        angular,
        displacement,
        snap,
        pull,
        settled,
    }
}

/// The part of one tick a [`ThrustSpring`] owns: everything along the plane's normal.
struct Sprung {
    velocity: [f32; 3],
    snap: [f32; 3],
    pull: [f32; 3],
    settled: bool,
}

/// One implicit Euler step of a critically damped spring toward the plane's `at`, from the normal
/// part of `velocity` under `lift` m/s².
fn spring(
    plane: &ThrustPlane,
    tune: ThrustSpring,
    position: [f32; 3],
    owed: [f32; 3],
    velocity: [f32; 3],
    lift: f32,
    dt: f32,
) -> Sprung {
    let n = plane.axes.normal();
    // With the owed move: far from the origin a position alone is a whole step off.
    let x0 = (dot(position, n) - plane.at) + dot(owed, n);
    let x = x0.clamp(-tune.max_offset, tune.max_offset);
    let v = dot(velocity, n);
    let w = tune.response;
    let h = w * dt;
    let keep = 1.0 + h;
    // Grouped so a huge `response` stays finite: `h / keep` is at most 1, `w / keep` at most `1 / dt`.
    let pull = x * (h / keep) * (w / keep);
    let mut next = (v / keep + lift * dt / keep) / keep - pull;
    let mut snap = scale(n, x - x0);
    let settled = lift == 0.0 && x0.abs() < SETTLE_OFFSET && v.abs() < SETTLE_SPEED;
    if settled {
        next = 0.0;
        snap = scale(n, -x0);
    }
    Sprung {
        velocity: scale(n, next),
        snap,
        pull: scale(n, pull),
        settled,
    }
}

#[derive(Clone, Copy)]
struct Turn {
    /// The turn rate, rad/s.
    rate: f32,
    /// The turn acceleration, rad/s²; `None` reaches the rate at once.
    accel: Option<f32>,
    dt: f32,
}

/// What one tick of approaching a goal rotation does.
enum Approach {
    /// The goal is reached this tick, at this angular velocity.
    Land([f32; 3]),
    /// Keep turning at this angular velocity.
    Move([f32; 3]),
}

fn turn_free(q: [f32; 4], angular: [f32; 3], turn: &ThrustTurn, t: &Turn) -> ([f32; 4], [f32; 3]) {
    let goal = match *turn {
        ThrustTurn::Rates { pitch, yaw, roll } => {
            let local = shorten([pitch, yaw, roll]);
            let desired = scale(quat_rotate(q, local), t.rate);
            return spin_to(q, rates_omega(angular, desired, t), t.dt);
        }
        ThrustTurn::Face { direction, up } => face_goal(q, direction, up),
    };
    let Some(goal) = goal else {
        return spin_to(q, rates_omega(angular, [0.0; 3], t), t.dt);
    };
    let (axis, theta) = rotation_error(goal, q);
    match approach(axis, theta, angular, t) {
        Approach::Land(omega) => (goal, omega),
        Approach::Move(omega) => spin_to(q, omega, t.dt),
    }
}

fn turn_planar(
    plane: Plane,
    q: [f32; 4],
    angular: [f32; 3],
    turn: &ThrustTurn,
    t: &Turn,
) -> ([f32; 4], [f32; 3]) {
    let n = plane.normal();
    let heading = heading_of(plane, q);
    let angular = scale(n, dot(angular, n));
    let (omega, landed_at) = match *turn {
        ThrustTurn::Rates { yaw, .. } => {
            let desired = scale(n, yaw.clamp(-1.0, 1.0) * t.rate);
            (rates_omega(angular, desired, t), None)
        }
        ThrustTurn::Face { direction, .. } => {
            let flat = sub(direction, scale(n, dot(direction, n)));
            if length(flat) < 1e-6 {
                (rates_omega(angular, [0.0; 3], t), None)
            } else {
                let goal = heading_angle(plane, flat);
                let mut delta = wrap(goal - heading);
                if delta < -(PI - 2.0 * HALF_TURN_BAND) {
                    delta += 2.0 * PI;
                }
                let axis = scale(n, if delta < 0.0 { -1.0 } else { 1.0 });
                match approach(axis, delta.abs(), angular, t) {
                    Approach::Land(omega) => (omega, Some(goal)),
                    Approach::Move(omega) => (omega, None),
                }
            }
        }
    };
    let heading = landed_at.unwrap_or(heading + dot(omega, n) * t.dt);
    (planar_rotation(plane, heading), scale(n, dot(omega, n)))
}

/// The angular velocity of a rates turn: the desired one at once, or moved toward by the turn
/// acceleration.
fn rates_omega(angular: [f32; 3], desired: [f32; 3], t: &Turn) -> [f32; 3] {
    match t.accel {
        None => desired,
        Some(accel) => move_toward(angular, desired, accel * t.dt),
    }
}

/// One tick of closing `theta` radians about `axis`. Without turn acceleration the rate is held and the
/// last step lands exactly. With it, the desired speed follows the discrete braking curve (braking by
/// `accel` each tick from it stops on the goal) and the angular velocity moves toward it by at most
/// `accel * dt`; the final tick can need up to 1.125 of that, so it lands when within 1.2.
fn approach(axis: [f32; 3], theta: f32, angular: [f32; 3], t: &Turn) -> Approach {
    let to_goal = scale(axis, theta / t.dt);
    match t.accel {
        None if theta <= t.rate * t.dt => Approach::Land(to_goal),
        None => Approach::Move(scale(axis, t.rate)),
        Some(accel) => {
            let step = accel * t.dt;
            if theta <= step * t.dt && length(sub(angular, to_goal)) <= 1.2 * step {
                return Approach::Land(to_goal);
            }
            let half = step / 2.0;
            let braking = -half + sqrt(half * half + 2.0 * accel * theta);
            let speed = t.rate.min(theta / t.dt).min(braking);
            Approach::Move(move_toward(angular, scale(axis, speed), step))
        }
    }
}

/// The goal rotation that points the nose along `direction` by the shortest arc and, with `up`, rolls
/// about it until the body's up leans toward `up`. `None` for a direction too short to mean anything.
fn face_goal(q: [f32; 4], direction: [f32; 3], up: Option<[f32; 3]>) -> Option<[f32; 4]> {
    let d = normalized(direction)?;
    let forward = quat_rotate(q, FORWARD);
    let cross_fd = cross(forward, d);
    let sine = length(cross_fd);
    let cosine = dot(forward, d);
    let arc = if sine < 1e-6 {
        if cosine > 0.0 {
            IDENTITY
        } else {
            axis_angle(quat_rotate(q, UP), PI)
        }
    } else {
        axis_angle(scale(cross_fd, 1.0 / sine), atan2(sine, cosine))
    };
    let aimed = quat_mul(arc, q);
    let goal = match up {
        Some(up) => {
            let flat = sub(up, scale(d, dot(up, d)));
            match normalized(flat) {
                Some(target) => {
                    let body_up = quat_rotate(aimed, UP);
                    let roll = atan2(dot(d, cross(body_up, target)), dot(body_up, target));
                    quat_mul(axis_angle(d, roll), aimed)
                }
                None => aimed,
            }
        }
        None => aimed,
    };
    Some(normalize_quat(goal))
}

/// The world-frame rotation from `q` to `goal` as `(axis, angle)`, the short way round.
fn rotation_error(goal: [f32; 4], q: [f32; 4]) -> ([f32; 3], f32) {
    let conjugate = [-q[0], -q[1], -q[2], q[3]];
    let mut e = quat_mul(goal, conjugate);
    if e[3] < -HALF_TURN_BAND {
        e = [-e[0], -e[1], -e[2], -e[3]];
    }
    let v = [e[0], e[1], e[2]];
    let sine = length(v);
    if sine < 1e-9 {
        return ([0.0; 3], 0.0);
    }
    (scale(v, 1.0 / sine), 2.0 * atan2(sine, e[3]))
}

/// `q` turned by `omega * dt` in the world frame, with `omega` returned alongside.
fn spin_to(q: [f32; 4], omega: [f32; 3], dt: f32) -> ([f32; 4], [f32; 3]) {
    let turned = scale(omega, dt);
    let angle = length(turned);
    if angle < 1e-12 {
        return (q, omega);
    }
    let rotated = quat_mul(axis_angle(scale(turned, 1.0 / angle), angle), q);
    (normalize_quat(rotated), omega)
}

/// Whether `q` already lies in `plane`: the nose along it and the up on its normal.
fn in_plane(plane: Plane, q: [f32; 4]) -> bool {
    let n = plane.normal();
    dot(quat_rotate(q, FORWARD), n).abs() <= 1e-5 && dot(quat_rotate(q, UP), n) >= 1.0 - 1e-5
}

/// A plane's heading angle: how far the nose has turned about the normal from the reference forward.
fn heading_of(plane: Plane, q: [f32; 4]) -> f32 {
    let n = plane.normal();
    let forward = quat_rotate(q, FORWARD);
    let flat = sub(forward, scale(n, dot(forward, n)));
    if length(flat) >= NOSE_ON_NORMAL {
        return heading_angle(plane, flat);
    }
    let up = quat_rotate(q, UP);
    let up_flat = sub(up, scale(n, dot(up, n)));
    let direction = if dot(forward, n) > 0.0 {
        scale(up_flat, -1.0)
    } else {
        up_flat
    };
    heading_angle(plane, direction)
}

/// The heading of an in-plane `direction`.
fn heading_angle(plane: Plane, direction: [f32; 3]) -> f32 {
    let n = plane.normal();
    let f0 = reference_forward(plane);
    atan2(dot(n, cross(f0, direction)), dot(f0, direction))
}

fn reference_forward(plane: Plane) -> [f32; 3] {
    match plane {
        Plane::Xz => FORWARD,
        Plane::Xy => UP,
    }
}

/// The orientation of heading `h` on `plane`: a turn about the normal over the plane's base pose.
fn planar_rotation(plane: Plane, heading: f32) -> [f32; 4] {
    let base = match plane {
        Plane::Xz => IDENTITY,
        Plane::Xy => axis_angle(RIGHT, FRAC_PI_2),
    };
    normalize_quat(quat_mul(axis_angle(plane.normal(), heading), base))
}

/// `angle` wrapped into `(-pi, pi]`.
fn wrap(angle: f32) -> f32 {
    let tau = 2.0 * PI;
    let mut wrapped = angle % tau;
    if wrapped > PI {
        wrapped -= tau;
    } else if wrapped <= -PI {
        wrapped += tau;
    }
    wrapped
}

/// Thrust, drag and grip along the body's new local axes, the speed cap, and the displacement.
fn translate(
    motor: &ThrustMotor,
    rotation: [f32; 4],
    velocity: [f32; 3],
    intent: &ThrustIntent,
    dt: f32,
) -> ([f32; 3], [f32; 3]) {
    let axes = [
        quat_rotate(rotation, FORWARD),
        quat_rotate(rotation, RIGHT),
        quat_rotate(rotation, UP),
    ];
    let normal = motor.plane.as_ref().map(|plane| plane.axes.normal());
    let flatten = |v: [f32; 3]| match normal {
        Some(n) => sub(v, scale(n, dot(v, n))),
        None => v,
    };
    let before = flatten(velocity);
    let thrust = [
        motor.acceleration,
        motor.strafe_acceleration,
        if normal.is_some() {
            0.0
        } else {
            motor.lift_acceleration
        },
    ];
    let decay = [motor.drag, motor.drag + motor.grip, motor.drag + motor.grip];
    let local = axes.map(|axis| dot(before, axis));
    let next: [f32; 3] = match intent.linear {
        ThrustLinear::Axes { forward, right, up } => {
            let throttle = [forward, right, up].map(|c| c.clamp(-1.0, 1.0));
            core::array::from_fn(|i| respond(local[i], throttle[i] * thrust[i], decay[i], dt))
        }
        ThrustLinear::Velocity(target) => {
            let target = flatten(target);
            core::array::from_fn(|i| {
                let want = dot(target, axes[i]);
                let low = respond(local[i], -thrust[i], decay[i], dt);
                let high = respond(local[i], thrust[i], decay[i], dt);
                want.max(low).min(high)
            })
        }
    };
    let mut after = flatten(add(
        add(scale(axes[0], next[0]), scale(axes[1], next[1])),
        scale(axes[2], next[2]),
    ));
    let strongest = thrust[0].max(thrust[1]).max(thrust[2]);
    let limit = motor.max_speed.max(length(before) - strongest * dt);
    let speed = length(after);
    if speed > limit {
        after = scale(after, limit / speed);
    }
    (after, scale(after, dt))
}

/// One axis of the closed-form response: `v` under constant thrust `a` and decay `k` for `dt`.
pub(super) fn respond(v: f32, a: f32, k: f32, dt: f32) -> f32 {
    if k == 0.0 {
        v + a * dt
    } else {
        v * exp(-k * dt) + a * (-exp_m1(-k * dt) / k)
    }
}

/// A turn-rate vector longer than 1 shortened to 1.
fn shorten(v: [f32; 3]) -> [f32; 3] {
    let len = length(v);
    if len > 1.0 { scale(v, 1.0 / len) } else { v }
}

fn move_toward(from: [f32; 3], to: [f32; 3], max_step: f32) -> [f32; 3] {
    let diff = sub(to, from);
    let distance = length(diff);
    if distance <= max_step {
        to
    } else {
        add(from, scale(diff, max_step / distance))
    }
}

fn axis_angle(axis: [f32; 3], angle: f32) -> [f32; 4] {
    let (sin, cos) = sin_cos(angle / 2.0);
    [axis[0] * sin, axis[1] * sin, axis[2] * sin, cos]
}

fn normalize_quat(q: [f32; 4]) -> [f32; 4] {
    let len = sqrt(q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]);
    if len > 0.0 && len.is_finite() {
        [q[0] / len, q[1] / len, q[2] / len, q[3] / len]
    } else {
        IDENTITY
    }
}

fn normalized(v: [f32; 3]) -> Option<[f32; 3]> {
    let len = length(v);
    (len > 1e-6 && len.is_finite()).then(|| scale(v, 1.0 / len))
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn length(v: [f32; 3]) -> f32 {
    sqrt(dot(v, v))
}

fn scale(v: [f32; 3], s: f32) -> [f32; 3] {
    [v[0] * s, v[1] * s, v[2] * s]
}

fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[cfg(test)]
mod tests {
    use super::*;

    const DT: f32 = 1.0 / 60.0;

    fn coast_step(
        motor: &ThrustMotor,
        q: [f32; 4],
        v: [f32; 3],
        intent: &ThrustIntent,
        dt: f32,
    ) -> Step {
        integrate(motor, [0.0; 3], q, v, [0.0; 3], intent, dt, [0.0; 3])
    }

    fn forward_thrust() -> ThrustIntent {
        ThrustIntent {
            linear: ThrustLinear::Axes {
                forward: 1.0,
                right: 0.0,
                up: 0.0,
            },
            ..ThrustIntent::default()
        }
    }

    #[test]
    fn thrust_terminal_speed_is_acceleration_over_drag() {
        let motor = ThrustMotor {
            max_speed: 1000.0,
            ..ThrustMotor::default()
        };
        let mut velocity = [0.0; 3];
        for _ in 0..3600 {
            velocity = coast_step(&motor, IDENTITY, velocity, &forward_thrust(), DT).velocity;
        }
        let expected = motor.acceleration / motor.drag;
        assert!((length(velocity) - expected).abs() < 1e-3, "{velocity:?}");
    }

    #[test]
    fn thrust_one_double_step_equals_two_single_steps() {
        let motor = ThrustMotor {
            max_speed: 1000.0,
            strafe_acceleration: 7.0,
            ..ThrustMotor::default()
        };
        let intent = ThrustIntent {
            linear: ThrustLinear::Axes {
                forward: 1.0,
                right: 0.5,
                up: 0.0,
            },
            ..ThrustIntent::default()
        };
        let start = [1.0, 0.0, -2.0];
        let once = coast_step(&motor, IDENTITY, start, &intent, 2.0 * DT).velocity;
        let first = coast_step(&motor, IDENTITY, start, &intent, DT).velocity;
        let twice = coast_step(&motor, IDENTITY, first, &intent, DT).velocity;
        for axis in 0..3 {
            assert!(
                (once[axis] - twice[axis]).abs() < 1e-4,
                "{once:?} {twice:?}"
            );
        }
    }

    #[test]
    fn thrust_facing_directly_behind_turns_left() {
        let motor = ThrustMotor::default();
        let intent = ThrustIntent {
            turn: ThrustTurn::Face {
                direction: [0.0, 0.0, 1.0],
                up: None,
            },
            ..ThrustIntent::default()
        };
        let step = coast_step(&motor, IDENTITY, [0.0; 3], &intent, DT);
        assert!(step.angular[1] > 0.0, "{:?}", step.angular);
    }

    #[test]
    fn thrust_an_xy_heading_keeps_forward_in_the_plane_and_up_on_z() {
        let motor = ThrustMotor {
            plane: Some(super::super::component::ThrustPlane {
                axes: Plane::Xy,
                at: 0.0,
                spring: None,
            }),
            ..ThrustMotor::default()
        };
        let intent = ThrustIntent {
            turn: ThrustTurn::Rates {
                pitch: 0.4,
                yaw: 1.0,
                roll: 0.4,
            },
            ..ThrustIntent::default()
        };
        let mut q = planar_rotation(Plane::Xy, 0.3);
        for _ in 0..30 {
            q = coast_step(&motor, q, [0.0; 3], &intent, DT).rotation;
        }
        let forward = quat_rotate(q, FORWARD);
        let up = quat_rotate(q, UP);
        assert!(forward[2].abs() < 1e-5, "{forward:?}");
        assert!((up[2] - 1.0).abs() < 1e-5, "{up:?}");
        let heading = heading_of(Plane::Xy, q);
        assert!((heading - (0.3 + 30.0 * DT * 120.0_f32.to_radians())).abs() < 1e-3);
    }
}
