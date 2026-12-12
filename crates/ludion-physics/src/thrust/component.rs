//! [`ThrustMotor`] and the per-tick [`ThrustIntent`] a game feeds it.

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_ecs::SemanticValidate;
use ludion_spatial::Plane;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Tunables of a body that moves by thrust, drag and turn rate, with no ground contact needed.
/// `move_thrust` integrates them each tick; the entity must be a root, carry a
/// kinematic, non-sensor [`Collider`](ludion_spatial::Collider), and have no `CharacterMotor`.
///
/// Axes: forward is local `-Z`, right `+X`, up `+Y`. The velocity is the entity's
/// [`Velocity`](ludion_spatial::Velocity), so a game launches or knocks the body back by writing it.
///
/// ```yaml
/// components:
///   ThrustMotor:
///     max_speed: 30.0
///     acceleration: 40.0
///     drag: 0.4
///     turn_rate_deg: 180.0
///     plane: { axes: xz, at: 0.0 }
/// ```
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct ThrustMotor {
    /// The speed cap, in m/s (default `20`; finite, `>= 0`). A speed above it (a lowered cap, a
    /// knockback) bleeds off instead of snapping.
    pub max_speed: f32,
    /// The thrust along local `-Z` (forward) and `+Z` (reverse) at full intent, in m/s² (default
    /// `20`; finite, `>= 0`).
    pub acceleration: f32,
    /// The thrust along local `X` at full intent, in m/s² (default `0`: no sidestep; finite, `>= 0`).
    pub strafe_acceleration: f32,
    /// The thrust along local `Y` at full intent, in m/s² (default `0`; finite, `>= 0`).
    pub lift_acceleration: f32,
    /// How fast the velocity decays along every axis, in 1/s (default `0.5`; finite, `>= 0`).
    pub drag: f32,
    /// The extra decay of the sideways and vertical velocity, in 1/s: higher values make the
    /// velocity follow the nose, `0` lets the body drift (default `2`; finite, `>= 0`).
    pub grip: f32,
    /// The turn rate at full intent, in degrees per second (default `120`; finite, `>= 0`).
    pub turn_rate_deg: f32,
    /// How fast the turn rate builds, in degrees per second squared; `None` reaches the rate at once
    /// (default `None`; otherwise finite, `> 0`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn_acceleration_deg: Option<f32>,
    /// Confines the body to a plane; `None` is free 3D.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plane: Option<ThrustPlane>,
    /// What the body does on meeting an obstacle (default `slide`).
    #[serde(skip_serializing_if = "is_default_collision")]
    pub collision: ThrustCollision,
    /// The gap kept to obstacles, in metres (default `0.01`; finite, `> 0`). Keep it at `0.01` or
    /// more when the world reaches 50 km: there a position rounds by up to 3.4 mm, and a smaller
    /// skin can fall under the half skin at which depenetration starts and jitter.
    #[serde(skip_serializing_if = "is_default_skin")]
    pub skin_width: f32,
}

/// What `move_thrust` carries from one tick to the next. Engine-written; it rides the world hash
/// and the snapshot.
///
/// `remainder` is the part of the last move that a position too coarse to hold it dropped. Far
/// from the origin an `f32` metre has coarse steps (3.9 mm at 50 km), so a slow body's per-tick move
/// would round to nothing or to a whole step; adding the remainder back keeps its mean speed.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct ThrustMotorState {
    /// The move owed to the body, in metres, world space; less than one position step per axis.
    #[serde(skip_serializing_if = "is_zero_vec")]
    pub remainder: [f32; 3],
}

fn is_zero_vec(value: &[f32; 3]) -> bool {
    *value == [0.0; 3]
}

