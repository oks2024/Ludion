//! Maps a scene's `physics:` block onto `ludion-physics`'s settings and installs the write/step/
//! mirror triple — the one place this crate couples `ludion_scene::ScenePhysics` to
//! `ludion_physics::PhysicsSettings`, since neither of those crates may name the other's type
//! (`ludion-scene` never learns a solver exists; `ludion-physics` never learns a scene format
//! exists).

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::ids::EntityId;
use ludion_core::time::{FrameIndex, TickRate};
use ludion_ecs::{Parent, Phase, Schedule, World};
use ludion_physics::{
    CharacterMotor, CollisionLayers, MIRROR, PhysicsSettings, PhysicsSpace, PhysicsWorld, STEP,
    ShapeRejection, SurfaceId, SurfaceTable, Terrain, WRITE, WireBody,
};
use ludion_renderer::DebugSegment;
use ludion_scene::{ScenePhysics, ScenePhysicsSpace};
use ludion_sim::{SimConfig, SimDriver};
use ludion_spatial::{Body, Collider, Joint};
use serde_json::Value;

use crate::components::{Name, Transform};
use crate::diagnostics::Diagnostics;
use crate::hierarchy::TransformHierarchy;

/// The most segments the `colliders` debug category draws in one frame; bodies are drawn in the
/// physics table's creation order and drawing stops at the cap.
pub(crate) const MAX_COLLIDER_SEGMENTS: usize = 200_000;

const STATIC_COLOR: [f32; 4] = [0.55, 0.55, 0.55, 1.0];
const KINEMATIC_COLOR: [f32; 4] = [0.0, 0.85, 0.85, 1.0];
const RIGID_COLOR: [f32; 4] = [1.0, 0.45, 0.05, 1.0];
const SLEEPING_RIGID_COLOR: [f32; 4] = [0.5, 0.225, 0.025, 1.0];
const SENSOR_COLOR: [f32; 4] = [0.1, 0.5, 0.2, 1.0];
const OCCUPIED_SENSOR_COLOR: [f32; 4] = [0.2, 1.0, 0.35, 1.0];

/// Whether the world holds at least one physics body.
pub(crate) fn any_body(world: &World) -> bool {
    world
        .resource::<PhysicsWorld>()
        .is_some_and(|physics| physics.body_count() > 0)
}

/// Every physics body's collider as coloured wireframe segments (`colliders` debug category), up to
/// [`MAX_COLLIDER_SEGMENTS`].
pub(crate) fn collider_debug_lines(world: &World) -> Vec<DebugSegment> {
    let mut lines = Vec::new();
    let Some(physics) = world.resource::<PhysicsWorld>() else {
        return lines;
    };
    physics.collider_wireframe(&mut |body, a, b| {
        if lines.len() >= MAX_COLLIDER_SEGMENTS {
            return;
        }
        let color = match body {
            WireBody::Static => STATIC_COLOR,
            WireBody::Kinematic => KINEMATIC_COLOR,
            WireBody::Rigid { sleeping: false } => RIGID_COLOR,
            WireBody::Rigid { sleeping: true } => SLEEPING_RIGID_COLOR,
            WireBody::Sensor { occupied: false } => SENSOR_COLOR,
            WireBody::Sensor { occupied: true } => OCCUPIED_SENSOR_COLOR,
        };
        lines.push(DebugSegment { a, b, color });
    });
    lines
}

/// The `surfaces` category's colour per declared surface, indexed by `id % 8`; the table is in
/// `docs/debug-draw.md`.
pub(crate) const SURFACE_PALETTE: [[f32; 4]; 8] = [
    [1.0, 0.85, 0.0, 1.0],
    [1.0, 0.1, 0.8, 1.0],
    [0.0, 0.8, 1.0, 1.0],
    [0.2, 1.0, 0.2, 1.0],
    [1.0, 0.45, 0.0, 1.0],
    [0.55, 0.25, 1.0, 1.0],
    [1.0, 0.1, 0.1, 1.0],
    [0.0, 1.0, 0.6, 1.0],
];

/// What a hit reporting no surface draws as in the `surfaces` category.
const UNTAGGED_COLOR: [f32; 4] = [0.35, 0.35, 0.35, 1.0];

/// Every collider outline tinted by the surface a hit there reports (`surfaces` debug category), up
/// to [`MAX_COLLIDER_SEGMENTS`].
pub(crate) fn surface_debug_lines(world: &World) -> Vec<DebugSegment> {
    let mut lines = Vec::new();
    let Some(physics) = world.resource::<PhysicsWorld>() else {
        return lines;
    };
    physics.surface_wireframe(&mut |surface, a, b| {
        if lines.len() >= MAX_COLLIDER_SEGMENTS {
            return;
        }
        let color = surface.map_or(UNTAGGED_COLOR, |id| {
            SURFACE_PALETTE[usize::from(id.0) % SURFACE_PALETTE.len()]
        });
        lines.push(DebugSegment { a, b, color });
    });
    lines
}

/// Maps a scene's `physics:` block onto the solver tunables `ludion-physics` reads: the pinned
/// defaults, with the block's present fields overriding them.
pub(crate) fn settings(physics: &ScenePhysics) -> PhysicsSettings {
    let space = match physics.space {
        ScenePhysicsSpace::Free => PhysicsSpace::Free,
        ScenePhysicsSpace::Planar => PhysicsSpace::Planar,
    };
    let mut settings = PhysicsSettings::new(space);
    if let Some(gravity) = physics.gravity {
        // The scene parser already bounds every element to f32's finite range (`L1033`).
        #[allow(clippy::cast_possible_truncation)]
        {
            settings.gravity = gravity.map(|component| component as f32);
        }
    }
    if let Some(solver_iterations) = physics.solver_iterations {
        settings.solver_iterations = solver_iterations;
    }
    if let Some(stabilization_iterations) = physics.stabilization_iterations {
        settings.stabilization_iterations = stabilization_iterations;
    }
    if let Some(sleep_after_ticks) = physics.sleep_after_ticks {
        settings.sleep_after_ticks = sleep_after_ticks;
    }
    if !physics.layers.is_empty() {
        let matrix = physics.layer_matrix();
        let masks = (0..matrix.names().len())
            .map(|index| matrix.ignores_mask(index))
            .collect();
        settings.layers = Some(CollisionLayers::new(matrix.names().to_vec(), masks));
    }
    if !physics.surfaces.is_empty() {
        let default = physics
            .default_surface
            .as_ref()
            .and_then(|name| physics.surfaces.iter().position(|s| s == name))
            .map(|index| SurfaceId(index as u16));
        settings.surfaces = Some(SurfaceTable::new(physics.surfaces.clone(), default));
    }
    settings
}

/// Builds the loaded scene's physics world and runs its first collision detection at commit, so
/// tick 1's write only adopts it (a pure cache; `ludion_physics::prime` says when it is dropped).
/// Does nothing for a scene with no `physics:` block.
pub(crate) fn prime(
    world: &mut World,
    physics: Option<&ScenePhysics>,
    tick_rate: TickRate,
    frame: FrameIndex,
) {
    if let Some(physics) = physics {
        ludion_physics::prime::<Transform, TransformHierarchy>(
            world,
            settings(physics),
            tick_rate,
            frame,
        );
    }
}

/// Appends the physics triple to `schedule`, after every game system already added, when the
/// loaded scene declared a `physics:` block — the only opt-in there is. Does nothing for `None`.
pub(crate) fn install(schedule: &mut Schedule, physics: Option<&ScenePhysics>) {
    if let Some(physics) = physics {
        crate::pose_blend::install(schedule);
        crate::motor_lean::install(schedule);
        ludion_physics::install::<Transform, TransformHierarchy>(schedule, settings(physics));
    }
}

