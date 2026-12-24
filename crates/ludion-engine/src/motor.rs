//! The character motor on the engine's [`Transform`]: `ludion_physics::move_character` bound to
//! the pose component, which is what a game calls. The move wrappers and the ground probe draw
//! the `motor` debug category after each successful call.

use ludion_core::ids::EntityId;
use ludion_ecs::{Parent, World};
use ludion_physics::{
    CharacterMotor, CharacterMotorState, GroundProbe, MotorError, MoveConstraint, MoveReport,
    PhysicsPose, PostureReport, ResizeReport, ResumeReport, TurnReport, ground_probe_reach,
    motor_capsule_segment, motor_in_force,
};

pub use ludion_physics::{pending_push_displacement, push_character};

use crate::components::Transform;
use crate::debug_draw::debug_draw;
use crate::hierarchy::TransformHierarchy;

const CATEGORY: &str = "motor";
/// The capsule while the motor stands on walkable ground (linear RGBA).
pub const MOTOR_GROUNDED: [f32; 4] = [0.1, 0.9, 0.2, 1.0];
/// The capsule while the motor is in the air.
pub const MOTOR_AIRBORNE: [f32; 4] = [1.0, 0.5, 0.05, 1.0];
/// The capsule while the motor is crushed (`stuck`); wins over grounded and airborne.
pub const MOTOR_STUCK: [f32; 4] = [1.0, 0.05, 0.05, 1.0];
/// The ground's surface normal at the contact point.
pub const MOTOR_GROUND_NORMAL: [f32; 4] = [0.1, 0.9, 0.9, 1.0];
/// A wall's surface normal at the contact point.
pub const MOTOR_WALL: [f32; 4] = [0.9, 0.2, 0.9, 1.0];
/// The ceiling's contact cross and surface normal.
pub const MOTOR_CEILING: [f32; 4] = [1.0, 0.9, 0.1, 1.0];
/// The platform carry (translation plus surface displacement), from the feet.
pub const MOTOR_CARRY: [f32; 4] = [0.2, 0.3, 1.0, 1.0];
/// The ground probe: the line the snap looks along below the feet; `probe_character_ground` draws
/// its own, from the step height above the probed feet.
pub const MOTOR_PROBE: [f32; 4] = [0.8, 0.8, 0.8, 1.0];
/// Length of the drawn surface normals, in metres.
const NORMAL_LENGTH: f32 = 0.25;

/// The push displacement the capsule drawing adds; zero without a `DebugDraw` resource, where
/// nothing is drawn.
fn push_for_draw(world: &World, entity: EntityId) -> [f32; 3] {
    // Without a push nothing is due; asking the physics crate costs a motor more than this does.
    let pushed = world
        .get::<CharacterMotorState>(entity)
        .ok()
        .flatten()
        .is_some_and(|state| state.push != [0.0; 3]);
    if !pushed || world.resource::<crate::debug_draw::DebugDraw>().is_none() {
        return [0.0; 3];
    }
    pending_push_displacement(world, entity)
}

const CEILING_CROSS: f32 = 0.05;

/// Moves `entity`'s feet by `displacement` through the physics world; see
/// [`ludion_physics::move_character`] for the algorithm and the call-ordering rule (call it from
/// a system registered before the physics systems).
///
/// ```no_run
/// # use ludion_core::ids::EntityId;
/// # use ludion_engine::move_character;
/// # use ludion_ecs::{SystemCtx, World};
/// fn walk(world: &mut World, _ctx: &SystemCtx, hero: EntityId) {
///     let _ = move_character(world, hero, [0.05, -0.2, 0.0]);
/// }
/// ```
///
/// An entity with an engaged (or still easing) `LaneConstraint` is held to its lane: horizontal
/// motion is projected onto the lane and a capped pull returns the feet to its centre line, eased by
/// the lane's `blend`; `MoveReport.lane` describes it. With no lane the call is the unconstrained
/// move, bit for bit. A lane call also draws the `lane` debug category: the path polyline (alpha is
/// the weight), the frame's anchor and axes, and an error-coloured line from the feet to the anchor.
///
/// After a successful call it draws the `motor` debug category: the capsule (green grounded, orange
/// airborne, red stuck), the ground, wall and ceiling contact normals, the platform carry and the
/// ground probe. The drawing is never hashed.
pub fn move_character(
    world: &mut World,
    entity: EntityId,
    displacement: [f32; 3],
) -> Result<MoveReport, MotorError> {
    if let Some(result) = crate::lane::move_on_lane(world, entity, displacement) {
        return result;
    }
    move_character_with(world, entity, displacement, None)
}

