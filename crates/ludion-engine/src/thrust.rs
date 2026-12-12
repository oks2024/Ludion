//! The thrust motor on the engine's [`Transform`]: `ludion_physics::move_thrust` bound to the pose
//! component, which is what a game calls.

use ludion_core::ids::EntityId;
use ludion_ecs::World;
use ludion_physics::{ThrustError, ThrustIntent, ThrustReport};

use crate::components::Transform;

/// Moves `entity`'s thrust motor one tick under `intent`; see [`ludion_physics::move_thrust`] for
/// the integration, the axes, the check order and the call-ordering rule (call it once per tick from
/// a system registered before the physics systems).
///
/// ```no_run
/// # use ludion_core::ids::EntityId;
/// # use ludion_engine::move_thrust;
/// # use ludion_physics::{ThrustIntent, ThrustLinear};
/// # use ludion_ecs::{SystemCtx, World};
/// fn cruise(world: &mut World, _ctx: &SystemCtx, body: EntityId) {
///     let intent = ThrustIntent {
///         linear: ThrustLinear::Axes { forward: 1.0, right: 0.0, up: 0.0 },
///         ..ThrustIntent::default()
///     };
///     let _ = move_thrust(world, body, intent);
/// }
/// ```
pub fn move_thrust(
    world: &mut World,
    entity: EntityId,
    intent: ThrustIntent,
) -> Result<ThrustReport, ThrustError> {
    ludion_physics::move_thrust::<Transform>(world, entity, intent)
}