/// Builds a fresh [`Schedule`]: [`path_follow`](crate::path_follow) always first, so a rider reads
/// this tick's platform pose; then `sequence_update` when `sequences` is set, above every game
/// system so a dialogue key starts the same tick; then the registered Sim `systems`, in registration order; then the
/// physics triple when `physics` is `Some` — after every game system (`Plan/physics.md` W2), preceded by
/// [`pose_blend`](crate::pose_blend) so a weight a game writes this tick drives this tick's motor and
/// `motor_lean` so a child pivot follows this tick's `move_thrust` before the solver reads it — then
/// [`camera_rig`](crate::camera_rig) always, so the camera reads this tick's settled target pose;
/// then the Presentation `systems`. Both engine systems are no-ops on an empty query, so every
/// world rebuild yields the same schedule shape. The engine and the bare host share this one
/// assembly, so the order cannot drift between them.
pub(crate) fn assemble_schedule(
    physics: Option<&ScenePhysics>,
    systems: &[crate::engine::SystemSpec],
    sequences: bool,
) -> Schedule {
    let mut schedule = Schedule::new();
    crate::path_follow::install(&mut schedule);
    if sequences {
        crate::sequences::install(&mut schedule);
    }
    for spec in systems.iter().filter(|s| s.phase == Phase::Sim) {
        schedule.add_system_shared(spec.name, spec.run.clone());
    }
    install(&mut schedule, physics);
    crate::camera_rig::install(&mut schedule);
    for spec in systems.iter().filter(|s| s.phase == Phase::Presentation) {
        schedule.add_presentation_system_shared(spec.name, spec.run.clone());
    }
    schedule
}

/// The driver every registry-only host (`render`, `sweep`) builds: no game systems, just the
/// scene's `physics:` block installed on an otherwise empty schedule, and the scene's seed —
/// physics is the one exception to "no game schedule is ever installed here", since a scene's
/// `physics:` block is the only opt-in there is, so a bare host steps it too.
pub(crate) fn bare_driver(
    mut world: World,
    scene: &ludion_scene::Scene,
    project_root: &std::path::Path,
    sequences: bool,
) -> SimDriver {
    world.insert_resource(crate::collider_mesh::library(project_root.to_path_buf()));
    crate::terrain::install(&mut world, project_root);
    world.insert_resource(crate::path_follow::PathLibrary::new(
        project_root.to_path_buf(),
    ));
    world.insert_resource(crate::FontLibrary::load(ludion_assets::AssetRoot::content(
        project_root,
    )));
    let mut driver = SimDriver::new(
        world,
        assemble_schedule(scene.physics.as_ref(), &[], sequences),
        SimConfig {
            seed: scene.seed.unwrap_or(0),
            ..SimConfig::default()
        },
    );
    // Primed as the engine's load does, so a tick-0 extract can already cast through the statics.
    let (tick_rate, frame) = (driver.tick_rate(), driver.frame());
    prime(driver.world_mut(), scene.physics.as_ref(), tick_rate, frame);
    driver
}

/// The physics triple's `engine.describe` entries — `physics_write`, `physics_step`,
/// `physics_mirror` — shaped like a game system's entry, but `registered_at: null` since there is
/// no call site to attribute (the scene declared it, not a `.system(...)` call). The `order` is a
/// placeholder the caller overwrites with the system's index in the live schedule.
pub(crate) fn describe_entries() -> [Value; 3] {
    [
        serde_json::json!({
            "name": WRITE,
            "order": 0,
            "fn_path": "ludion_physics::install",
            "registered_at": Value::Null,
            "queries": [{
                "components": [
                    {"name": "Collider", "access": "read"},
                    {"name": "Transform", "access": "read"},
                    {"name": "Velocity", "access": "read"},
                    {"name": "Joint", "access": "read"},
                    {"name": "JointMotor", "access": "read"},
                ],
            }],
        }),
        serde_json::json!({
            "name": STEP,
            "order": 0,
            "fn_path": "ludion_physics::install",
            "registered_at": Value::Null,
            "queries": [],
        }),
        serde_json::json!({
            "name": MIRROR,
            "order": 0,
            "fn_path": "ludion_physics::install",
            "registered_at": Value::Null,
            "queries": [{
                "components": [
                    {"name": "Transform", "access": "write"},
                    {"name": "Velocity", "access": "write"},
                    {"name": "Joint", "access": "write"},
                ],
            }],
        }),
    ]
}

/// Drains `ludion-physics`'s queued shape rejections and reports each once through
/// [`crate::diagnostics::report`] — the seam this module exists for, since `ludion-physics` cannot
/// see the engine's `Diagnostics` resource (it does not depend on the engine). A no-op on a world
/// with no [`PhysicsWorld`] resource, which is every world until a collider is first claimed.
///
/// The latch key is the entity's [`offender_key`](crate::diagnostics::offender_key), stable across
/// respawns — for `L1780`, [`terrain_fault_key`], re-armed once the fault heals; the message names
/// the entity by its [`Name`] when it has one, else by its id, so it reads the way a level designer
/// would recognize the offender.
pub(crate) fn report_rejections(world: &mut World) {
    let Some(physics) = world.resource_mut::<PhysicsWorld>() else {
        return;
    };
    let rejections = physics.take_rejections();
    rearm_terrain_faults(world, &rejections);
    for rejection in rejections {
        let named = entity_label(world, rejection.entity);
        let message = if rejection.code == code::TERRAIN_ENTITY
            || rejection.code == code::TERRAIN_DUPLICATE
        {
            format!("{named}: {}", rejection.reason)
        } else if rejection.code == code::TERRAIN_UNAVAILABLE {
            format!(
                "{named}: {}; it gets no body until its Terrain or the terrain document changes \
                 (picked up at the next load or restore)",
                rejection.reason
            )
        } else if rejection.code == code::CHARACTER_MOTOR_WITH_COLLIDER {
            format!(
                "{named}: {}; the motor's capsule is kept and the Collider ignored until the \
                 Collider is removed",
                rejection.reason
            )
        } else if rejection.code == code::CHARACTER_MOTOR_POSTURE_FALLBACK {
            format!(
                "{named}: {}; it runs as its base shape until its state or CharacterMotor changes",
                rejection.reason
            )
        } else if rejection.code == code::CHARACTER_MOTOR_INVALID {
            format!(
                "{named}: {}; it gets no body until its CharacterMotor changes",
                rejection.reason
            )
        } else if rejection.code == code::SURFACE_UNKNOWN {
            format!(
                "{named}: {}; its hits report the default surface until its SurfaceTag or the \
                 scene's physics.surfaces changes",
                rejection.reason
            )
        } else {
            let retried_on = if rejection.code == code::COLLIDER_LAYER_UNKNOWN {
                "its Collider or the scene's physics.layers changes"
            } else if rejection.code == code::COLLIDER_MESH_UNAVAILABLE {
                "its Collider or the mesh document changes (picked up at the next load or restore)"
            } else {
                "its Collider changes"
            };
            format!(
                "{named}: {}; it gets no rigid body until {retried_on}",
                rejection.reason
            )
        };
        let diagnostic = rejection.related.into_iter().fold(
            Diagnostic::new(rejection.code, message),
            Diagnostic::with_related,
        );
        let key = if rejection.code == code::TERRAIN_ENTITY {
            terrain_fault_key(world, rejection.entity, &rejection.reason)
        } else {
            crate::diagnostics::offender_key(world, rejection.entity)
        };
        crate::diagnostics::report_full(world, key, diagnostic);
    }
}

/// One latch key per `L1780` cause, so a second fault on a terrain is not hidden by the first.
fn terrain_fault_key(world: &World, entity: EntityId, reason: &str) -> String {
    format!(
        "{}!{reason}",
        crate::diagnostics::offender_key(world, entity)
    )
}

/// True while physics' `L1780` refusal of the terrain `entity` stands: reported, and no terrain
/// body has been built since.
pub(crate) fn terrain_rejected(world: &World, entity: EntityId) -> bool {
    let built = world
        .resource::<PhysicsWorld>()
        .is_some_and(|physics| physics.terrain_digest().is_some());
    if built {
        return false;
    }
    let Some(diagnostics) = world.resource::<Diagnostics>() else {
        return false;
    };
    let prefix = terrain_fault_key(world, entity, "");
    diagnostics
        .reported(code::TERRAIN_ENTITY)
        .any(|key| key.starts_with(&prefix))
}