/// [`move_character`] with a [`MoveConstraint`] shaping every horizontal displacement and adding
/// its correction. The explicit constraint is the only one: a `LaneConstraint` on the entity is
/// ignored here.
pub fn move_character_with(
    world: &mut World,
    entity: EntityId,
    displacement: [f32; 3],
    constraint: Option<&mut dyn MoveConstraint>,
) -> Result<MoveReport, MotorError> {
    let was_grounded = world
        .get::<CharacterMotorState>(entity)
        .ok()
        .flatten()
        .is_some_and(|state| state.grounded);
    let pending = push_for_draw(world, entity);
    let report = ludion_physics::move_character_with::<Transform, TransformHierarchy>(
        world,
        entity,
        displacement,
        constraint,
    )?;
    draw(
        world,
        entity,
        was_grounded,
        add(displacement, pending),
        &report,
    );
    Ok(report)
}

/// Moves many motors in one call, their casts run in parallel; see
/// [`ludion_physics::move_characters`] for the carry rule (every support pose is the tick-start
/// pose, so a motor riding a motor is carried by its support's previous-tick motion), the serial
/// equivalence and the duplicate rule. `out[i]` is the result for `moves[i]`.
///
/// An entity whose `LaneConstraint` is gated active (a path and a non-zero `blend` or `engaged`,
/// even if the path fails to load) is not moved: its slot is [`MotorError::LaneInBatch`]; call [`move_character`] for it. Like
/// `move_character`, each moved motor draws the `motor` debug category, in slice order.
///
/// ```no_run
/// # use ludion_core::ids::EntityId;
/// # use ludion_engine::move_characters;
/// # use ludion_physics::MotorError;
/// # use ludion_ecs::{SystemCtx, World};
/// fn walk(world: &mut World, _ctx: &SystemCtx, ids: &[EntityId]) {
///     let moves: Vec<_> = ids.iter().map(|id| (*id, [0.05, -0.2, 0.0])).collect();
///     let mut out = vec![Err(MotorError::NoPhysicsWorld); moves.len()];
///     move_characters(world, &moves, &mut out);
/// }
/// ```
///
/// # Panics
/// Panics if `moves` and `out` differ in length.
pub fn move_characters(
    world: &mut World,
    moves: &[(EntityId, [f32; 3])],
    out: &mut [Result<MoveReport, MotorError>],
) {
    assert_eq!(
        moves.len(),
        out.len(),
        "move_characters: {} moves but {} output slots",
        moves.len(),
        out.len()
    );
    let grounded: Vec<bool> = moves
        .iter()
        .map(|(entity, _)| {
            world
                .get::<CharacterMotorState>(*entity)
                .ok()
                .flatten()
                .is_some_and(|state| state.grounded)
        })
        .collect();
    let mut index = Vec::with_capacity(moves.len());
    let mut sub = Vec::with_capacity(moves.len());
    for (i, &(entity, displacement)) in moves.iter().enumerate() {
        if crate::lane::lane_active(world, entity) {
            out[i] = Err(MotorError::LaneInBatch(entity));
        } else {
            index.push(i);
            sub.push((entity, displacement));
        }
    }
    let pending: Vec<[f32; 3]> = index
        .iter()
        .map(|&i| push_for_draw(world, moves[i].0))
        .collect();
    let mut results = vec![Err(MotorError::NoPhysicsWorld); sub.len()];
    ludion_physics::move_characters::<Transform, TransformHierarchy>(world, &sub, &mut results);
    for ((slot, result), pending) in index.into_iter().zip(results).zip(pending) {
        if let Ok(report) = &result {
            let (entity, displacement) = moves[slot];
            draw(
                world,
                entity,
                grounded[slot],
                add(displacement, pending),
                report,
            );
        }
        out[slot] = result;
    }
}

/// Sets the capsule height in force; see [`ludion_physics::resize_character`].
///
/// ```no_run
/// # use ludion_core::ids::EntityId;
/// # use ludion_engine::resize_character;
/// # use ludion_ecs::{SystemCtx, World};
/// fn crouch(world: &mut World, _ctx: &SystemCtx, hero: EntityId) {
///     let _ = resize_character(world, hero, 0.6);
/// }
/// ```
pub fn resize_character(
    world: &mut World,
    entity: EntityId,
    height: f32,
) -> Result<ResizeReport, MotorError> {
    ludion_physics::resize_character::<Transform>(world, entity, height)
}

/// Puts the motor in a named posture; see [`ludion_physics::set_character_posture`].
///
/// ```no_run
/// # use ludion_core::ids::EntityId;
/// # use ludion_engine::set_character_posture;
/// # use ludion_ecs::{SystemCtx, World};
/// fn stand(world: &mut World, _ctx: &SystemCtx, hero: EntityId) {
///     let _ = set_character_posture(world, hero, None);
/// }
/// ```
pub fn set_character_posture(
    world: &mut World,
    entity: EntityId,
    posture: Option<&str>,
) -> Result<PostureReport, MotorError> {
    ludion_physics::set_character_posture::<Transform>(world, entity, posture)
}