/// What a [`ThrustMotor`] body does when its motion meets an obstacle.
///
/// ```yaml
/// collision: stop
/// ```
/// ```yaml
/// collision: { bounce: { restitution: 0.5 } }
/// ```
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Default)]
#[serde(rename_all = "snake_case")]
pub enum ThrustCollision {
    /// Keep the motion along the obstacle's surface and lose the part into it.
    #[default]
    Slide,
    /// Lose all motion at the first contact of the tick.
    Stop,
    /// Return the part of the speed into the obstacle, scaled by `restitution`.
    Bounce {
        /// The share of the closing speed given back (`0..=1`).
        restitution: f32,
    },
}

/// The default `skin_width`, in metres.
pub(crate) const DEFAULT_SKIN: f32 = 0.01;

fn is_default_collision(collision: &ThrustCollision) -> bool {
    *collision == ThrustCollision::Slide
}

fn is_default_skin(skin: &f32) -> bool {
    *skin == DEFAULT_SKIN
}

impl Default for ThrustMotor {
    fn default() -> Self {
        ThrustMotor {
            max_speed: 20.0,
            acceleration: 20.0,
            strafe_acceleration: 0.0,
            lift_acceleration: 0.0,
            drag: 0.5,
            grip: 2.0,
            turn_rate_deg: 120.0,
            turn_acceleration_deg: None,
            plane: None,
            collision: ThrustCollision::Slide,
            skin_width: DEFAULT_SKIN,
        }
    }
}

/// The plane a [`ThrustMotor`] moves in: the body turns only about its normal and ignores pitch and
/// roll. Without a `spring` it is locked to `at` on that normal and ignores lift too.
///
/// ```yaml
/// plane: { axes: xy, at: 0.0 }
/// ```
///
/// With a `spring` the body may leave `at` along the normal, through lift thrust, a written velocity
/// or a contact, and returns to it; see [`ThrustSpring`].
///
/// ```yaml
/// plane: { axes: xz, at: 0.0, spring: { response: 4.0, max_offset: 1.0 } }
/// ```
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq)]
pub struct ThrustPlane {
    /// The plane the body moves in.
    pub axes: Plane,
    /// The world coordinate along the plane's normal the body is held at (default `0`; finite).
    #[serde(default)]
    pub at: f32,
    /// Lets the body leave `at` along the normal and brings it back; `None` is the hard lock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spring: Option<ThrustSpring>,
}

/// A critically damped return to a [`ThrustPlane`]'s `at`, integrated by implicit Euler so it is
/// stable at any `dt` and does not overshoot from rest.
///
/// With `x` the offset from `at` along the plane's normal, `v` the speed along it, `w = response`,
/// `h = w * dt` and `a` the lift acceleration, a tick gives
/// `v' = (v / (1 + h) + (a * dt - w * h * x) / (1 + h)) / (1 + h)` and moves the body by `v' * dt`.
///
/// - **Lag.** The damping is against the world, not against the speed of `at`: an `at` moving at
///   `s` m/s is trailed by about `2 * s / response` metres.
/// - **Lift.** Held, it settles `lift_acceleration / response²` metres off `at`, at most
///   `max_offset`.
///
/// ```yaml
/// spring: { response: 4.0, max_offset: 1.0 }
/// ```
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq)]
#[serde(default)]
pub struct ThrustSpring {
    /// How fast the body returns, in 1/s (default `4`; finite, `> 0`).
    pub response: f32,
    /// How far the body may be from `at`, in metres, either way (default `1`; finite, `> 0`). Only
    /// an obstacle may hold or push it farther.
    pub max_offset: f32,
}

impl Default for ThrustSpring {
    fn default() -> Self {
        ThrustSpring {
            response: 4.0,
            max_offset: 1.0,
        }
    }
}

/// What a game asks of a [`ThrustMotor`] for one tick. The default coasts and holds the heading.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct ThrustIntent {
    /// The translation request.
    pub linear: ThrustLinear,
    /// The rotation request.
    pub turn: ThrustTurn,
}