/// While the terrain has its body, a fault that this tick did not repeat has healed.
fn rearm_terrain_faults(world: &mut World, rejections: &[ShapeRejection]) {
    let latched = world
        .resource::<Diagnostics>()
        .is_some_and(|d| d.reported(code::TERRAIN_ENTITY).next().is_some());
    let built = latched
        && world
            .resource::<PhysicsWorld>()
            .is_some_and(|physics| physics.terrain_digest().is_some());
    if !built {
        return;
    }
    // The one the write pass builds: the lowest id.
    let Some(terrain) = world.query_ids::<(&Terrain,)>().map(|(id, _)| id).min() else {
        return;
    };
    let standing: Vec<String> = rejections
        .iter()
        .filter(|r| r.code == code::TERRAIN_ENTITY)
        .map(|r| terrain_fault_key(world, r.entity, &r.reason))
        .collect();
    let prefix = terrain_fault_key(world, terrain, "");
    if let Some(diagnostics) = world.resource_mut::<Diagnostics>() {
        diagnostics.rearm(code::TERRAIN_ENTITY, &prefix, &standing);
    }
}

/// Reports a solver-claimed collider under a live `Parent` once: a rigid body (`L1221`) or a static
/// collider (`L1222`) gets no body, and a kinematic body under a sheared chain (`L1223`) is posed from
/// the lossy world pose. A suspended motor under a `Parent` is exempt from `L1297`: it has no body, and
/// resuming requires a root. Runs whether or not a `physics:` block is installed; costs one empty join
/// when nothing is parented.
pub(crate) fn report_parented_bodies(world: &mut World) {
    let ids: Vec<EntityId> = world
        .query_ids::<(&Collider, &Parent)>()
        .filter(|(_, (collider, _))| ludion_physics::claims(collider))
        .map(|(id, _)| id)
        .collect();
    let motors: Vec<EntityId> = world
        .query_ids::<(&CharacterMotor, &Parent)>()
        .map(|(id, _)| id)
        .collect();
    let motors: Vec<EntityId> = motors
        .into_iter()
        .filter(|&id| {
            !world
                .get::<ludion_physics::CharacterMotorState>(id)
                .ok()
                .flatten()
                .is_some_and(|state| state.suspended)
        })
        .collect();
    for id in motors {
        let key = crate::diagnostics::offender_key(world, id);
        if crate::diagnostics::is_latched(world, code::CHARACTER_MOTOR_PARENTED, &key) {
            continue;
        }
        let named = entity_label(world, id);
        crate::diagnostics::report(
            world,
            code::CHARACTER_MOTOR_PARENTED,
            key,
            format!(
                "{named} is a character motor under a Parent; a motor writes world-space feet, \
                 so it must be a root entity"
            ),
        );
    }
    for id in ids {
        let Ok(Some(collider)) = world.get::<Collider>(id) else {
            continue;
        };
        let diagnostic = match collider.body {
            Body::Rigid(_) => code::HIERARCHY_RIGID_BODY,
            Body::Static(_) => code::HIERARCHY_STATIC_COLLIDER,
            Body::Kinematic(_) => code::HIERARCHY_KINEMATIC_SHEAR,
        };
        let key = crate::diagnostics::offender_key(world, id);
        if crate::diagnostics::is_latched(world, diagnostic, &key) {
            continue;
        }
        let Some(pose) = crate::hierarchy::parented_world_pose(world, id) else {
            continue;
        };
        let named = entity_label(world, id);
        let message = match diagnostic {
            code::HIERARCHY_RIGID_BODY => {
                format!(
                    "{named} is a rigid body under a Parent; it gets no body until it is un-parented"
                )
            }
            code::HIERARCHY_STATIC_COLLIDER => format!(
                "{named} is a static collider under a Parent; it gets no body until it is \
                 un-parented or made kinematic"
            ),
            _ if pose.sheared => format!(
                "{named} is a kinematic body under a non-uniformly scaled, rotated \
                 ancestor; the solver gets the pose with its shear dropped"
            ),
            _ => continue,
        };
        crate::diagnostics::report(world, diagnostic, key, message);
    }
}

/// Reports `L1290` once per solver-owned collider whose world scale (its own times its ancestors') is
/// not `[1, 1, 1]`: collision ignores `Transform.scale`, so the solver sees an unscaled shape.
pub(crate) fn report_scaled_colliders(world: &mut World) {
    const UNIT: [f32; 3] = [1.0; 3];
    let ids: Vec<(EntityId, [f32; 3])> = world
        .query_ids::<(&Collider, &Transform)>()
        .filter(|(_, (collider, _))| ludion_physics::claims(collider))
        .map(|(id, (_, transform))| (id, transform.scale))
        .collect();
    for (id, own) in ids {
        let key = crate::diagnostics::offender_key(world, id);
        if crate::diagnostics::is_latched(world, code::COLLIDER_SCALE_IGNORED, &key) {
            continue;
        }
        let scale = if own != UNIT {
            own
        } else if world.has::<Parent>(id) {
            match crate::hierarchy::world_transform(world, id) {
                Some(pose) if pose.trs.scale != UNIT => pose.trs.scale,
                _ => continue,
            }
        } else {
            continue;
        };
        let named = entity_label(world, id);
        crate::diagnostics::report(
            world,
            code::COLLIDER_SCALE_IGNORED,
            key,
            format!(
                "{named} is a collider with a world scale of {scale:?}; scale is not applied to \
                 collision; bake it into the mesh or shape"
            ),
        );
    }
}

/// Reports a thrust motor's faults once per entity: a field out of range (`L1790`), no usable
/// collider or a `CharacterMotor` beside it (`L1791`) and a `Parent` (`L1793`); and, once per
/// world, a world with no physics step (`L1792`). Returns at once in a world with no `ThrustMotor`.
pub(crate) fn report_thrust_motors(world: &mut World, physics_installed: bool) {
    if world.component_count::<ludion_physics::ThrustMotor>() == 0 {
        return;
    }
    if !physics_installed
        && !crate::diagnostics::is_latched(world, code::THRUST_MOTOR_NO_PHYSICS_SCENE, "world")
    {
        crate::diagnostics::report(
            world,
            code::THRUST_MOTOR_NO_PHYSICS_SCENE,
            "world",
            "this world has a thrust motor but no physics step, so it never moves: add \
             `physics: { space: free }` to the scene",
        );
    }
    let ids: Vec<EntityId> = world
        .query_ids::<(&ludion_physics::ThrustMotor,)>()
        .map(|(id, _)| id)
        .collect();
    for id in ids {
        let key = crate::diagnostics::offender_key(world, id);
        let named = entity_label(world, id);
        if !crate::diagnostics::is_latched(world, code::THRUST_MOTOR_INVALID, &key) {
            let invalid = world
                .get::<ludion_physics::ThrustMotor>(id)
                .ok()
                .flatten()
                .and_then(ludion_physics::thrust_motor_fault);
            if let Some((at, reason)) = invalid {
                crate::diagnostics::report(
                    world,
                    code::THRUST_MOTOR_INVALID,
                    key.clone(),
                    format!("{named} has a thrust motor field out of range at `{at}`: {reason}"),
                );
            }
        }
        if !crate::diagnostics::is_latched(world, code::THRUST_MOTOR_NO_COLLIDER, &key) {
            let fault =
                ludion_physics::thrust_collider_fault(world.get::<Collider>(id).ok().flatten())
                    .or_else(|| {
                        world
                            .has::<CharacterMotor>(id)
                            .then_some("also has a CharacterMotor")
                    });
            if let Some(fault) = fault {
                crate::diagnostics::report(
                    world,
                    code::THRUST_MOTOR_NO_COLLIDER,
                    key.clone(),
                    format!(
                        "{named} has a thrust motor but {fault}; it needs a sphere, box, capsule, \
                         cylinder, convex or compound kinematic, non-sensor 3D Collider and no \
                         CharacterMotor"
                    ),
                );
            }
        }
        if world.has::<Parent>(id)
            && !crate::diagnostics::is_latched(world, code::THRUST_MOTOR_PARENTED, &key)
        {
            crate::diagnostics::report(
                world,
                code::THRUST_MOTOR_PARENTED,
                key,
                format!(
                    "{named} is a thrust motor under a Parent; it writes a world-space pose, so it \
                     must be a root entity"
                ),
            );
        }
    }
}