/// Turns the motor to face `yaw`, testing a lying body in 15-degree steps; see
/// [`ludion_physics::turn_character`].
///
/// ```no_run
/// # use ludion_core::ids::EntityId;
/// # use ludion_engine::turn_character;
/// # use ludion_ecs::{SystemCtx, World};
/// fn face_east(world: &mut World, _ctx: &SystemCtx, hero: EntityId) {
///     if let Ok(report) = turn_character(world, hero, -std::f32::consts::FRAC_PI_2) {
///         if report.blocked_by.is_some() { /* a wall is in the way of the prone body */ }
///     }
/// }
/// ```
pub fn turn_character(
    world: &mut World,
    entity: EntityId,
    yaw: f32,
) -> Result<TurnReport, MotorError> {
    ludion_physics::turn_character::<Transform>(world, entity, yaw)
}

/// Whether a capsule of `height` fits at the feet; see [`ludion_physics::fits_character`].
///
/// ```no_run
/// # use ludion_core::ids::EntityId;
/// # use ludion_engine::fits_character;
/// # use ludion_ecs::{SystemCtx, World};
/// fn can_stand(world: &mut World, _ctx: &SystemCtx, hero: EntityId) -> bool {
///     fits_character(world, hero, 0.9).unwrap_or(false)
/// }
/// ```
pub fn fits_character(world: &World, entity: EntityId, height: f32) -> Result<bool, MotorError> {
    ludion_physics::fits_character::<Transform>(world, entity, height)
}

/// The ground the motor would find with its feet at `feet`, without moving anything; see
/// [`ludion_physics::probe_character_ground`]. Draws the probe line in the `motor` category.
///
/// ```no_run
/// # use ludion_core::ids::EntityId;
/// # use ludion_engine::probe_character_ground;
/// # use ludion_ecs::{SystemCtx, World};
/// fn ledge_ahead(world: &mut World, _ctx: &SystemCtx, hero: EntityId) -> bool {
///     matches!(probe_character_ground(world, hero, [1.0, 0.0, 0.0]), Ok(None))
/// }
/// ```
pub fn probe_character_ground(
    world: &mut World,
    entity: EntityId,
    feet: [f32; 3],
) -> Result<Option<GroundProbe>, MotorError> {
    let probe = ludion_physics::probe_character_ground::<Transform>(world, entity, feet)?;
    if let Some(motor) = world.get::<CharacterMotor>(entity).ok().flatten().cloned() {
        let from = [feet[0], feet[1] + motor.step_height, feet[2]];
        let reach = ground_probe_reach(&motor, true, [0.0; 3]);
        let to = [feet[0], feet[1] - reach, feet[2]];
        debug_draw(world, CATEGORY).line(from, to, MOTOR_PROBE);
    }
    Ok(probe)
}

/// Places the feet and yaw without driving the capsule; see [`ludion_physics::teleport_character`].
/// A `LaneConstraint` on the entity re-acquires its place over the whole path (`s` is nulled,
/// `blend` and the rest are kept).
///
/// ```no_run
/// # use ludion_core::ids::EntityId;
/// # use ludion_engine::teleport_character;
/// # use ludion_ecs::{SystemCtx, World};
/// fn respawn(world: &mut World, _ctx: &SystemCtx, hero: EntityId) {
///     let _ = teleport_character(world, hero, [0.0, 0.5, 0.0], 0.0);
/// }
/// ```
pub fn teleport_character(
    world: &mut World,
    entity: EntityId,
    feet: [f32; 3],
    yaw: f32,
) -> Result<(), MotorError> {
    ludion_physics::teleport_character::<Transform>(world, entity, feet, yaw)?;
    if let Ok(Some(lane)) = world.get_mut::<crate::lane::LaneConstraint>(entity) {
        lane.s = None;
    }
    crate::interpolation::cut_presentation(world, entity);
    Ok(())
}

/// Parks the motor so nothing moves it or builds its body; see [`ludion_physics::suspend_character`].
///
/// ```no_run
/// # use ludion_core::ids::EntityId;
/// # use ludion_engine::suspend_character;
/// # use ludion_ecs::{SystemCtx, World};
/// fn knock_out(world: &mut World, _ctx: &SystemCtx, guard: EntityId) {
///     let _ = suspend_character(world, guard);
/// }
/// ```
pub fn suspend_character(world: &mut World, entity: EntityId) -> Result<(), MotorError> {
    ludion_physics::suspend_character(world, entity)
}

/// Whether the motor's capsule fits at `feet`; see [`ludion_physics::character_fit`].
///
/// ```no_run
/// # use ludion_core::ids::EntityId;
/// # use ludion_engine::character_fit;
/// # use ludion_ecs::{SystemCtx, World};
/// fn clear(world: &World, _ctx: &SystemCtx, guard: EntityId) -> bool {
///     matches!(character_fit(world, guard, None, [0.0, 0.0, 0.0], 0.0), Ok(None))
/// }
/// ```
pub fn character_fit(
    world: &World,
    entity: EntityId,
    posture: Option<&str>,
    feet: [f32; 3],
    yaw: f32,
) -> Result<Option<EntityId>, MotorError> {
    ludion_physics::character_fit::<Transform>(world, entity, posture, feet, yaw)
}