/// The translation half of a [`ThrustIntent`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ThrustLinear {
    /// Thrust per local axis, each clamped to `-1..=1`: `forward` along `-Z`, `right` along `+X`,
    /// `up` along `+Y`. In a plane `up` is ignored, unless the [`ThrustPlane`] has a spring:
    /// then it is lift along the plane's normal.
    Axes {
        /// Forward (positive) or reverse (negative) thrust.
        forward: f32,
        /// Thrust toward the body's right (positive) or left.
        right: f32,
        /// Thrust toward the body's up (positive) or down.
        up: f32,
    },
    /// A world-space velocity to reach and hold. Each local axis moves toward it by as much as its
    /// thrust allows; an axis with no thrust (`strafe_acceleration` of `0`) cannot reach it. In a
    /// plane its part along the normal is ignored, spring or not.
    Velocity([f32; 3]),
}

impl Default for ThrustLinear {
    fn default() -> Self {
        ThrustLinear::Axes {
            forward: 0.0,
            right: 0.0,
            up: 0.0,
        }
    }
}

/// The rotation half of a [`ThrustIntent`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ThrustTurn {
    /// Turn about the body's local axes at a fraction of the turn rate. A vector longer than 1 is
    /// shortened to 1. Positive `pitch` is nose up, positive `yaw` nose left, positive `roll` left
    /// side down.
    Rates {
        /// Nose up (positive) or down.
        pitch: f32,
        /// Nose left (positive) or right.
        yaw: f32,
        /// Left side down (positive) or up.
        roll: f32,
    },
    /// Turn the nose to a world direction, the shortest way and without overshoot. With `up`, the
    /// body also rolls until its up matches `up` projected off `direction`. A zero-length
    /// `direction` holds the heading.
    Face {
        /// The world direction to point the nose along.
        direction: [f32; 3],
        /// The world direction the body's up should lean toward, if any.
        up: Option<[f32; 3]>,
    },
}

impl Default for ThrustTurn {
    fn default() -> Self {
        ThrustTurn::Rates {
            pitch: 0.0,
            yaw: 0.0,
            roll: 0.0,
        }
    }
}

/// The first out-of-range field of `motor` as `(pointer, reason)`.
pub(crate) fn check(motor: &ThrustMotor) -> Result<(), (&'static str, String)> {
    let non_negative = |value: f32| value.is_finite() && value >= 0.0;
    let fields = [
        ("/max_speed", "max_speed", motor.max_speed),
        ("/acceleration", "acceleration", motor.acceleration),
        (
            "/strafe_acceleration",
            "strafe_acceleration",
            motor.strafe_acceleration,
        ),
        (
            "/lift_acceleration",
            "lift_acceleration",
            motor.lift_acceleration,
        ),
        ("/drag", "drag", motor.drag),
        ("/grip", "grip", motor.grip),
        ("/turn_rate_deg", "turn_rate_deg", motor.turn_rate_deg),
    ];
    for (pointer, name, value) in fields {
        if !non_negative(value) {
            return Err((
                pointer,
                format!("`{name}` is {value}; it must be finite and >= 0"),
            ));
        }
    }
    if let Some(value) = motor.turn_acceleration_deg
        && !(value.is_finite() && value > 0.0)
    {
        return Err((
            "/turn_acceleration_deg",
            format!(
                "`turn_acceleration_deg` is {value}; it must be finite and > 0 (leave it out to reach the turn rate at once)"
            ),
        ));
    }
    if let Some(plane) = &motor.plane
        && !plane.at.is_finite()
    {
        return Err((
            "/plane/at",
            format!("`plane.at` is {}; it must be finite", plane.at),
        ));
    }
    if let Some(spring) = motor.plane.and_then(|plane| plane.spring) {
        for (pointer, name, value) in [
            (
                "/plane/spring/response",
                "plane.spring.response",
                spring.response,
            ),
            (
                "/plane/spring/max_offset",
                "plane.spring.max_offset",
                spring.max_offset,
            ),
        ] {
            if !(value.is_finite() && value > 0.0) {
                return Err((
                    pointer,
                    format!("`{name}` is {value}; it must be finite and > 0"),
                ));
            }
        }
    }
    if !(motor.skin_width.is_finite() && motor.skin_width > 0.0) {
        return Err((
            "/skin_width",
            format!(
                "`skin_width` is {}; it must be finite and > 0",
                motor.skin_width
            ),
        ));
    }
    if let ThrustCollision::Bounce { restitution } = motor.collision
        && !(0.0..=1.0).contains(&restitution)
    {
        return Err((
            "/collision/bounce/restitution",
            format!("`restitution` is {restitution}; it must be within 0..=1"),
        ));
    }
    Ok(())
}