/// The inputs of the last [`report_unrun_colliders`] scan: collider rows, character motor rows,
/// physics step installed, game systems present, `SpatialIndex` present.
struct UnrunScan((usize, usize, bool, bool, bool));

/// Reports a collider nothing will run once, per cause: a solver collider in a world whose schedule
/// has no physics step (`L1261`), and a 2D collider in a world with game systems that never built a
/// `SpatialIndex` (`L1262`). A bare host's empty schedule is not a game that forgot a system, so
/// `game_systems` gates the second. A healthy world never reports, so the scan over every collider
/// reruns only when the `Collider` column's row count or an input of the checks changes; a
/// collider swapped for another in one tick, leaving the count unchanged, is caught at the next
/// change. Reported causes cost a latch probe.
pub(crate) fn report_unrun_colliders(
    world: &mut World,
    physics_installed: bool,
    game_systems: bool,
) {
    let key = (
        world.component_count::<Collider>(),
        world.component_count::<CharacterMotor>(),
        physics_installed,
        game_systems,
        world.resource::<ludion_spatial::SpatialIndex>().is_some(),
    );
    if world
        .resource::<UnrunScan>()
        .is_some_and(|last| last.0 == key)
    {
        return;
    }
    world.insert_resource(UnrunScan(key));
    if !physics_installed
        && !crate::diagnostics::is_latched(world, code::COLLIDER_NO_PHYSICS_SCENE, "world")
    {
        let solver = world
            .query_ids::<(&Collider,)>()
            .find(|(_, (collider,))| collider.is_solver_owned())
            .map(|(id, _)| id);
        if let Some(id) = solver {
            let named = entity_label(world, id);
            crate::diagnostics::report(
                world,
                code::COLLIDER_NO_PHYSICS_SCENE,
                "world",
                format!(
                    "{named} has a 3D shape or a rigid body, but this world has no physics step, so \
                     nothing simulates it: add `physics: {{ space: free }}` to the scene"
                ),
            );
        }
    }
    if !physics_installed
        && !crate::diagnostics::is_latched(world, code::CHARACTER_MOTOR_NO_PHYSICS_SCENE, "world")
    {
        let motor = world
            .query_ids::<(&CharacterMotor,)>()
            .next()
            .map(|(id, _)| id);
        if let Some(id) = motor {
            let named = entity_label(world, id);
            crate::diagnostics::report(
                world,
                code::CHARACTER_MOTOR_NO_PHYSICS_SCENE,
                "world",
                format!(
                    "{named} is a character motor, but this world has no physics step, so its \
                     capsule body is never built: add `physics: {{ space: free }}` to the scene"
                ),
            );
        }
    }
    if game_systems
        && world.resource::<ludion_spatial::SpatialIndex>().is_none()
        && !crate::diagnostics::is_latched(world, code::COLLIDER_NO_SPATIAL_INDEX, "world")
    {
        let flat = world
            .query_ids::<(&Collider,)>()
            .find(|(_, (collider,))| !collider.is_solver_owned())
            .map(|(id, _)| id);
        if let Some(id) = flat {
            let named = entity_label(world, id);
            crate::diagnostics::report(
                world,
                code::COLLIDER_NO_SPATIAL_INDEX,
                "world",
                format!(
                    "{named} has a 2D collider, but no system builds the `SpatialIndex`, so queries \
                     and `move_and_slide` never see it: register \
                     `.system(\"spatial_rebuild\", spatial::rebuild::<Transform, TransformHierarchy>)` on the \
                     `EngineBuilder` before the systems that query"
                ),
            );
        }
    }
}

/// `entity \`name\` (id)` when the entity is named, else `entity \`id\``.
pub(crate) fn entity_label(world: &World, id: EntityId) -> String {
    match world.get::<Name>(id) {
        Ok(Some(name)) => format!("entity `{}` ({id})", name.0),
        _ => format!("entity `{id}`"),
    }
}

/// Drains `ludion-physics`'s queued missing-joint carriers and reports each once as `L3035` — the
/// [`report_rejections`] seam, for a joint whose `a` or `b` is dead or has no body instead of a
/// rejected shape. A no-op on a world with no [`PhysicsWorld`] resource.
///
/// The latch key is the carrier's [`offender_key`](crate::diagnostics::offender_key), the [`report_rejections`] precedent.
pub(crate) fn report_missing_joints(world: &mut World) {
    let Some(physics) = world.resource_mut::<PhysicsWorld>() else {
        return;
    };
    let carriers = physics.take_missing_joints();
    for carrier in carriers {
        let named = entity_label(world, carrier);
        let offender = world
            .get::<Joint>(carrier)
            .ok()
            .flatten()
            .and_then(|joint| missing_body_offender(world, joint));
        let message = match offender {
            Some((side, entity, true)) => format!(
                "{named}: its joint's `{side}` ({entity}) is dead; it stays inert until both bodies \
                 exist — edit this Joint to name a live body, or despawn the carrier too if the \
                 figure is meant to stay dismembered"
            ),
            Some((side, entity, false)) => format!(
                "{named}: its joint's `{side}` ({entity}) is alive but has no rigid, kinematic or \
                 static body yet (a rejected shape, or a `Collider` never claimed); it stays inert \
                 until both bodies exist — give `{side}` a `Collider` the solver can build a body \
                 from, or wait for the pending claim"
            ),
            // Both named bodies look fine right now — a game system repaired one in the same tick
            // this carrier was queued, before this drain ran. Falls back to the old, unspecific
            // wording rather than claiming something that is no longer true.
            None => format!(
                "{named}: its joint's `a` or `b` is dead or has no body; it stays inert until both \
                 bodies exist"
            ),
        };
        let key = crate::diagnostics::offender_key(world, carrier);
        crate::diagnostics::report(world, code::JOINT_BODY_MISSING, key, message);
    }
}

/// Drains `ludion-physics`'s queued motor mismatches and reports each once as `L3037` — the
/// [`report_missing_joints`] seam, for a `JointMotor` that cannot drive its carrier's `Joint`. A
/// no-op on a world with no [`PhysicsWorld`] resource.
///
/// The latch key is the carrier's [`offender_key`](crate::diagnostics::offender_key), the [`report_rejections`] precedent.
pub(crate) fn report_motor_mismatches(world: &mut World) {
    let Some(physics) = world.resource_mut::<PhysicsWorld>() else {
        return;
    };
    let mismatches = physics.take_motor_mismatches();
    for mismatch in mismatches {
        let named = entity_label(world, mismatch.carrier);
        let message = format!(
            "{named}: {}; the joint stays passive until its JointMotor or Joint changes",
            mismatch.reason
        );
        let key = crate::diagnostics::offender_key(world, mismatch.carrier);
        crate::diagnostics::report(world, code::JOINT_MOTOR_MISMATCH, key, message);
    }
}

/// Drains `ludion-physics`'s dropped at-centre and at-point impulses and reports each entity once
/// as `L3038` — the [`report_motor_mismatches`] seam, for an impulse whose target has no rigid
/// body. A no-op on a world with no [`PhysicsWorld`] resource.
///
/// The latch key is the target entity's [`offender_key`](crate::diagnostics::offender_key), the [`report_rejections`] precedent.
pub(crate) fn report_impulse_misses(world: &mut World) {
    let Some(physics) = world.resource_mut::<PhysicsWorld>() else {
        return;
    };
    let misses = physics.take_impulse_misses();
    for miss in misses {
        let named = entity_label(world, miss.entity);
        let message = format!("{named}: {}; the impulse was dropped", miss.reason);
        let key = crate::diagnostics::offender_key(world, miss.entity);
        crate::diagnostics::report(world, code::IMPULSE_TARGET_INVALID, key, message);
    }
}

/// The body-table length [`report_physics_scale`] last counted at. Not hashed and not snapshot
/// state: a restore just recounts once.
struct ScaleCheck {
    last_len: usize,
}