/// [`character_fit`] looking through `ignore` for this test; see
/// [`ludion_physics::character_fit_ignoring`].
///
/// ```no_run
/// # use ludion_core::ids::EntityId;
/// # use ludion_engine::character_fit_ignoring;
/// # use ludion_ecs::{SystemCtx, World};
/// fn clear(world: &World, _ctx: &SystemCtx, a: EntityId, b: EntityId) -> bool {
///     matches!(character_fit_ignoring(world, a, None, [0.0; 3], 0.0, Some(&[b])), Ok(None))
/// }
/// ```
pub fn character_fit_ignoring(
    world: &World,
    entity: EntityId,
    posture: Option<&str>,
    feet: [f32; 3],
    yaw: f32,
    ignore: Option<&[EntityId]>,
) -> Result<Option<EntityId>, MotorError> {
    ludion_physics::character_fit_ignoring::<Transform>(world, entity, posture, feet, yaw, ignore)
}

/// Brings a suspended motor back at `feet` when it fits; see [`ludion_physics::resume_character`].
/// A `LaneConstraint` on the entity re-acquires its place over the whole path, as after
/// [`teleport_character`].
///
/// ```no_run
/// # use ludion_core::ids::EntityId;
/// # use ludion_engine::resume_character;
/// # use ludion_ecs::{SystemCtx, World};
/// fn wake(world: &mut World, _ctx: &SystemCtx, guard: EntityId) {
///     if let Ok(report) = resume_character(world, guard, [0.0, 0.0, 0.0], 0.0, None) {
///         if !report.resumed { /* report.blocked_by names what is in the way */ }
///     }
/// }
/// ```
pub fn resume_character(
    world: &mut World,
    entity: EntityId,
    feet: [f32; 3],
    yaw: f32,
    posture: Option<&str>,
) -> Result<ResumeReport, MotorError> {
    let report = ludion_physics::resume_character::<Transform>(world, entity, feet, yaw, posture)?;
    if report.resumed {
        if let Ok(Some(lane)) = world.get_mut::<crate::lane::LaneConstraint>(entity) {
            lane.s = None;
        }
        crate::interpolation::cut_presentation(world, entity);
    }
    Ok(report)
}

/// Suspends the motor on `entity` or its nearest ancestor that has one, walking `Parent`; the
/// ragdoll switches call it. Nothing happens when no motor is found.
pub(crate) fn suspend_motor_of(world: &mut World, entity: EntityId) {
    let mut at = Some(entity);
    while let Some(current) = at {
        if world.has::<CharacterMotor>(current) {
            let _ = ludion_physics::suspend_character(world, current);
            return;
        }
        at = world
            .get::<Parent>(current)
            .ok()
            .flatten()
            .map(|parent| parent.0);
    }
}

/// `a + b`, axis by axis.
fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

