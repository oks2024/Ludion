//! The engine's `motor_lean` system: writes the local rotation of each [`MotorLean`] pivot from the
//! [`ThrustMotor`] on its direct parent.
//!
//! It runs just before the physics systems: after every game system, so it sees this tick's
//! `move_thrust`, and before the solver reads child poses, so a child collider leans with the mesh.
//! The lean is stored state, so sim reads, the picture and snapshots agree. A world with no
//! `MotorLean` is untouched.

use ludion_core::codes::code;
use ludion_core::ids::EntityId;
use ludion_ecs::{Parent, Schedule, SystemCtx, World, is_presentation};
use ludion_physics::{
    MotorLean, MotorLeanState, PhysicsPose, PhysicsWorld, ThrustMotor, lean_step, motor_lean_fault,
};
use ludion_spatial::Velocity;
use serde_json::Value;

use crate::components::Transform;

pub(crate) const SYSTEM_NAME: &str = "motor_lean";

/// Adds [`motor_lean`] to `schedule`; called immediately before the physics triple.
pub(crate) fn install(schedule: &mut Schedule) {
    schedule.add_system(SYSTEM_NAME, motor_lean);
}

/// The system's `engine.describe` entry, with no call site to attribute; the caller sets its `order`.
pub(crate) fn describe_entry() -> Value {
    serde_json::json!({
        "name": SYSTEM_NAME,
        "order": 0,
        "fn_path": "ludion_engine::motor_lean",
        "registered_at": Value::Null,
        "queries": [{
            "components": [
                {"name": "MotorLean", "access": "read"},
                {"name": "Parent", "access": "read"},
                {"name": "ThrustMotor", "access": "read"},
                {"name": "Velocity", "access": "read"},
                {"name": "MotorLeanState", "access": "write"},
                {"name": "Transform", "access": "write"},
            ],
        }],
    })
}

/// The pivot's next state, or `None` when its parent cannot lean it.
fn plan_write(world: &World, pivot: EntityId, dt: f32) -> Option<MotorLeanState> {
    let lean = world.get::<MotorLean>(pivot).ok().flatten()?;
    let parent = world.get::<Parent>(pivot).ok().flatten()?.0;
    if motor_lean_fault(lean).is_some() || !world.is_alive(parent) {
        return None;
    }
    let motor = world.get::<ThrustMotor>(parent).ok().flatten()?;
    let pose = world.get::<Transform>(parent).ok().flatten()?;
    let velocity = world.get::<Velocity>(parent).ok().flatten()?;
    world.get::<Transform>(pivot).ok().flatten()?;
    let state = world.get::<MotorLeanState>(pivot).ok().flatten();
    Some(lean_step(
        lean,
        motor,
        pose.rotation_quat(),
        velocity,
        state,
        dt,
    ))
}

fn state_bits(state: &MotorLeanState) -> [u32; 5] {
    let [x, y, z] = state.velocity;
    [state.roll_deg, state.pitch_deg, x, y, z].map(f32::to_bits)
}

/// Leans every driven pivot one tick (the module docs have the rules). A held clock writes nothing.
pub(crate) fn motor_lean(world: &mut World, _ctx: &SystemCtx) {
    if world.component_count::<MotorLean>() == 0 {
        return;
    }
    let Some(physics) = world.resource::<PhysicsWorld>() else {
        return;
    };
    let dt = physics.gameplay_dt(world);
    if dt == 0.0 {
        return;
    }
    let pivots: Vec<EntityId> = world
        .query_ids::<(&MotorLean, &Parent)>()
        .map(|(id, _)| id)
        .collect();
    let writes: Vec<(EntityId, MotorLeanState)> = pivots
        .into_iter()
        .filter_map(|pivot| plan_write(world, pivot, dt).map(|state| (pivot, state)))
        .collect();
    for (pivot, state) in writes {
        let stored = world.get::<MotorLeanState>(pivot).ok().flatten();
        if stored.map(state_bits) != Some(state_bits(&state)) {
            let _ = world.insert(pivot, state);
        }
        let rotation = [state.pitch_deg, 0.0, state.roll_deg];
        let posed = world
            .get::<Transform>(pivot)
            .ok()
            .flatten()
            .is_some_and(|t| t.rotation.map(f32::to_bits) == rotation.map(f32::to_bits));
        if !posed && let Ok(Some(transform)) = world.get_mut::<Transform>(pivot) {
            transform.rotation = rotation;
        }
    }
}

/// Why nothing leans `pivot`, phrased to follow the entity: `None` when something does.
fn undriven(world: &World, pivot: EntityId) -> Option<&'static str> {
    if is_presentation(pivot) {
        return Some("is a presentation entity, which the sim cannot write");
    }
    let Some(parent) = world.get::<Parent>(pivot).ok().flatten() else {
        return Some("has no Parent; move the MotorLean to a child of the thrust motor");
    };
    if !world.is_alive(parent.0) || !world.has::<ThrustMotor>(parent.0) {
        return Some("is not a direct child of a ThrustMotor entity");
    }
    if !world.has::<Transform>(pivot) {
        return Some("has no Transform to write");
    }
    None
}

/// Reports, once per entity, a `MotorLean` with a field out of range (`L1794`) or one that nothing
/// leans (`L1795`). Returns at once in a world with no `MotorLean`.
pub(crate) fn report_undriven_leans(world: &mut World) {
    if world.component_count::<MotorLean>() == 0 {
        return;
    }
    let ids: Vec<EntityId> = world
        .query_ids::<(&MotorLean,)>()
        .map(|(id, _)| id)
        .collect();
    for id in ids {
        let key = crate::diagnostics::offender_key(world, id);
        let named = crate::scene_physics::entity_label(world, id);
        if !crate::diagnostics::is_latched(world, code::MOTOR_LEAN_INVALID, &key)
            && let Some(reason) = world
                .get::<MotorLean>(id)
                .ok()
                .flatten()
                .and_then(motor_lean_fault)
        {
            crate::diagnostics::report(
                world,
                code::MOTOR_LEAN_INVALID,
                key.clone(),
                format!("{named} has a motor lean field out of range: {reason}"),
            );
        }
        if !crate::diagnostics::is_latched(world, code::MOTOR_LEAN_UNDRIVEN, &key)
            && let Some(why) = undriven(world, id)
        {
            crate::diagnostics::report(
                world,
                code::MOTOR_LEAN_UNDRIVEN,
                key,
                format!("{named} has a motor lean but {why}"),
            );
        }
    }
}