/// Reports `L4034` once per session when the live non-static body count passes
/// [`ludion_physics::GATED_BODIES`]. A warning only; a no-op on a world with no [`PhysicsWorld`].
pub(crate) fn report_physics_scale(world: &mut World) {
    if crate::diagnostics::is_latched(world, code::PHYSICS_SCALE_UNGATED, "physics_scale") {
        return;
    }
    let Some(len) = world
        .resource::<PhysicsWorld>()
        .map(PhysicsWorld::body_count)
    else {
        return;
    };
    // Recount only when the body table's length moved since the last check.
    if world
        .resource::<ScaleCheck>()
        .is_some_and(|check| check.last_len == len)
    {
        return;
    }
    world.insert_resource(ScaleCheck { last_len: len });
    let Some(bodies) = world
        .resource::<PhysicsWorld>()
        .map(PhysicsWorld::non_static_body_count)
    else {
        return;
    };
    if bodies <= ludion_physics::GATED_BODIES {
        return;
    }
    let diagnostic = Diagnostic::new(
        code::PHYSICS_SCALE_UNGATED,
        format!(
            "{bodies} non-static physics bodies are live, past the gated scale of {}",
            ludion_physics::GATED_BODIES
        ),
    )
    .with_help(crate::scene_check::SCALE_HELP);
    crate::diagnostics::report_full(world, "physics_scale", diagnostic);
}