/// Draws one call's `motor` primitives. `was_grounded` is the state before the call: the probe's
/// reach is decided by it.
fn draw(
    world: &mut World,
    entity: EntityId,
    was_grounded: bool,
    displacement: [f32; 3],
    report: &MoveReport,
) {
    let Some(pose) = world.get::<Transform>(entity).ok().flatten() else {
        return;
    };
    let Some(motor) = world.get::<CharacterMotor>(entity).ok().flatten() else {
        return;
    };
    let state = world.get::<CharacterMotorState>(entity).ok().flatten();
    let feet = pose.translation;
    // Only a lying posture reads the rotation, which costs trigonometry.
    let rotation = if state.is_some_and(|state| state.posture.is_some()) {
        pose.rotation_quat()
    } else {
        [0.0, 0.0, 0.0, 1.0]
    };
    let (from, to, radius) = motor_capsule_segment(motor, state, feet, rotation);
    // A posture may change the snap distance; without one the motor's own numbers are in force, and
    // copying it is not needed.
    let reach = if state.is_some_and(|state| state.posture.is_some()) {
        let in_force = motor_in_force(motor, state);
        ground_probe_reach(&in_force, was_grounded, displacement)
    } else {
        ground_probe_reach(motor, was_grounded, displacement)
    };
    let colour = if report.stuck {
        MOTOR_STUCK
    } else if report.grounded {
        MOTOR_GROUNDED
    } else {
        MOTOR_AIRBORNE
    };
    let up = |y: f32| [feet[0], feet[1] + y, feet[2]];
    let normal = |n: [f32; 3]| n.map(|c| c * NORMAL_LENGTH);
    let mut pen = debug_draw(world, CATEGORY);
    pen.capsule(from, to, radius, colour);
    if let Some(ground) = report.ground {
        pen.ray(ground.point, normal(ground.normal), MOTOR_GROUND_NORMAL);
    }
    for wall in &report.walls {
        pen.ray(wall.point, normal(wall.normal), MOTOR_WALL);
    }
    if let Some(ceiling) = report.ceiling {
        pen.cross(ceiling.point, CEILING_CROSS, MOTOR_CEILING).ray(
            ceiling.point,
            normal(ceiling.normal),
            MOTOR_CEILING,
        );
    }
    if report.platform.entity.is_some() {
        let carry = report.platform;
        let to = [0, 1, 2].map(|i| carry.translation[i] + carry.surface[i]);
        pen.ray(feet, to, MOTOR_CARRY);
    }
    pen.line(feet, up(-reach), MOTOR_PROBE);
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use ludion_ecs::SystemCtx;
    use ludion_renderer::DebugSegment;
    use ludion_spatial::{Body, Collider};

    use super::*;
    use crate::Engine;
    use crate::debug_draw::reference::RefPen;
    use crate::debug_draw::{DebugCategories, segments};

    fn block(v: [f32; 3], indent: &str) -> String {
        v.iter()
            .map(|c| {
                format!(
                    "
{indent}- {c:?}"
                )
            })
            .collect::<String>()
    }

    fn boxed(name: &str, centre: [f32; 3], half: [f32; 3]) -> String {
        let (centre, half) = (block(centre, "          "), block(half, "              "));
        format!(
            "  - name: {name}
    components:
      Transform:
        translation:{centre}
      Collider:
        shape:
          box:
            half_extents:{half}
        body: static
"
        )
    }

    fn scene(feet_y: f32, extra: &str) -> String {
        let feet = block([0.0, feet_y, 0.0], "          ");
        format!(
            "format: 1
seed: 5
physics:
  space: free
entities:
{}{extra}  - name: hero
    components:
      Transform:
        translation:{feet}
      CharacterMotor:
        radius: 0.28
        height: 0.9
",
            boxed("floor", [0.0, -0.5, 0.0], [20.0, 0.5, 20.0])
        )
    }

    /// The `motor` drawing as it was before the pen recorded shapes: the same calls, expanded at
    /// once.
    fn reference_draw(
        world: &World,
        pen: &mut RefPen,
        entity: EntityId,
        was_grounded: bool,
        displacement: [f32; 3],
        report: &MoveReport,
    ) {
        let pose = world.get::<Transform>(entity).unwrap().unwrap();
        let (feet, rotation) = (pose.translation, pose.rotation_quat());
        let motor = world.get::<CharacterMotor>(entity).unwrap().unwrap();
        let state = world.get::<CharacterMotorState>(entity).unwrap();
        let (from, to, radius) = motor_capsule_segment(motor, state, feet, rotation);
        let motor = ludion_physics::motor_in_force(motor, state);
        let colour = if report.stuck {
            MOTOR_STUCK
        } else if report.grounded {
            MOTOR_GROUNDED
        } else {
            MOTOR_AIRBORNE
        };
        let normal = |n: [f32; 3]| n.map(|c| c * NORMAL_LENGTH);
        let reach = ground_probe_reach(&motor, was_grounded, displacement);
        pen.capsule(from, to, radius, colour);
        if let Some(ground) = report.ground {
            pen.ray(ground.point, normal(ground.normal), MOTOR_GROUND_NORMAL);
        }
        for wall in &report.walls {
            pen.ray(wall.point, normal(wall.normal), MOTOR_WALL);
        }
        if let Some(ceiling) = report.ceiling {
            pen.cross(ceiling.point, CEILING_CROSS, MOTOR_CEILING).ray(
                ceiling.point,
                normal(ceiling.normal),
                MOTOR_CEILING,
            );
        }
        if report.platform.entity.is_some() {
            let carry = report.platform;
            let to = [0, 1, 2].map(|i| carry.translation[i] + carry.surface[i]);
            pen.ray(feet, to, MOTOR_CARRY);
        }
        pen.line(feet, [feet[0], feet[1] - reach, feet[2]], MOTOR_PROBE);
    }

    /// Standing, airborne, walking into a wall, lying, pushed, under a ceiling, and riding a
    /// platform, in this order of spawn.
    fn crowd() -> String {
        let motor = |name: &str, at: [f32; 3]| {
            let at = block(at, "          ");
            format!(
                "  - name: {name}
    components:
      Transform:
        translation:{at}
      CharacterMotor:
        radius: 0.28
        height: 0.9
        postures:
          prone:
            shape:
              lying:
                length: 1.2
                radius: 0.2
            snap_distance: 0.4
"
            )
        };
        let platform = boxed("platform", [0.0, 0.5, 6.0], [3.0, 0.2, 1.0])
            .replace("body: static", "body: kinematic");
        let mut out = String::from("format: 1\nseed: 5\nphysics:\n  space: free\nentities:\n");
        out += &boxed("floor", [0.0, -0.5, 0.0], [20.0, 0.5, 20.0]);
        out += &boxed("wall", [4.5, 1.0, 0.0], [0.2, 1.0, 1.0]);
        out += &boxed("roof", [-6.0, 1.1, 0.0], [1.0, 0.2, 1.0]);
        out += &platform;
        out += &motor("standing", [0.0, 0.0, 0.0]);
        out += &motor("airborne", [2.0, 8.0, 0.0]);
        out += &motor("walling", [3.9, 0.0, 0.0]);
        out += &motor("lying", [-3.0, 0.0, 0.0]);
        out += &motor("pushed", [0.0, 0.0, -4.0]);
        out += &motor("roofed", [-6.0, 0.0, 0.0]);
        out += &motor("rider", [0.0, 0.72, 6.0]);
        out
    }

    fn drive(world: &mut World, ctx: &SystemCtx, want: &Mutex<Vec<DebugSegment>>) {
        let mut ids: Vec<EntityId> = world
            .query_ids::<(&CharacterMotor,)>()
            .map(|(entity, _)| entity)
            .collect();
        ids.sort();
        let platform: Vec<EntityId> = world
            .query_ids::<(&Collider,)>()
            .filter(|(_, (c,))| matches!(c.body, Body::Kinematic(_)))
            .map(|(entity, _)| entity)
            .filter(|entity| !ids.contains(entity))
            .collect();
        for entity in platform {
            world
                .get_mut::<Transform>(entity)
                .unwrap()
                .unwrap()
                .translation[0] += 0.02;
        }
        let tick = ctx.frame.as_u64();
        if tick == 3 {
            set_character_posture(world, ids[3], Some("prone")).unwrap();
        }
        if tick == 6 {
            push_character(world, ids[4], [2.0, 3.0, 0.0]).unwrap();
        }
        let moves: Vec<_> = ids
            .iter()
            .enumerate()
            .map(|(i, &id)| {
                let x = if i == 2 { 0.05 } else { 0.0 };
                let y = if i == 5 && tick % 8 == 7 { 0.5 } else { -0.1 };
                (id, [x, y, 0.0])
            })
            .collect();
        let before: Vec<(bool, [f32; 3])> = ids
            .iter()
            .map(|&id| {
                let state = world.get::<CharacterMotorState>(id).unwrap();
                let grounded = state.is_some_and(|state| state.grounded);
                (grounded, pending_push_displacement(world, id))
            })
            .collect();
        let mut out = vec![Err(MotorError::NoPhysicsWorld); moves.len()];
        move_characters(world, &moves, &mut out);
        let mut pen = RefPen::default();
        for ((&(id, asked), result), (grounded, pushed)) in moves.iter().zip(&out).zip(before) {
            if let Ok(report) = result {
                reference_draw(world, &mut pen, id, grounded, add(asked, pushed), report);
            }
        }
        *want.lock().unwrap() = pen.0;
    }

    #[test]
    fn a_crowds_recorded_drawing_is_the_drawing_expanded_at_once() {
        let want = Arc::new(Mutex::new(Vec::new()));
        let boot = || {
            let into = Arc::clone(&want);
            let mut engine = Engine::builder()
                .system("drive", move |world: &mut World, ctx: &SystemCtx| {
                    drive(world, ctx, &into);
                })
                .build()
                .expect("boots");
            engine.load_inline_scene(&crowd()).unwrap();
            engine
        };
        let bits = |lines: &[DebugSegment]| -> Vec<[u32; 6]> {
            lines
                .iter()
                .map(|s| {
                    let [a, b, c] = s.a;
                    let [d, e, f] = s.b;
                    [a, b, c, d, e, f].map(f32::to_bits)
                })
                .collect()
        };
        let mut engine = boot();
        let mut seen = Vec::new();
        for tick in 0..30 {
            engine.advance_live();
            // Nothing is enabled during the tick: the category is asked for afterwards, as when a
            // paused session turns it on.
            let got = segments(
                engine.world(),
                &DebugCategories::parse("motor"),
                ludion_core::math::glam::Vec3::ZERO,
            );
            let want = want.lock().unwrap();
            assert_eq!(bits(&got), bits(&want), "tick {tick}");
            assert!(got.iter().zip(want.iter()).all(|(g, w)| g.color == w.color));
            seen.extend(got.iter().map(|s| s.color));
        }
        for colour in [
            MOTOR_GROUNDED,
            MOTOR_AIRBORNE,
            MOTOR_GROUND_NORMAL,
            MOTOR_WALL,
            MOTOR_CEILING,
            MOTOR_CARRY,
            MOTOR_PROBE,
        ] {
            assert!(seen.contains(&colour), "no {colour:?} line was drawn");
        }

        let mut shown = boot();
        shown.set_debug_draw(DebugCategories::parse("motor"));
        for _ in 0..30 {
            shown.advance_live();
        }
        assert_eq!(shown.world_hash().unwrap(), engine.world_hash().unwrap());
    }

    fn hero(world: &mut World) -> EntityId {
        world
            .query_ids::<(&CharacterMotor,)>()
            .next()
            .map(|(entity, _)| entity)
            .expect("a motor")
    }

    fn fall(world: &mut World, _ctx: &SystemCtx) {
        let hero = hero(world);
        let _ = move_character(world, hero, [0.0, -0.1, 0.0]);
    }

    fn fall_and_launch(world: &mut World, ctx: &SystemCtx) {
        let hero = hero(world);
        if ctx.frame.as_u64() >= 29 {
            let _ = push_character(world, hero, [0.0, 10.0, 0.0]);
        }
        let _ = move_character(world, hero, [0.0, -0.1, 0.0]);
    }

    fn into_wall(world: &mut World, _ctx: &SystemCtx) {
        let hero = hero(world);
        let _ = move_character(world, hero, [0.05, -0.1, 0.0]);
    }

    /// The `motor` segments after `ticks` ticks of `system` on `scene`.
    fn drawn(
        test: &str,
        scene: &str,
        system: fn(&mut World, &SystemCtx),
        ticks: usize,
    ) -> Vec<DebugSegment> {
        let dir =
            std::env::temp_dir().join(format!("ludion-motor-draw-{}-{test}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut engine = Engine::builder()
            .project_root(&dir)
            .system("motor", system)
            .build()
            .expect("boots");
        engine.load_inline_scene(scene).unwrap();
        for _ in 0..ticks {
            engine.advance_live();
        }
        let drawn = segments(
            engine.world(),
            &DebugCategories::parse("motor"),
            ludion_core::math::glam::Vec3::ZERO,
        );
        drop(engine);
        let _ = std::fs::remove_dir_all(&dir);
        drawn
    }

    fn of(drawn: &[DebugSegment], colour: [f32; 4]) -> Vec<&DebugSegment> {
        drawn.iter().filter(|s| s.color == colour).collect()
    }

    fn length(segment: &DebugSegment) -> f32 {
        let d = [0, 1, 2].map(|i| segment.b[i] - segment.a[i]);
        (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
    }

    #[test]
    fn an_airborne_tick_draws_an_orange_capsule_and_a_two_skin_probe() {
        let drawn = drawn("airborne", &scene(2.0, ""), fall, 3);
        assert!(!of(&drawn, MOTOR_AIRBORNE).is_empty());
        assert!(of(&drawn, MOTOR_GROUNDED).is_empty());
        assert!(of(&drawn, MOTOR_GROUND_NORMAL).is_empty());
        let probe = of(&drawn, MOTOR_PROBE);
        assert_eq!(probe.len(), 1);
        assert!((length(probe[0]) - 0.02).abs() < 1e-6);
    }

    #[test]
    fn a_grounded_tick_draws_a_green_capsule_a_ground_normal_and_a_snap_probe() {
        let drawn = drawn("grounded", &scene(0.0, ""), fall, 30);
        assert!(!of(&drawn, MOTOR_GROUNDED).is_empty());
        assert!(of(&drawn, MOTOR_AIRBORNE).is_empty());
        let normals = of(&drawn, MOTOR_GROUND_NORMAL);
        assert_eq!(normals.len(), 1);
        assert!(
            (normals[0].b[1] - normals[0].a[1] - 0.25).abs() < 1e-4,
            "points up"
        );
        let probe = of(&drawn, MOTOR_PROBE);
        assert_eq!(probe.len(), 1);
        assert!((length(probe[0]) - 0.26).abs() < 1e-6);
    }

    #[test]
    fn a_grounded_motor_pushed_upward_draws_the_airborne_probe_not_the_snap_probe() {
        let drawn = drawn("launched", &scene(0.0, ""), fall_and_launch, 30);
        let probe = of(&drawn, MOTOR_PROBE);
        assert_eq!(probe.len(), 1);
        assert!(
            (length(probe[0]) - 0.02).abs() < 1e-6,
            "the probe is {} m long",
            length(probe[0])
        );
    }

    #[test]
    fn walking_into_a_wall_draws_one_wall_ray() {
        let wall = boxed("wall", [1.5, 1.0, 0.0], [0.5, 2.0, 5.0]);
        let drawn = drawn("wall", &scene(0.0, &wall), into_wall, 40);
        assert_eq!(of(&drawn, MOTOR_WALL).len(), 1);
    }

    fn probe_at_origin(world: &mut World, _ctx: &SystemCtx) {
        let hero = hero(world);
        let _ = probe_character_ground(world, hero, [0.0, 0.0, 0.0]);
    }

    #[test]
    fn a_ground_probe_draws_one_line_of_step_snap_and_skin() {
        let drawn = drawn("probe-line", &scene(0.0, ""), probe_at_origin, 3);
        let probe = of(&drawn, MOTOR_PROBE);
        assert_eq!(probe.len(), 1);
        let motor = CharacterMotor::default();
        let want = motor.step_height + motor.snap_distance + motor.skin_width;
        assert!((length(probe[0]) - want).abs() < 1e-5);
    }

    /// A `ghost` box under `[0, 5, 0]` with no floor near it; the hero's motor sits on `layer`.
    fn ghost_probe(test: &str, layer: Option<&str>) -> Option<GroundProbe> {
        let ghost = boxed("ghost", [0.0, 4.5, 0.0], [0.5, 0.5, 0.5])
            .replace("body: static\n", "body: static\n        layer: ghost\n");
        let mut text = scene(0.0, &ghost).replace(
            "  space: free\n",
            "  space: free\n  layers:\n    - name: walker\n      ignores:\n        - ghost\n    - name: ghost\n",
        );
        if let Some(layer) = layer {
            text = text.replace(
                "        height: 0.9\n",
                &format!("        height: 0.9\n        layer: {layer}\n"),
            );
        }
        let dir =
            std::env::temp_dir().join(format!("ludion-motor-probe-{}-{test}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut engine = Engine::builder()
            .project_root(&dir)
            .system("motor", fall)
            .build()
            .expect("boots");
        engine.load_inline_scene(&text).unwrap();
        for _ in 0..3 {
            engine.advance_live();
        }
        let world = engine.world_mut();
        let hero = hero(world);
        let probe = probe_character_ground(world, hero, [0.0, 5.0, 0.0]).expect("a motor");
        drop(engine);
        let _ = std::fs::remove_dir_all(&dir);
        probe
    }

    #[test]
    fn the_ground_probe_honours_the_motors_layer_filter() {
        assert!(ghost_probe("layer-filter-walker", Some("walker")).is_none());
        let hit = ghost_probe("layer-filter-none", None)
            .expect("the ghost box is ground without a layer");
        assert!(hit.rest_y.is_some());
    }

    #[test]
    fn a_crushed_motor_draws_a_red_capsule() {
        let walls = boxed("left", [0.7, 1.0, 0.0], [0.5, 2.0, 5.0])
            + &boxed("right", [-0.7, 1.0, 0.0], [0.5, 2.0, 5.0]);
        let drawn = drawn("crushed", &scene(0.0, &walls), fall, 5);
        assert!(!of(&drawn, MOTOR_STUCK).is_empty());
        assert!(of(&drawn, MOTOR_GROUNDED).is_empty());
        assert!(of(&drawn, MOTOR_AIRBORNE).is_empty());
    }

    fn mate(name: &str, x: f32) -> String {
        let feet = block([x, 0.0, 0.0], "          ");
        format!(
            "  - name: {name}
    components:
      Transform:
        translation:{feet}
      CharacterMotor:
        radius: 0.28
        height: 0.9
"
        )
    }

    fn motors(world: &mut World) -> Vec<EntityId> {
        let mut ids: Vec<_> = world
            .query_ids::<(&CharacterMotor,)>()
            .map(|(entity, _)| entity)
            .collect();
        ids.sort();
        ids
    }

    thread_local! {
        static BATCH: std::cell::RefCell<Vec<Result<MoveReport, MotorError>>> =
            const { std::cell::RefCell::new(Vec::new()) };
    }

    /// Runs a batch of `[ids[0], ids[0], ids[1]]` on the second tick on, keeping the last results.
    fn duplicate_batch(world: &mut World, _ctx: &SystemCtx) {
        let ids = motors(world);
        let moves = [(ids[0], [0.0, -0.1, 0.0]); 2]
            .into_iter()
            .chain([(ids[1], [0.0, -0.1, 0.0])])
            .collect::<Vec<_>>();
        let mut out = vec![Err(MotorError::NoPhysicsWorld); moves.len()];
        move_characters(world, &moves, &mut out);
        BATCH.with(|slot| *slot.borrow_mut() = out);
    }

    fn lane_batch(world: &mut World, _ctx: &SystemCtx) {
        let ids = motors(world);
        let lane = crate::lane::LaneConstraint {
            path: "lane.path.yaml".into(),
            engaged: true,
            ..Default::default()
        };
        world.insert(ids[0], lane).unwrap();
        let moves = ids
            .iter()
            .map(|id| (*id, [0.0, -0.1, 0.0]))
            .collect::<Vec<_>>();
        let mut out = vec![Err(MotorError::NoPhysicsWorld); moves.len()];
        move_characters(world, &moves, &mut out);
        BATCH.with(|slot| *slot.borrow_mut() = out);
    }

    fn batch_scene() -> String {
        scene(0.0, &mate("mate", 3.0))
    }

    #[test]
    fn a_batch_draws_one_capsule_per_moved_motor() {
        BATCH.with(|slot| slot.borrow_mut().clear());
        let drawn = drawn("batch", &batch_scene(), duplicate_batch, 3);
        // Two moved motors; the duplicate entry draws nothing.
        assert_eq!(of(&drawn, MOTOR_PROBE).len(), 2);
    }

    #[test]
    fn a_duplicate_in_a_batch_is_refused_and_the_first_copy_moves() {
        BATCH.with(|slot| slot.borrow_mut().clear());
        drawn("batch-dup", &batch_scene(), duplicate_batch, 3);
        BATCH.with(|slot| {
            let out = slot.borrow();
            assert!(out[0].is_ok(), "{:?}", out[0]);
            assert!(matches!(out[1], Err(MotorError::DuplicateInBatch(_))));
            assert!(out[2].is_ok());
        });
    }

    #[test]
    fn a_lane_entity_is_refused_in_a_batch() {
        BATCH.with(|slot| slot.borrow_mut().clear());
        drawn("batch-lane", &batch_scene(), lane_batch, 3);
        BATCH.with(|slot| {
            let out = slot.borrow();
            assert!(
                matches!(out[0], Err(MotorError::LaneInBatch(_))),
                "{:?}",
                out[0]
            );
            assert!(out[1].is_ok());
        });
    }
}