impl SemanticValidate for ThrustMotor {
    /// Rejects the first out-of-range field (`L1790`) at its pointer: speeds, accelerations, drag,
    /// grip and `turn_rate_deg` finite and non-negative, `turn_acceleration_deg` and `skin_width`
    /// finite and positive, `plane.at` finite, a `plane.spring`'s `response` and `max_offset` finite and
    /// positive, a bounce's `restitution` within `0..=1`. A value that does not deserialize is left to
    /// the schema.
    fn validate_semantics(value: &Value) -> Vec<Diagnostic> {
        let Ok(motor) = serde_json::from_value::<ThrustMotor>(value.clone()) else {
            return Vec::new();
        };
        match check(&motor) {
            Ok(()) => Vec::new(),
            Err((pointer, reason)) => vec![motor_invalid(&reason, pointer)],
        }
    }
}

/// An `L1790` diagnostic at `pointer`.
pub(crate) fn motor_invalid(reason: &str, pointer: &str) -> Diagnostic {
    Diagnostic::new(code::THRUST_MOTOR_INVALID, reason.to_string())
        .with_path(pointer.to_string())
        .with_help(
            "keep every speed, acceleration, drag, grip and turn rate finite and >= 0, \
             `turn_acceleration_deg`, `skin_width`, `plane.spring.response` and \
             `plane.spring.max_offset` finite and > 0, `plane.at` finite and a bounce's \
             `restitution` within 0..=1",
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn defaults_validate_clean() {
        assert!(ThrustMotor::validate_semantics(&json!({})).is_empty());
        assert!(check(&ThrustMotor::default()).is_ok());
    }

    #[test]
    fn each_bad_field_is_refused_at_its_pointer() {
        for (value, pointer) in [
            (json!({ "max_speed": -1.0 }), "/max_speed"),
            (json!({ "drag": -0.5 }), "/drag"),
            (json!({ "turn_rate_deg": -3.0 }), "/turn_rate_deg"),
            (
                json!({ "turn_acceleration_deg": 0.0 }),
                "/turn_acceleration_deg",
            ),
            (json!({ "skin_width": 0.0 }), "/skin_width"),
            (
                json!({ "collision": { "bounce": { "restitution": 1.5 } } }),
                "/collision/bounce/restitution",
            ),
        ] {
            let found: Vec<_> = ThrustMotor::validate_semantics(&value)
                .into_iter()
                .map(|d| (d.code.as_str().to_string(), d.path))
                .collect();
            assert_eq!(
                found,
                vec![("L1790".to_string(), Some(pointer.to_string()))]
            );
        }
    }

    #[test]
    fn a_non_finite_plane_height_is_refused() {
        let motor = ThrustMotor {
            plane: Some(ThrustPlane {
                axes: Plane::Xy,
                at: f32::NAN,
                spring: None,
            }),
            ..ThrustMotor::default()
        };
        assert_eq!(check(&motor).unwrap_err().0, "/plane/at");
    }

    #[test]
    fn omitted_options_stay_out_of_the_saved_text() {
        let text = serde_json::to_value(ThrustMotor::default()).unwrap();
        assert!(text.get("plane").is_none() && text.get("turn_acceleration_deg").is_none());
        assert!(text.get("collision").is_none() && text.get("skin_width").is_none());
    }
}