/// Which of `joint`'s `a`/`b` is missing a body, its id, and whether it is dead (`true`) or merely
/// alive with nothing claimed yet (`false`) — `None` if neither is missing, so the caller falls back
/// to the unspecific message. Dead is checked first: a despawned entity can carry no `Collider`
/// either, so the more specific fault wins.
fn missing_body_offender(world: &World, joint: &Joint) -> Option<(&'static str, EntityId, bool)> {
    for (side, entity) in [("a", joint.a), ("b", joint.b)] {
        if !world.is_alive(entity) {
            return Some((side, entity, true));
        }
    }
    for (side, entity) in [("a", joint.a), ("b", joint.b)] {
        if world.get::<Collider>(entity).ok().flatten().is_none() {
            return Some((side, entity, false));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use ludion_core::codes::code;
    use ludion_core::time::{FrameIndex, TickRate};
    use ludion_ecs::SystemCtx;
    use ludion_physics::{TerrainGrid, TerrainGrids};
    use ludion_spatial::{Body, Collider, JointKind, RigidBody, Shape};

    #[test]
    fn the_assembled_schedule_runs_path_follow_physics_then_camera_rig() {
        let physics = physics_with_layers(Vec::new());
        let schedule = assemble_schedule(Some(&physics), &[], false);
        let names: Vec<_> = schedule.system_names().collect();
        assert_eq!(
            names,
            [
                crate::path_follow::SYSTEM_NAME,
                crate::pose_blend::SYSTEM_NAME,
                crate::motor_lean::SYSTEM_NAME,
                WRITE,
                STEP,
                MIRROR,
                crate::camera_rig::SYSTEM_NAME
            ]
        );
    }

    #[test]
    fn the_assembled_schedule_seats_sequence_update_after_path_follow() {
        let game = crate::engine::SystemSpec {
            name: "game_system",
            phase: Phase::Sim,
            run: std::sync::Arc::new(|_: &mut World, _: &SystemCtx| {}),
            fn_path: "test",
            registered_at: std::panic::Location::caller(),
            declared_queries: Vec::new(),
        };
        let on = assemble_schedule(None, std::slice::from_ref(&game), true);
        assert_eq!(
            on.system_names().collect::<Vec<_>>(),
            [
                crate::path_follow::SYSTEM_NAME,
                crate::sequences::SYSTEM_NAME,
                "game_system",
                crate::camera_rig::SYSTEM_NAME
            ]
        );
        let off = assemble_schedule(None, std::slice::from_ref(&game), false);
        assert_eq!(
            off.system_names().collect::<Vec<_>>(),
            [
                crate::path_follow::SYSTEM_NAME,
                "game_system",
                crate::camera_rig::SYSTEM_NAME
            ]
        );
    }

    #[test]
    fn the_offender_key_has_three_forms_and_is_scoped() {
        use crate::diagnostics::offender_key;
        use crate::prefab::PrefabInstance;

        let mut world = World::new();
        world.insert_resource(Diagnostics::default());
        world
            .resource_mut::<Diagnostics>()
            .unwrap()
            .set_scope("town".to_string());
        let named = world.spawn();
        world
            .insert(named, Name("crate".to_string()))
            .expect("a fresh entity accepts a name");
        let anonymous = world.spawn();
        let part = world.spawn();
        world
            .insert(part, Name("ignored".to_string()))
            .expect("a fresh entity accepts a name");
        world
            .insert(
                part,
                PrefabInstance {
                    source: "prefabs/door.yaml".to_string(),
                    part: "leaf".to_string(),
                    root: part,
                },
            )
            .expect("a fresh entity accepts an instance");

        assert_eq!(offender_key(&world, named), "town/crate");
        assert_eq!(
            offender_key(&world, anonymous),
            format!("town#e{}", anonymous.index())
        );
        assert_eq!(offender_key(&world, part), "prefab:prefabs/door.yaml#leaf");

        // One name under two scopes is two offenders.
        world
            .resource_mut::<Diagnostics>()
            .unwrap()
            .set_scope("cellar".to_string());
        assert_eq!(offender_key(&world, named), "cellar/crate");
        assert_eq!(offender_key(&world, part), "prefab:prefabs/door.yaml#leaf");
    }

    #[test]
    fn a_rejected_shape_reports_once_naming_the_entity() {
        let mut world = World::new();
        world.insert_resource(Diagnostics::default());
        let entity = world.spawn();
        world
            .insert(entity, Transform::default())
            .expect("a fresh entity accepts a pose");
        world
            .insert(entity, Name("bad-crate".to_string()))
            .expect("a fresh entity accepts a name");
        world
            .insert(
                entity,
                // Two points do not bound a volume, so the solver rejects the hull — inserted
                // directly, bypassing `Collider::validate_semantics`, the reachable path.
                Collider {
                    shape: Shape::Convex {
                        points: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]],
                    },
                    body: Body::Rigid(RigidBody::default()),
                    layer: None,
                    sensor: false,
                },
            )
            .expect("a fresh entity accepts a collider");

        let mut schedule = Schedule::new();
        ludion_physics::install::<Transform, TransformHierarchy>(&mut schedule, PhysicsSpace::Free);

        for frame in 0..3 {
            schedule.run(
                &mut world,
                &SystemCtx::new(FrameIndex::new(frame), TickRate::DEFAULT),
            );
            report_rejections(&mut world);
        }

        let reported = world
            .resource_mut::<Diagnostics>()
            .expect("inserted above")
            .take();
        assert_eq!(
            reported.len(),
            1,
            "one rejection over three ticks of the same bad shape: {reported:?}"
        );
        let (reported_code, message) = (&reported[0].code, &reported[0].message);
        assert_eq!(*reported_code, code::COLLIDER_DEGENERATE_HULL);
        assert!(
            message.contains("bad-crate"),
            "the message must name the entity: {message}"
        );
    }

    /// A world holding one flat terrain, with its schedule.
    fn terrain_world() -> (World, Schedule, EntityId) {
        let mut world = World::new();
        world.insert_resource(Diagnostics::default());
        world.insert_resource(TerrainGrids::new(Box::new(|_| {
            Ok(TerrainGrid {
                size: [2, 2],
                spacing: 4.0,
                heights: vec![0.0; 4].into(),
                hash: 1,
                cells: None,
                water: None,
            })
        })));
        let entity = world.spawn();
        world.insert(entity, Transform::default()).unwrap();
        let terrain = Terrain {
            source: "flat.terrain.yaml".to_string(),
            edge_walls: false,
        };
        world.insert(entity, terrain).unwrap();
        let mut schedule = Schedule::new();
        ludion_physics::install::<Transform, TransformHierarchy>(&mut schedule, PhysicsSpace::Free);
        (world, schedule, entity)
    }

    /// Three ticks with the terrain rotated by `yaw`; the messages reported on the way.
    fn turned(
        world: &mut World,
        schedule: &mut Schedule,
        entity: EntityId,
        yaw: f32,
    ) -> Vec<String> {
        world
            .get_mut::<Transform>(entity)
            .unwrap()
            .unwrap()
            .rotation = [0.0, yaw, 0.0];
        for frame in 0..3 {
            schedule.run(
                world,
                &SystemCtx::new(FrameIndex::new(frame), TickRate::DEFAULT),
            );
            report_rejections(world);
        }
        let built = world.resource::<PhysicsWorld>().unwrap().terrain_digest();
        assert_eq!(built.is_some(), yaw == 0.0);
        let reported = world.resource_mut::<Diagnostics>().unwrap().take();
        reported
            .into_iter()
            .inspect(|d| assert_eq!(d.code, code::TERRAIN_ENTITY))
            .map(|d| d.message)
            .collect()
    }

    #[test]
    fn a_rotation_is_reported_each_time_it_removes_the_terrain() {
        let (mut world, mut schedule, entity) = terrain_world();
        for round in 0..2 {
            let faults = turned(&mut world, &mut schedule, entity, 30.0);
            assert_eq!(faults.len(), 1, "round {round}: {faults:?}");
            assert!(faults[0].contains("identity rotation"), "{faults:?}");
            assert!(turned(&mut world, &mut schedule, entity, 0.0).is_empty());
        }
    }

    #[test]
    fn a_rotation_is_reported_beside_a_standing_stray_collider() {
        let (mut world, mut schedule, entity) = terrain_world();
        let stray = Collider {
            shape: Shape::Sphere { radius: 1.0 },
            body: Body::new_static(),
            layer: None,
            sensor: false,
        };
        world.insert(entity, stray).unwrap();
        let faults = turned(&mut world, &mut schedule, entity, 0.0);
        assert_eq!(faults.len(), 1, "{faults:?}");
        assert!(faults[0].contains("Collider is dropped"), "{faults:?}");

        let faults = turned(&mut world, &mut schedule, entity, 30.0);
        assert_eq!(faults.len(), 1, "{faults:?}");
        assert!(faults[0].contains("identity rotation"), "{faults:?}");

        // The collider fault still stands, so the repair repeats nothing.
        assert!(turned(&mut world, &mut schedule, entity, 0.0).is_empty());

        // Healed, then back: a new occurrence.
        let removed = world.get::<Collider>(entity).unwrap().unwrap().clone();
        world.remove::<Collider>(entity).unwrap();
        assert!(turned(&mut world, &mut schedule, entity, 0.0).is_empty());
        world.insert(entity, removed).unwrap();
        assert_eq!(turned(&mut world, &mut schedule, entity, 0.0).len(), 1);
    }

    fn physics_with_layers(layers: Vec<ludion_scene::SceneLayer>) -> ScenePhysics {
        ScenePhysics {
            space: ScenePhysicsSpace::Free,
            gravity: None,
            solver_iterations: None,
            stabilization_iterations: None,
            sleep_after_ticks: None,
            layers,
            surfaces: Vec::new(),
            default_surface: None,
        }
    }

    fn layer(name: &str, ignores: &[&str]) -> ludion_scene::SceneLayer {
        ludion_scene::SceneLayer {
            name: name.to_string(),
            ignores: ignores.iter().map(|ignored| ignored.to_string()).collect(),
        }
    }

    #[test]
    fn a_scene_without_layers_maps_to_no_table() {
        assert_eq!(settings(&physics_with_layers(Vec::new())).layers, None);
    }

    #[test]
    fn declared_layers_map_to_names_and_symmetric_masks() {
        let mapped = settings(&physics_with_layers(vec![
            layer("dummy", &["dummy"]),
            layer("props", &["default"]),
        ]))
        .layers
        .expect("layers were declared");
        assert_eq!(mapped.names(), ["default", "dummy", "props"]);
        // `dummy` ignores itself; `props` ignores `default`, and so `default` ignores `props`.
        assert_eq!(
            mapped,
            CollisionLayers::new(
                vec!["default".into(), "dummy".into(), "props".into()],
                vec![0b100, 0b010, 0b001],
            )
        );
    }

    #[test]
    fn parented_bodies_report_once_each_by_kind() {
        let mut world = World::new();
        world.insert_resource(Diagnostics::default());
        let parent = world.spawn();
        world
            .insert(
                parent,
                Transform {
                    scale: [2.0, 1.0, 1.0],
                    ..Transform::default()
                },
            )
            .unwrap();
        let mut child = |body: Body, rotation: [f32; 3]| {
            let id = world.spawn();
            world
                .insert(
                    id,
                    Transform {
                        rotation,
                        ..Transform::default()
                    },
                )
                .unwrap();
            world
                .insert(
                    id,
                    Collider {
                        shape: Shape::Box {
                            half_extents: [0.5; 3],
                        },
                        body,
                        layer: None,
                        sensor: false,
                    },
                )
                .unwrap();
            world.insert(id, Parent(parent)).unwrap();
            id
        };
        child(Body::Rigid(RigidBody::default()), [0.0; 3]);
        child(Body::new_static(), [0.0; 3]);
        child(Body::new_kinematic(), [0.0; 3]);
        child(Body::new_kinematic(), [0.0, 0.0, 30.0]);

        for _ in 0..3 {
            report_parented_bodies(&mut world);
        }
        let reported = world.resource_mut::<Diagnostics>().unwrap().take();
        let codes: Vec<_> = reported.iter().map(|d| d.code).collect();
        assert_eq!(
            codes,
            [
                code::HIERARCHY_RIGID_BODY,
                code::HIERARCHY_STATIC_COLLIDER,
                code::HIERARCHY_KINEMATIC_SHEAR
            ],
            "{reported:?}"
        );
    }

    #[test]
    fn a_suspended_parented_motor_raises_no_l1297() {
        let mut world = World::new();
        world.insert_resource(Diagnostics::default());
        let parent = world.spawn();
        fn motor(world: &mut World, parent: EntityId, suspended: bool) {
            let id = world.spawn();
            world
                .insert(id, ludion_physics::CharacterMotor::default())
                .unwrap();
            world.insert(id, Parent(parent)).unwrap();
            world
                .insert(
                    id,
                    ludion_physics::CharacterMotorState {
                        suspended,
                        ..Default::default()
                    },
                )
                .unwrap();
        }
        motor(&mut world, parent, true);
        report_parented_bodies(&mut world);
        assert!(
            world
                .resource_mut::<Diagnostics>()
                .unwrap()
                .take()
                .is_empty()
        );
        motor(&mut world, parent, false);
        report_parented_bodies(&mut world);
        let reported = world.resource_mut::<Diagnostics>().unwrap().take();
        let codes: Vec<_> = reported.iter().map(|d| d.code).collect();
        assert_eq!(codes, [code::CHARACTER_MOTOR_PARENTED], "{reported:?}");
    }

    #[test]
    fn scaled_colliders_report_once_each() {
        let mut world = World::new();
        world.insert_resource(Diagnostics::default());
        let collider = |body: Body| Collider {
            shape: Shape::Box {
                half_extents: [0.5; 3],
            },
            body,
            layer: None,
            sensor: false,
        };
        let scaled = world.spawn();
        world
            .insert(
                scaled,
                Transform {
                    scale: [2.0, 1.0, 1.0],
                    ..Transform::default()
                },
            )
            .unwrap();
        world.insert(scaled, collider(Body::new_static())).unwrap();
        let parent = world.spawn();
        world
            .insert(
                parent,
                Transform {
                    scale: [3.0; 3],
                    ..Transform::default()
                },
            )
            .unwrap();
        let child = world.spawn();
        world.insert(child, Transform::default()).unwrap();
        world
            .insert(child, collider(Body::new_kinematic()))
            .unwrap();
        world.insert(child, Parent(parent)).unwrap();
        let unit = world.spawn();
        world.insert(unit, Transform::default()).unwrap();
        world.insert(unit, collider(Body::new_static())).unwrap();

        for _ in 0..2 {
            report_scaled_colliders(&mut world);
        }
        let reported = world.resource_mut::<Diagnostics>().unwrap().take();
        let codes: Vec<_> = reported.iter().map(|d| d.code).collect();
        assert_eq!(
            codes,
            [code::COLLIDER_SCALE_IGNORED, code::COLLIDER_SCALE_IGNORED],
            "{reported:?}"
        );
    }

    fn world_with_collider(shape: Shape, body: Body) -> World {
        let mut world = World::new();
        world.insert_resource(Diagnostics::default());
        let id = world.spawn();
        world
            .insert(
                id,
                Collider {
                    shape,
                    body,
                    layer: None,
                    sensor: false,
                },
            )
            .unwrap();
        world
    }

    fn reported_codes(world: &mut World) -> Vec<ludion_core::diagnostics::DiagnosticCode> {
        let reported = world.resource_mut::<Diagnostics>().unwrap().take();
        reported.iter().map(|d| d.code).collect()
    }

    #[test]
    fn a_solver_collider_without_a_physics_step_reports_l1261_once() {
        let mut world = world_with_collider(
            Shape::Sphere { radius: 0.5 },
            Body::Rigid(RigidBody::default()),
        );
        for _ in 0..3 {
            report_unrun_colliders(&mut world, false, false);
        }
        assert_eq!(
            reported_codes(&mut world),
            [code::COLLIDER_NO_PHYSICS_SCENE]
        );
        let mut installed = world_with_collider(
            Shape::Sphere { radius: 0.5 },
            Body::Rigid(RigidBody::default()),
        );
        report_unrun_colliders(&mut installed, true, false);
        assert!(reported_codes(&mut installed).is_empty());
    }

    fn world_with_thrust_motor(collider: Option<Collider>) -> (World, EntityId) {
        let mut world = World::new();
        world.insert_resource(Diagnostics::default());
        let id = world.spawn();
        world
            .insert(id, ludion_physics::ThrustMotor::default())
            .unwrap();
        if let Some(collider) = collider {
            world.insert(id, collider).unwrap();
        }
        (world, id)
    }

    fn kinematic_sphere() -> Collider {
        Collider {
            shape: Shape::Sphere { radius: 0.5 },
            body: Body::new_kinematic(),
            layer: None,
            sensor: false,
        }
    }

    #[test]
    fn a_healthy_thrust_motor_reports_nothing() {
        let (mut world, _) = world_with_thrust_motor(Some(kinematic_sphere()));
        report_thrust_motors(&mut world, true);
        assert!(reported_codes(&mut world).is_empty());
        let mut bare = World::new();
        bare.insert_resource(Diagnostics::default());
        report_thrust_motors(&mut bare, false);
        assert!(reported_codes(&mut bare).is_empty());
    }

    #[test]
    fn a_thrust_motor_with_no_collider_reports_l1791_once() {
        let (mut world, _) = world_with_thrust_motor(None);
        for _ in 0..3 {
            report_thrust_motors(&mut world, true);
        }
        assert_eq!(reported_codes(&mut world), [code::THRUST_MOTOR_NO_COLLIDER]);
    }

    #[test]
    fn a_thrust_motor_beside_a_character_motor_reports_l1791() {
        let (mut world, id) = world_with_thrust_motor(Some(kinematic_sphere()));
        world.insert(id, CharacterMotor::default()).unwrap();
        report_thrust_motors(&mut world, true);
        assert_eq!(reported_codes(&mut world), [code::THRUST_MOTOR_NO_COLLIDER]);
    }

    #[test]
    fn a_thrust_motor_without_a_physics_step_reports_l1792_once_per_world() {
        let (mut world, _) = world_with_thrust_motor(Some(kinematic_sphere()));
        let other = world.spawn();
        world
            .insert(other, ludion_physics::ThrustMotor::default())
            .unwrap();
        world.insert(other, kinematic_sphere()).unwrap();
        for _ in 0..3 {
            report_thrust_motors(&mut world, false);
        }
        assert_eq!(
            reported_codes(&mut world),
            [code::THRUST_MOTOR_NO_PHYSICS_SCENE]
        );
    }

    #[test]
    fn a_parented_thrust_motor_reports_l1793_once() {
        let (mut world, id) = world_with_thrust_motor(Some(kinematic_sphere()));
        let parent = world.spawn();
        world.insert(id, Parent(parent)).unwrap();
        for _ in 0..3 {
            report_thrust_motors(&mut world, true);
        }
        assert_eq!(reported_codes(&mut world), [code::THRUST_MOTOR_PARENTED]);
    }

    #[test]
    fn an_out_of_range_thrust_motor_reports_l1790_once() {
        let (mut world, id) = world_with_thrust_motor(Some(kinematic_sphere()));
        world
            .get_mut::<ludion_physics::ThrustMotor>(id)
            .unwrap()
            .unwrap()
            .drag = -1.0;
        for _ in 0..3 {
            report_thrust_motors(&mut world, true);
        }
        assert_eq!(reported_codes(&mut world), [code::THRUST_MOTOR_INVALID]);
    }

    #[test]
    fn a_non_finite_thrust_motor_field_reports_l1790_once_naming_the_field() {
        type Set = fn(&mut ludion_physics::ThrustMotor);
        let cases: [(&str, Set); 2] = [
            ("drag", |motor| motor.drag = f32::NAN),
            ("acceleration", |motor| motor.acceleration = f32::INFINITY),
        ];
        for (field, set) in cases {
            let (mut world, id) = world_with_thrust_motor(Some(kinematic_sphere()));
            set(world
                .get_mut::<ludion_physics::ThrustMotor>(id)
                .unwrap()
                .unwrap());
            for _ in 0..3 {
                report_thrust_motors(&mut world, true);
            }
            let reported = world.resource_mut::<Diagnostics>().unwrap().take();
            assert_eq!(reported.len(), 1, "{field}: {reported:?}");
            assert_eq!(reported[0].code, code::THRUST_MOTOR_INVALID);
            assert!(
                reported[0].message.contains(&format!("`{field}`")),
                "{field}: {}",
                reported[0].message
            );
        }
    }

    #[test]
    fn a_2d_collider_without_a_spatial_index_reports_l1262_once() {
        let mut world = world_with_collider(Shape::Circle { radius: 0.5 }, Body::new_static());
        for _ in 0..3 {
            report_unrun_colliders(&mut world, false, true);
        }
        assert_eq!(
            reported_codes(&mut world),
            [code::COLLIDER_NO_SPATIAL_INDEX]
        );

        let mut bare = world_with_collider(Shape::Circle { radius: 0.5 }, Body::new_static());
        report_unrun_colliders(&mut bare, false, false);
        assert!(reported_codes(&mut bare).is_empty(), "no game systems");

        let mut indexed = world_with_collider(Shape::Circle { radius: 0.5 }, Body::new_static());
        indexed.insert_resource(ludion_spatial::SpatialIndex::default());
        report_unrun_colliders(&mut indexed, false, true);
        assert!(reported_codes(&mut indexed).is_empty());
    }

    #[test]
    fn an_undeclared_layer_reports_once_naming_the_entity_and_the_nearest_layer() {
        let mut world = World::new();
        world.insert_resource(Diagnostics::default());
        let entity = world.spawn();
        world
            .insert(entity, Transform::default())
            .expect("a fresh entity accepts a pose");
        world
            .insert(entity, Name("torso".to_string()))
            .expect("a fresh entity accepts a name");
        world
            .insert(
                entity,
                Collider {
                    shape: Shape::Sphere { radius: 0.5 },
                    body: Body::Rigid(RigidBody::default()),
                    layer: Some("dumy".to_string()),
                    sensor: false,
                },
            )
            .expect("a fresh entity accepts a collider");

        let mut schedule = Schedule::new();
        ludion_physics::install::<Transform, TransformHierarchy>(
            &mut schedule,
            settings(&physics_with_layers(vec![layer("dummy", &["dummy"])])),
        );
        for frame in 0..3 {
            schedule.run(
                &mut world,
                &SystemCtx::new(FrameIndex::new(frame), TickRate::DEFAULT),
            );
            report_rejections(&mut world);
        }

        let reported = world
            .resource_mut::<Diagnostics>()
            .expect("inserted above")
            .take();
        assert_eq!(reported.len(), 1, "{reported:?}");
        let (reported_code, message) = (&reported[0].code, &reported[0].message);
        assert_eq!(*reported_code, code::COLLIDER_LAYER_UNKNOWN);
        assert!(message.contains("torso"), "{message}");
        assert!(message.contains("dummy"), "{message}");
        assert!(
            message.ends_with("until its Collider or the scene's physics.layers changes"),
            "{message}"
        );
    }

    /// The rejection latch is keyed by [`Name`] within a scene, so two entities sharing a name
    /// report one line between them; fixing one surfaces the other on the next run.
    #[test]
    fn two_entities_sharing_a_name_report_one_rejection() {
        let mut world = World::new();
        world.insert_resource(Diagnostics::default());
        let degenerate = || Collider {
            shape: Shape::Convex {
                points: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]],
            },
            body: Body::Rigid(RigidBody::default()),
            layer: None,
            sensor: false,
        };
        for _ in 0..2 {
            let entity = world.spawn();
            world
                .insert(entity, Transform::default())
                .expect("a fresh entity accepts a pose");
            world
                .insert(entity, Name("twin".to_string()))
                .expect("a fresh entity accepts a name");
            world
                .insert(entity, degenerate())
                .expect("a fresh entity accepts a collider");
        }

        let mut schedule = Schedule::new();
        ludion_physics::install::<Transform, TransformHierarchy>(&mut schedule, PhysicsSpace::Free);
        schedule.run(
            &mut world,
            &SystemCtx::new(FrameIndex::new(0), TickRate::DEFAULT),
        );
        report_rejections(&mut world);

        let reported = world
            .resource_mut::<Diagnostics>()
            .expect("inserted above")
            .take();
        assert_eq!(
            reported.len(),
            1,
            "two entities named `twin` share one line: {reported:?}"
        );
        assert!(reported[0].message.contains("twin"), "{reported:?}");
    }

    /// `L3035`'s message names which of `a`/`b` went missing, its id, and whether it is dead: a
    /// despawned `b` reports itself, not the
    /// old unspecific "`a` or `b`" wording.
    #[test]
    fn a_missing_joint_body_names_which_side_and_that_it_is_dead() {
        let mut world = World::new();
        world.insert_resource(Diagnostics::default());

        let anchor = world.spawn();
        world
            .insert(anchor, Transform::default())
            .expect("a fresh entity accepts a pose");
        world
            .insert(
                anchor,
                Collider {
                    shape: Shape::Sphere { radius: 0.1 },
                    body: Body::new_static(),
                    layer: None,
                    sensor: false,
                },
            )
            .expect("a fresh entity accepts a collider");

        let bob = world.spawn();
        world
            .insert(bob, Transform::default())
            .expect("a fresh entity accepts a pose");
        world
            .insert(
                bob,
                Collider {
                    shape: Shape::Sphere { radius: 0.1 },
                    body: Body::Rigid(RigidBody::default()),
                    layer: None,
                    sensor: false,
                },
            )
            .expect("a fresh entity accepts a collider");

        let carrier = world.spawn();
        world
            .insert(
                carrier,
                Joint {
                    a: anchor,
                    b: bob,
                    kind: JointKind::Fixed {},
                    anchor: [0.0; 3],
                    break_impulse: None,
                    collide: false,
                    zero: None,
                },
            )
            .expect("a fresh entity accepts a joint");

        let mut schedule = Schedule::new();
        ludion_physics::install::<Transform, TransformHierarchy>(&mut schedule, PhysicsSpace::Free);
        schedule.run(
            &mut world,
            &SystemCtx::new(FrameIndex::new(0), TickRate::DEFAULT),
        );

        world.despawn(bob).expect("a live entity despawns");
        schedule.run(
            &mut world,
            &SystemCtx::new(FrameIndex::new(1), TickRate::DEFAULT),
        );
        report_missing_joints(&mut world);

        let reported = world
            .resource_mut::<Diagnostics>()
            .expect("inserted above")
            .take();
        assert_eq!(reported.len(), 1, "{reported:?}");
        let (reported_code, message) = (&reported[0].code, &reported[0].message);
        assert_eq!(*reported_code, code::JOINT_BODY_MISSING);
        assert!(message.contains(&format!("`b` ({bob})")), "{message}");
        assert!(message.contains("is dead"), "{message}");
    }

    /// A `space: planar` scene must simulate the same under a bare host (`bare_driver`,
    /// what `render`/`sweep` build) as under a full `Engine` — the off-plane axis is locked from
    /// [`ludion_spatial::Plane::of`]'s default, not from a host installing a `Plane` resource.
    ///
    /// Compares the rigid box's `Transform` per tick rather than the full `WorldHash`: the engine
    /// projects each entity's `name:` into a `Name` component (`instantiate_named_world`) that a
    /// bare host's raw `ludion_scene::instantiate` never adds, which would move the hash for a
    /// reason that has nothing to do with physics. The box is entity index 1 (the floor is 0) — a
    /// fresh world's slot order is scene document order on both sides, so the same `EntityId`
    /// names the same body in both.
    #[test]
    fn a_planar_scene_simulates_the_same_under_bare_and_engine_hosts() {
        use crate::{Engine, builtin_registry};
        use ludion_core::ids::EntityId;
        use std::collections::BTreeSet;

        const TICKS: usize = 120;
        let mut text = String::from(
            "format: 1\nseed: 7\nphysics:\n  space: planar\n  gravity:\n    - 2.0\n    - -9.81\n    - 0.0\nentities:\n",
        );
        text.push_str("  - name: floor\n    components:\n      Transform:\n");
        text.push_str("        translation:\n          - 0.0\n          - -0.5\n          - 0.0\n");
        text.push_str("        rotation:\n          - 0.0\n          - 0.0\n          - 0.0\n");
        text.push_str(
            "      Collider:\n        shape:\n          box:\n            half_extents:\n              - 20.0\n              - 0.5\n              - 20.0\n        body: static\n",
        );
        text.push_str("  - name: box\n    components:\n      Transform:\n");
        text.push_str("        translation:\n          - 0.0\n          - 2.0\n          - 0.0\n");
        text.push_str("        rotation:\n          - 0.0\n          - 0.0\n          - 0.0\n");
        text.push_str(
            "      Collider:\n        shape:\n          box:\n            half_extents:\n              - 0.5\n              - 0.5\n              - 0.5\n",
        );
        text.push_str(
            "        body:\n          rigid:\n            mass: 1.0\n            friction: 0.5\n            restitution: 0.25\n      Velocity: {}\n",
        );

        let registry = builtin_registry();
        let parsed = ludion_scene::check(&text, &registry).expect("scene checks");
        let box_entity = EntityId::new(1, 0);

        let dir = std::env::temp_dir().join(format!(
            "ludion-scene-physics-bare-vs-engine-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut engine = Engine::builder()
            .project_root(dir)
            .build()
            .expect("engine boots");
        engine.load_inline_scene(&text).unwrap();
        let mut engine_trace = Vec::with_capacity(TICKS);
        for _ in 0..TICKS {
            engine.advance_live();
            let transform = engine
                .world()
                .get::<Transform>(box_entity)
                .expect("a live entity")
                .copied()
                .expect("the box has a Transform");
            engine_trace.push(transform);
        }

        let world = ludion_scene::instantiate(&parsed, &registry).expect("instantiates");
        let mut driver = bare_driver(world, &parsed, std::path::Path::new("."), false);
        let mut bare_trace = Vec::with_capacity(TICKS);
        for _ in 0..TICKS {
            driver.run_ticks(1);
            let transform = driver
                .world()
                .get::<Transform>(box_entity)
                .expect("a live entity")
                .copied()
                .expect("the box has a Transform");
            bare_trace.push(transform);
        }

        let distinct: BTreeSet<[u32; 3]> = engine_trace
            .iter()
            .map(|t| t.translation.map(f32::to_bits))
            .collect();
        assert!(
            distinct.len() >= 100,
            "trace too flat to prove anything: {} distinct of {TICKS}",
            distinct.len()
        );
        assert!(
            bare_trace
                .iter()
                .all(|t| t.translation[1] == bare_trace[0].translation[1]),
            "a planar scene's off-plane axis must stay locked on a bare host: {:?}",
            bare_trace
                .iter()
                .map(|t| t.translation[1])
                .collect::<Vec<_>>()
        );

        assert_eq!(
            engine_trace, bare_trace,
            "a planar scene's rigid box must simulate the same under bare and engine hosts"
        );
    }
}
