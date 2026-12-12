//! [`ThrustReport`] and [`ThrustError`]: what one `move_thrust` call did, or why it did nothing.

use std::fmt;

use ludion_core::ids::EntityId;

use crate::surface_tag::SurfaceId;

/// What one [`move_thrust`](crate::move_thrust) call did.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ThrustReport {
    /// The linear velocity after the tick, in world m/s.
    pub velocity: [f32; 3],
    /// The angular velocity after the tick, in world rad/s.
    pub angular_velocity: [f32; 3],
    /// The length of `velocity`, in m/s.
    pub speed: f32,
    /// The translation change the call wrote, in metres.
    pub moved: [f32; 3],
    /// Every obstacle the tick pushed from or met, depenetration first and then in the order of
    /// travel: one per entity and plane, the largest impact kept.
    pub contacts: Vec<ThrustContact>,
    /// The body overlaps an obstacle by more than the skin and no pose within reach is clear. Its
    /// pose is kept, and it can thrust out but not in.
    pub stuck: bool,
    /// A turn was undone because the body would have overlapped an obstacle at its end pose; the
    /// rotation is kept and the angular velocity is zero.
    pub turn_blocked: bool,
}

/// One obstacle a [`move_thrust`](crate::move_thrust) call met.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ThrustContact {
    /// The obstacle.
    pub entity: EntityId,
    /// The world point on the obstacle's surface.
    pub point: [f32; 3],
    /// The surface normal, pointing out of the obstacle.
    pub normal: [f32; 3],
    /// The closing speed along `normal` before the response, in m/s (`>= 0`).
    pub impact_speed: f32,
    /// The obstacle's surface tag.
    pub surface: Option<SurfaceId>,
}

/// Why a [`move_thrust`](crate::move_thrust) call wrote nothing.
#[derive(Clone, Debug, PartialEq)]
pub enum ThrustError {
    /// The entity has no `ThrustMotor`.
    NoMotor(EntityId),
    /// The entity has no pose component of the type the call names.
    NoPose(EntityId),
    /// The entity has a `Parent`; the motor writes a world pose, so it must be a root.
    Parented(EntityId),
    /// The entity has no usable collider.
    NoCollider {
        /// The entity.
        entity: EntityId,
        /// What is wrong with it.
        reason: &'static str,
    },
    /// A motor field is out of range (`L1790` at document time).
    InvalidMotor {
        /// The entity carrying the motor.
        entity: EntityId,
        /// The field and the range it broke.
        reason: String,
    },
    /// The intent, the `Velocity` or the pose has a NaN or infinite component.
    NonFinite {
        /// The entity.
        entity: EntityId,
        /// Which input.
        what: &'static str,
    },
    /// No physics world exists yet, which is the case on a world's first tick.
    NoPhysicsWorld,
    /// The entity already moved this tick.
    AlreadyMoved(EntityId),
}

impl fmt::Display for ThrustError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ThrustError::NoMotor(entity) => {
                write!(f, "{entity:?} has no ThrustMotor; add one to move it")
            }
            ThrustError::NoPose(entity) => write!(
                f,
                "{entity:?} has no pose component of the type passed to move_thrust"
            ),
            ThrustError::Parented(entity) => write!(
                f,
                "{entity:?} has a Parent; a thrust motor writes a world pose, so remove the Parent"
            ),
            ThrustError::NoCollider { entity, reason } => write!(
                f,
                "{entity:?} {reason}; give it a non-sensor kinematic sphere, box, capsule, cylinder, convex or compound Collider and no CharacterMotor"
            ),
            ThrustError::InvalidMotor { entity, reason } => write!(
                f,
                "{entity:?} has an invalid ThrustMotor: {reason}; bring the field into range"
            ),
            ThrustError::NonFinite { entity, what } => write!(
                f,
                "{entity:?}: the {what} has a NaN or infinite component; pass finite numbers"
            ),
            ThrustError::NoPhysicsWorld => write!(
                f,
                "the physics world does not exist yet (it is created by the first write pass); \
                 call move_thrust from the second tick on"
            ),
            ThrustError::AlreadyMoved(entity) => write!(
                f,
                "{entity:?} already moved this tick; call move_thrust once per body per tick"
            ),
        }
    }
}

impl std::error::Error for ThrustError {}
