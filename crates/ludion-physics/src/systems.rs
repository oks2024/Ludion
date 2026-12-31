//! The system triple and the one verb that registers it.

use std::any::TypeId;
use std::collections::BTreeSet;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::Arc;

use ludion_core::codes::code;
use ludion_core::diagnostics::{Diagnostic, DiagnosticCode};
use ludion_core::ids::EntityId;
use ludion_core::time::{FrameIndex, GameClock, TickRate};
use ludion_ecs::{Parent, Schedule, SystemCtx, World};
use ludion_spatial::{Body, Collider, Joint, JointMotor, Plane, Shape, Velocity};

use crate::PhysicsPose;
use crate::layer_set::{LayerSet, QueryLayers};
use crate::meshes::ColliderMeshes;
use crate::meshes::TriangleMesh;
use crate::motor::{
    CharacterMotor, CharacterMotorState, check_in_force, check_postures, in_force, lying_centre,
    lying_rotation, motor_invalid, posture_unknown, yaw_of,
};
use crate::surface_tag::{CellSurfaces, SurfaceOverlay, SurfaceTable, SurfaceTag};
use crate::terrain::{Terrain, TerrainGrids};
use crate::world::{
    DEFAULT_GRAVITY, MeshInput, PhysicsWorld, ShapeAsset, ShapeRejection, mesh_hash_of,
};
use ludion_spatial::ParentPose;

/// The registration name of the system that pushes authored state into the solver.
pub const WRITE: &str = "physics_write";
/// The registration name of the system that advances the solver by one fixed timestep.
pub const STEP: &str = "physics_step";
/// The registration name of the system that writes the solver's result back into components.
pub const MIRROR: &str = "physics_mirror";

/// Whether the world's [`Plane`] constrains the bodies physics creates.
///
/// The choice is made at the [`install`] call because it cannot be inferred: a host installs a
/// `Plane` resource whether or not the game is two-dimensional, and the default `Plane::Xz` locks
/// the world `y` axis — the one gravity points down. Inferring "plane present ⇒ planar" would
/// therefore turn a 3D pile into a pile that never falls, with nothing to read that says why.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PhysicsSpace {
    /// Full three-dimensional motion: the engine's [`Plane`] contributes no locks, and a body moves
    /// and tumbles on every axis. The launcher and ragdoll case, and how a 3D game opts out of a
    /// `Plane` its host installed anyway. A body's own
    /// [`AxisLock`](ludion_spatial::AxisLock) still applies.
    Free,
    /// The world's [`Plane`] locks the off-plane translation axis and the two in-plane rotation
    /// axes on every rigid body, leaving rotation about the plane normal free — so a 2D game is the
    /// 3D solver with axis locks rather than a second engine. With no `Plane` resource in the world
    /// this is indistinguishable from [`Free`](PhysicsSpace::Free): there is no plane to lock
    /// against.
    Planar,
}

/// The default number of solver position-correction iterations per step — the pinned rapier
/// build's own default (`IntegrationParameters::default().num_solver_iterations`), pinned again
/// here by a unit test in `world.rs` so a pin upgrade that changes it fails loudly.
pub const DEFAULT_SOLVER_ITERATIONS: u32 = 4;
/// The default number of internal stabilization iterations per step — the pinned rapier build's
/// own default (`IntegrationParameters::default().num_internal_stabilization_iterations`).
pub const DEFAULT_STABILIZATION_ITERATIONS: u32 = 1;
/// The scene-wide default for [`RigidBody::sleep_after_ticks`](ludion_spatial::RigidBody), used by
/// any rigid body that omits its own.
pub const DEFAULT_SLEEP_AFTER_TICKS: u32 = 30;

/// The most layers a [`CollisionLayers`] table can hold, `default` included: one per bit of a mask.
pub const MAX_COLLISION_LAYERS: usize = 32;

/// A scene's collision-layer table as the solver reads it: the layer names, `default` first, and for
/// each the bitmask of layers it never collides with.
///
/// The masks are already symmetric — bit `j` of layer `i`'s mask is set when either layer ignores the
/// other — which is the shape `ludion_scene::LayerMatrix` resolves, so a host maps one onto the
/// other without this crate learning what a scene is. A layer's index is its bit position.
///
/// # Example
/// ```
/// use ludion_physics::CollisionLayers;
///
/// // `default` (bit 0) and `ghost` (bit 1), with `ghost` ignoring `default`.
/// let layers = CollisionLayers::new(
///     vec!["default".to_string(), "ghost".to_string()],
///     vec![0b10, 0b01],
/// );
/// assert_eq!(layers.index_of("ghost"), Some(1));
/// assert_eq!(layers.index_of("ghots"), None);
/// assert_eq!(layers.names(), ["default", "ghost"]);
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CollisionLayers {
    names: Vec<String>,
    ignores: Vec<u32>,
}

impl CollisionLayers {
    /// A table over `names` (`default` first) with `ignores[i]` the symmetric ignore mask of layer
    /// `i`. Both lists must be the same length and hold at most 32 layers (one per bit of the
    /// mask); a table that breaks either is a host bug, not scene data, and panics.
    ///
    /// # Panics
    /// When the lists differ in length or name more than [`MAX_COLLISION_LAYERS`] layers.
    pub fn new(names: Vec<String>, ignores: Vec<u32>) -> Self {
        assert_eq!(names.len(), ignores.len(), "one ignore mask per layer name");
        assert!(
            names.len() <= MAX_COLLISION_LAYERS,
            "a collision-layer table holds at most {MAX_COLLISION_LAYERS} layers (`default` included), got {}",
            names.len()
        );
        debug_assert_eq!(names.first().map(String::as_str), Some("default"));
        CollisionLayers { names, ignores }
    }

    /// The index (bit position) of `name`, or `None` when the table does not declare it.
    pub fn index_of(&self, name: &str) -> Option<usize> {
        self.names.iter().position(|candidate| candidate == name)
    }

    /// Every layer name, `default` first.
    pub fn names(&self) -> &[String] {
        &self.names
    }

    pub(crate) fn ignores_mask(&self, index: usize) -> u32 {
        self.ignores[index]
    }
}

/// The solver tunables a scene's `physics:` block sets: the space, gravity, the solver and
/// stabilization iteration counts, the scene-wide sleep default, and the collision-layer table.
///
/// Built from [`PhysicsSpace`] alone via [`From`], or with gravity, the iteration counts and sleep
/// default overridden. [`PhysicsWorld::apply_settings`](crate::PhysicsWorld::apply_settings)
/// re-applies gravity and the two iteration counts to the solver every tick, so editing them takes
/// effect without recreating any body. The space (and the plane's axis locks) and each body's
/// resolved sleep default are creation-time only: they are baked in when the body is created and do
/// not move if the settings change afterward. The layer table is re-applied when it changes: every
/// body's collision groups follow it, and a body whose layer it stops declaring is dropped.
#[derive(Clone, Debug, PartialEq)]
pub struct PhysicsSettings {
    /// The space new rigid bodies are created in.
    pub space: PhysicsSpace,
    /// The constant acceleration applied to every rigid body. A top-down game sets zero.
    pub gravity: [f32; 3],
    /// `rapier`'s `num_solver_iterations` (`1..=64`).
    pub solver_iterations: u32,
    /// `rapier`'s `num_internal_stabilization_iterations` (`1..=64`).
    pub stabilization_iterations: u32,
    /// The scene-wide default for a rigid body that omits its own `sleep_after_ticks`.
    pub sleep_after_ticks: u32,
    /// The declared collision layers, or `None` for a scene declaring none: every collider then
    /// keeps the solver's default groups and only `default` (or no `layer`) is a valid layer name.
    pub layers: Option<CollisionLayers>,
    /// The declared surfaces, or `None` for a scene declaring none: hits then report no surface.
    pub surfaces: Option<SurfaceTable>,
}

impl PhysicsSettings {
    /// `space` with every other tunable at its pinned default.
    pub fn new(space: PhysicsSpace) -> Self {
        PhysicsSettings {
            space,
            gravity: DEFAULT_GRAVITY,
            solver_iterations: DEFAULT_SOLVER_ITERATIONS,
            stabilization_iterations: DEFAULT_STABILIZATION_ITERATIONS,
            sleep_after_ticks: DEFAULT_SLEEP_AFTER_TICKS,
            layers: None,
            surfaces: None,
        }
    }
}

impl From<PhysicsSpace> for PhysicsSettings {
    fn from(space: PhysicsSpace) -> Self {
        PhysicsSettings::new(space)
    }
}

/// Appends the whole physics tick — [`WRITE`], [`STEP`], [`MIRROR`] — to `schedule`, in that
/// order, at the position the game chooses, simulating under `settings`.
///
/// # Why one verb and not three
///
/// The three systems are order-critical and a wrong order fails *silently*: mirror before step
/// writes back last tick's pose, write after step throws this tick's contacts away. Neither
/// produces an error — just a simulation that is subtly wrong and reproducibly so. Registering
/// them as one verb makes the order unstatable rather than merely documented, which is the
/// `spatial::rebuild` precedent without its footgun.
///
/// `P` is the game's position component: the whole coupling between this crate and a game's data
/// is [`PhysicsPose`]'s four methods, which is why `ludion-physics` does not depend on the engine.
/// Register the game's own systems **before** this call if they write velocities, teleport
/// bodies or queue impulses ([`PhysicsWorld::apply_impulse`] and its siblings), and after it if
/// they read the result.
///
/// The [`PhysicsWorld`] resource appears on the first tick that claims an entity (see
/// [`claims`]), at the schedule's tick rate, with the plane [`space`](PhysicsSpace) asks for.
/// Until then nothing is allocated and [`STEP`]/[`MIRROR`] are no-ops, so a game that registers
/// this verb and never authors a rigid body pays one query per tick and nothing else.
///
/// # Example
/// ```
/// use ludion_ecs::Schedule;
/// use ludion_physics::{NoParent, install, MIRROR, PhysicsSpace, STEP, WRITE};
/// # use ludion_physics::PhysicsPose;
/// # use schemars::JsonSchema;
/// # use serde::{Deserialize, Serialize};
/// # #[derive(Serialize, Deserialize, JsonSchema)]
/// # struct Pose { translation: [f32; 3], rotation: [f32; 4] }
/// # impl PhysicsPose for Pose {
/// #     fn translation(&self) -> [f32; 3] { self.translation }
/// #     fn set_translation(&mut self, t: [f32; 3]) { self.translation = t; }
/// #     fn rotation_quat(&self) -> [f32; 4] { self.rotation }
/// #     fn set_rotation_quat(&mut self, r: [f32; 4]) { self.rotation = r; }
/// # }
/// let mut schedule = Schedule::new();
/// install::<Pose, NoParent>(&mut schedule, PhysicsSpace::Free);
/// assert_eq!(schedule.system_names().collect::<Vec<_>>(), vec![WRITE, STEP, MIRROR]);
/// ```
pub fn install<P: PhysicsPose, R: ParentPose>(
    schedule: &mut Schedule,
    settings: impl Into<PhysicsSettings>,
) {
    let settings = settings.into();
    schedule
        .add_system_shared(
            WRITE,
            Arc::new(move |world: &mut World, ctx: &SystemCtx| {
                write::<P, R>(world, ctx, &settings)
            }),
        )
        .add_system(STEP, step)
        .add_system(MIRROR, mirror::<P>);
}

/// Whether physics owns `collider`, and therefore the exact complement of what
/// [`spatial::rebuild`](ludion_spatial::spatial::rebuild) skips: a 3D shape, or a `rigid` body of
/// any shape.
///
/// **Two tiers, not two ways.** `spatial::*` answers "what is near this point on the plane this
/// frame" with no bodies and no solver; `physics::*` simulates. An entity is in one tier or the
/// other and never both, and the two predicates are complementary rather than merely disjoint, so
/// a collider cannot fall through the gap either. In practice: a `circle` or `aabb` reaches the
/// solver only when its body is `rigid` — the plane-locked 2D-physics case — and a *static* or
/// *kinematic* in-plane collider is `ludion-spatial`'s, which is why a physics scene's level
/// geometry is authored with 3D shapes (`box`, `heightfield`, `convex`) rather than `aabb`.
///
/// # Example
/// ```
/// use ludion_physics::claims;
/// use ludion_spatial::{Body, Collider, RigidBody, Shape};
///
/// let wall = Collider { shape: Shape::Aabb { half_extents: [1.0, 1.0] }, body: Body::new_static(), layer: None, sensor: false };
/// assert!(!claims(&wall)); // the 2D index owns it
///
/// let crate_ = Collider { shape: Shape::Box { half_extents: [0.5; 3] }, body: Body::new_static(), layer: None, sensor: false };
/// assert!(claims(&crate_)); // a 3D shape is never in the 2D index
///
/// let puck = Collider {
///     shape: Shape::Circle { radius: 0.5 },
///     body: Body::Rigid(RigidBody::default()),
///     layer: None,
///     sensor: false,
/// };
/// assert!(claims(&puck)); // a rigid body is never in the 2D index
/// ```
pub fn claims(collider: &Collider) -> bool {
    collider.is_solver_owned()
}

/// One claimed entity this tick: its id, pose, and — only when its `Collider` is stale — the new
/// `Collider` to [`rebuild`](PhysicsWorld::rebuild) from.
/// The resolved [`MeshInput`] rides along, for every path that builds a body.
type Claimed = (EntityId, [f32; 3], [f32; 4], Option<Collider>, MeshInput);

/// A fault the write pass found before any shape is built, for the rejection queue.
type Rejection = (EntityId, DiagnosticCode, String);

/// The mesh a collider's shape needs from the library: `Ok(None)` for a shape that is not a `mesh`.
fn resolve_mesh(meshes: Option<&mut ColliderMeshes>, collider: &Collider) -> MeshInput {
    let Shape::Mesh { path } = &collider.shape else {
        return Ok(None);
    };
    match meshes {
        Some(meshes) => meshes.get(path).map(|mesh| Some(ShapeAsset::Mesh(mesh))),
        None => Err(Diagnostic::new(
            code::COLLIDER_MESH_UNAVAILABLE,
            "no collider-mesh library is installed on this world; the host installs one at load",
        )),
    }
}

/// The kinematic bodies a game asked to teleport this tick, drained by [`WRITE`] every run; never
/// hashed or snapshotted. Filled by [`teleport_kinematic`].
#[derive(Debug, Default)]
pub struct KinematicTeleports(BTreeSet<EntityId>);

/// Teleports a kinematic body: the next physics write places it at its pose component with zero
/// velocity, instead of driving it there over the tick.
///
/// A driven kinematic body carries what rests on it (and flings it when it jumps far in one tick);
/// a teleport leaves riders behind, not launched. A no-op in a world without a [`PhysicsWorld`], and
/// a rigid or static body ignores it (a rigid body's pose write already is a teleport). Call it
/// from a system registered before [`install`], after writing the pose. A call from a system
/// scheduled after the physics write (presentation, say) only takes effect next tick, and a
/// snapshot does not carry it.
///
/// # Example
/// ```
/// use ludion_ecs::World;
/// use ludion_physics::{KinematicTeleports, teleport_kinematic};
///
/// let mut world = World::new();
/// let entity = world.spawn();
/// teleport_kinematic(&mut world, entity); // no physics world: nothing is recorded
/// assert!(world.resource::<KinematicTeleports>().is_none());
/// ```
pub fn teleport_kinematic(world: &mut World, entity: EntityId) {
    if world.resource::<PhysicsWorld>().is_none() {
        return;
    }
    if let Some(KinematicTeleports(entities)) = world.resource_mut::<KinematicTeleports>() {
        entities.insert(entity);
    } else {
        world.insert_resource(KinematicTeleports(BTreeSet::from([entity])));
    }
}

/// Each of `entities` with its ECS spawn rank (`u64::MAX` for one the world does not know),
/// entity-sorted: the one place a rank list is built, for the write and for a restore.
pub(crate) fn spawn_ranks(
    world: &World,
    entities: impl Iterator<Item = EntityId>,
) -> Vec<(EntityId, u64)> {
    let mut ranks: Vec<(EntityId, u64)> = entities
        .map(|entity| (entity, world.spawn_rank(entity).unwrap_or(u64::MAX)))
        .collect();
    ranks.sort_unstable();
    ranks
}

/// The live mesh colliders whose document tags triangles, entity-sorted.
fn tagged_meshes(live: &[Claimed]) -> Vec<(EntityId, Arc<TriangleMesh>)> {
    let mut tagged: Vec<(EntityId, Arc<TriangleMesh>)> = live
        .iter()
        .filter_map(|(entity, _, _, _, mesh)| match mesh {
            Ok(Some(ShapeAsset::Mesh(mesh))) if !mesh.triangle_surfaces.is_empty() => {
                Some((*entity, Arc::clone(mesh)))
            }
            _ => None,
        })
        .collect();
    tagged.sort_unstable_by_key(|(entity, _)| *entity);
    tagged
}

/// Makes `cells` the only row of `entity` in the entity-sorted table, or removes it.
pub(crate) fn place_cells(
    table: &mut Vec<(EntityId, Arc<CellSurfaces>)>,
    entity: EntityId,
    cells: Option<Arc<CellSurfaces>>,
) {
    let at = table.binary_search_by_key(&entity, |(e, _)| *e);
    match (at, cells) {
        (Ok(at), Some(cells)) => table[at].1 = cells,
        (Err(at), Some(cells)) => table.insert(at, (entity, cells)),
        (Ok(at), None) => {
            table.remove(at);
        }
        (Err(_), None) => {}
    }
}

/// Refills the physics world's face side tables from the asset libraries: the tagged meshes of the
/// entities' mesh colliders and the terrain's cells. A restore installs the [`ColliderMeshes`] and
/// [`TerrainGrids`] libraries after the tags are refreshed, so the engine calls this right after, and
/// a hit answers before the first write.
pub fn sync_mesh_surfaces(world: &mut World) {
    sync_terrain_cells(world);
    let live = world.resource_scope(|world, meshes: &mut Option<ColliderMeshes>| {
        let meshes = meshes.as_mut()?;
        let live: Vec<Claimed> = world
            .query_ids::<(&Collider,)>()
            .filter(|(_, (collider,))| claims(collider))
            .map(|(entity, (collider,))| {
                (
                    entity,
                    [0.0; 3],
                    [0.0, 0.0, 0.0, 1.0],
                    None,
                    resolve_mesh(Some(&mut *meshes), collider),
                )
            })
            .collect();
        Some(live)
    });
    let Some(live) = live else {
        return;
    };
    let tagged = tagged_meshes(&live);
    if let Some(physics) = world.resource_mut::<PhysicsWorld>() {
        physics.set_mesh_surfaces(&tagged);
    }
}

/// The terrain half of [`sync_mesh_surfaces`].
fn sync_terrain_cells(world: &mut World) {
    let Some((entity, source)) = world
        .resource::<PhysicsWorld>()
        .and_then(PhysicsWorld::terrain_source)
        .map(|(entity, source)| (entity, source.to_string()))
    else {
        return;
    };
    let Some(Ok(grid)) = world
        .resource_mut::<TerrainGrids>()
        .map(|grids| grids.get(&source))
    else {
        return;
    };
    if let Some(physics) = world.resource_mut::<PhysicsWorld>() {
        physics.set_terrain_cells(entity, grid.cells.clone());
    }
}

/// Everything [`write`] reads out of the world for one tick, gathered before any solver call so a
/// prime made at scene commit can be compared against what tick 1 would have fed the solver.
struct WriteInputs {
    teleports: BTreeSet<EntityId>,
    live: Vec<Claimed>,
    /// `live`'s entities with their spawn rank, entity-sorted; `retire` and the physics world's
    /// rank side table read it.
    ranks: Vec<(EntityId, u64)>,
    /// Every entity's `QueryLayers`, entity-sorted: the query-only side table.
    query_layers: Vec<(EntityId, LayerSet)>,
    /// Every entity's `SurfaceTag` name, entity-sorted: the surface side table.
    surface_tags: Vec<(EntityId, String)>,
    /// Every entity's integer-keyed `SurfaceTag.parts`, entity-sorted; entities with none are absent.
    surface_parts: Vec<(EntityId, Vec<(u32, String)>)>,
    /// Every entity's `SurfaceOverlay` (name, priority), entity-sorted.
    surface_overlays: Vec<(EntityId, String, i32)>,
    /// Every entity's `SurfaceTag.cells`, and the terrain's own cells in place of any authored on
    /// its entity; entity-sorted, entities with none absent.
    surface_cells: Vec<(EntityId, Arc<CellSurfaces>)>,
    /// Every live mesh collider whose document tags triangles, entity-sorted.
    mesh_surfaces: Vec<(EntityId, Arc<TriangleMesh>)>,
    rejections: Vec<Rejection>,
    velocities: Vec<(EntityId, Velocity)>,
    plane: Option<Plane>,
    joints: Vec<(EntityId, Joint)>,
    motors: Vec<(EntityId, JointMotor)>,
    /// Each live entity's own `Collider`, recorded only when there is no world yet: the cold
    /// create path reads it straight off the entity, so a prime must see it unchanged too.
    colliders: Vec<(EntityId, Collider)>,
}

/// Two resolved documents agree when they carry the same content hash, or failed with the same diagnostic.
fn mesh_input_eq(a: &MeshInput, b: &MeshInput) -> bool {
    match (a, b) {
        (Ok(_), Ok(_)) => mesh_hash_of(a) == mesh_hash_of(b),
        (Err(a), Err(b)) => a == b,
        _ => false,
    }
}

impl PartialEq for WriteInputs {
    fn eq(&self, other: &Self) -> bool {
        self.teleports == other.teleports
            && self.ranks == other.ranks
            && self.query_layers == other.query_layers
            && self.surface_tags == other.surface_tags
            && self.surface_parts == other.surface_parts
            && self.surface_overlays == other.surface_overlays
            && self.surface_cells == other.surface_cells
            && self.mesh_surfaces.len() == other.mesh_surfaces.len()
            && self
                .mesh_surfaces
                .iter()
                .zip(&other.mesh_surfaces)
                .all(|(a, b)| a.0 == b.0 && a.1.hash == b.1.hash)
            && self.live.len() == other.live.len()
            && self.live.iter().zip(&other.live).all(|(a, b)| {
                (a.0, a.1, a.2, &a.3) == (b.0, b.1, b.2, &b.3) && mesh_input_eq(&a.4, &b.4)
            })
            && self.rejections == other.rejections
            && self.velocities == other.velocities
            && self.plane == other.plane
            && self.joints == other.joints
            && self.motors == other.motors
            && self.colliders == other.colliders
    }
}

/// A scene's physics world, built and collision-detected at commit by [`prime`] and waiting for the
/// first [`WRITE`] to adopt it. A hidden resource until then: a game system on tick 1 sees no
/// [`PhysicsWorld`], exactly as in an unprimed world. Never hashed or snapshotted.
#[doc(hidden)]
pub struct PrimedPhysics {
    #[doc(hidden)]
    pub world: PhysicsWorld,
    inputs: WriteInputs,
    settings: PhysicsSettings,
    tick_rate: TickRate,
}

/// Reads the world's authored state for one write pass, or `None` when there is nothing to do: no
/// claimed entity, no write rejection, and no `physics` world yet. `physics` is the world as it stood
/// before this pass (`None` on tick 1): a collider is only marked stale against an existing body.
/// `consume_teleports` drains the [`KinematicTeleports`] record; a prime leaves it alone.
fn gather<P: PhysicsPose, R: ParentPose>(
    world: &mut World,
    physics: Option<&PhysicsWorld>,
    settings: &PhysicsSettings,
    consume_teleports: bool,
) -> Option<WriteInputs> {
    // First, before any early return, so the record never outlives the tick it was made in.
    let teleports = if consume_teleports {
        world
            .remove_resource::<KinematicTeleports>()
            .map(|KinematicTeleports(entities)| entities)
            .unwrap_or_default()
    } else {
        world
            .resource::<KinematicTeleports>()
            .map(|KinematicTeleports(entities)| entities.clone())
            .unwrap_or_default()
    };
    // Taken out for the query: resolving a mesh needs it mutably beside the query.
    let mut live = world.resource_scope(|world, meshes: &mut Option<ColliderMeshes>| {
        world
            .query_ids::<(&Collider, &P)>()
            .filter(|(_, (collider, _))| claims(collider))
            .map(|(entity, (collider, pose))| {
                let mesh = resolve_mesh(meshes.as_mut(), collider);
                let stale = physics
                    .is_some_and(|physics| physics.is_stale(entity, collider, mesh_hash_of(&mesh)));
                let source = stale.then(|| collider.clone());
                (
                    entity,
                    pose.translation(),
                    pose.rotation_quat(),
                    source,
                    mesh,
                )
            })
            .collect::<Vec<Claimed>>()
    });
    // A motor owns its entity's capsule: a `Collider` beside it is dropped, so the motor row below is
    // the only one. Reported (not retried per tick) through the rejection queue once a world exists.
    let motor_rows = motor_rows::<P>(world);
    let mut rejections = Vec::new();
    // `terrain` is the `Terrain` component's shape alone. An authored one never reaches the solver.
    live.retain(|(entity, ..)| {
        let authored = matches!(
            world.get::<Collider>(*entity),
            Ok(Some(c)) if matches!(c.shape, Shape::Terrain { .. })
        );
        if authored {
            rejections.push((
                *entity,
                code::TERRAIN_ENTITY,
                "a Collider cannot be a `terrain`, which only the Terrain component builds; \
                 the Collider is dropped until its shape changes"
                    .to_string(),
            ));
        }
        !authored
    });
    if !motor_rows.is_empty() {
        live.retain(|(entity, ..)| {
            let doubled = motor_rows.iter().any(|row| row.entity == *entity);
            if doubled {
                rejections.push((
                    *entity,
                    code::CHARACTER_MOTOR_WITH_COLLIDER,
                    "the entity carries a Collider beside its CharacterMotor; the motor owns its capsule".to_string(),
                ));
            }
            !doubled
        });
    }
    // Before the parent pass, which drops a parented static body.
    terrain_rows::<P>(world, physics, &motor_rows, &mut live, &mut rejections);
    // A pose relative to a parent is replaced by its world pose, and only a kinematic body may have
    // one: a rigid or static body under a parent is dropped from `live`, so `retire` below removes any
    // body it had. `entity_indices_with` records no query access, and a world with no `Parent` skips
    // the pass entirely.
    if world
        .entity_indices_with(TypeId::of::<Parent>())
        .next()
        .is_some()
    {
        live.retain_mut(|(entity, translation, rotation, _, _)| {
            let Some((world_translation, world_rotation)) = R::world_pose(world, *entity)
            else {
                return true;
            };
            if !matches!(world.get::<Collider>(*entity), Ok(Some(c)) if matches!(c.body, Body::Kinematic(_))) {
                return false;
            }
            (*translation, *rotation) = (world_translation, world_rotation);
            true
        });
    }
    // Motor rows join after the parent pass: a motor writes world-space feet, so it is never
    // re-derived from a parent. A row is built from the motor's synthesized collider, which stays
    // `Some` until the body exists.
    for row in motor_rows {
        if row.suspended {
            continue;
        }
        if let Some(posture) = &row.posture_fallback {
            rejections.push((
                row.entity,
                code::CHARACTER_MOTOR_POSTURE_FALLBACK,
                format!("its CharacterMotorState names posture `{posture}`, which the CharacterMotor does not declare"),
            ));
        }
        match row.collider {
            Err(reason) => rejections.push((row.entity, code::CHARACTER_MOTOR_INVALID, reason)),
            Ok(collider) => {
                let stale = physics.is_none_or(|physics| {
                    !physics.has_body(row.entity) || physics.is_stale(row.entity, &collider, None)
                });
                live.push((
                    row.entity,
                    row.centre,
                    row.rotation,
                    stale.then_some(collider),
                    Ok(None),
                ));
            }
        }
    }
    // Spawn rank, not slot value: rapier's whole call history follows this order, and a slot is
    // reused LIFO, so unrelated churn would otherwise permute it. Rank order equals slot order in
    // a freshly loaded scene.
    let ranks = spawn_ranks(world, live.iter().map(|(entity, ..)| *entity));
    live.sort_by_cached_key(|(entity, ..)| {
        (world.spawn_rank(*entity).unwrap_or(u64::MAX), *entity)
    });
    // Nothing claimed and no world yet: allocate nothing. A 2D game that registers this verb pays
    // the query and no more, and the resource only ever exists for a scene that has physics in it.
    if live.is_empty() && physics.is_none() && rejections.is_empty() {
        return None;
    }
    // A sorted side list rather than a map: the join binary-searches it by entity.
    let velocities: Vec<(EntityId, Velocity)> = world
        .query_ids::<(&Velocity,)>()
        .map(|(entity, (velocity,))| (entity, *velocity))
        .collect();

    // `PhysicsSpace::Free` reads no `Plane` at all: a game may build one whether or not it is
    // two-dimensional, so a 3D world must be able to ignore it rather than merely not have one.
    // `PhysicsSpace::Planar` reads `Plane::of` — an absent resource means `Plane::Xz` — so a bare
    // host (`ludion render`, `ludion sweep`) locks the same axis a game with no `Plane` resource
    // would, rather than applying no locks at all.
    let plane = match settings.space {
        PhysicsSpace::Free => None,
        PhysicsSpace::Planar => Some(Plane::of(world)),
    };
    let mut joints: Vec<(EntityId, Joint)> = world
        .query_ids::<(&Joint,)>()
        .map(|(entity, (joint,))| (entity, joint.clone()))
        .collect();
    joints.sort_by_key(|(entity, _)| (world.spawn_rank(*entity).unwrap_or(u64::MAX), *entity));
    let motors: Vec<(EntityId, JointMotor)> = world
        .query_ids::<(&JointMotor,)>()
        .map(|(entity, (motor,))| (entity, motor.clone()))
        .collect();
    let mut query_layers: Vec<(EntityId, LayerSet)> = world
        .query_ids::<(&QueryLayers,)>()
        .map(|(entity, (query,))| (entity, query.layers.clone()))
        .collect();
    query_layers.sort_unstable_by_key(|(entity, _)| *entity);
    let mut surface_tags: Vec<(EntityId, String)> = world
        .query_ids::<(&SurfaceTag,)>()
        .map(|(entity, (tag,))| (entity, tag.surface.clone()))
        .collect();
    surface_tags.sort_unstable_by_key(|(entity, _)| *entity);
    let mut surface_parts: Vec<(EntityId, Vec<(u32, String)>)> = world
        .query_ids::<(&SurfaceTag,)>()
        .map(|(entity, (tag,))| (entity, tag.index_parts()))
        .filter(|(_, parts)| !parts.is_empty())
        .collect();
    surface_parts.sort_unstable_by_key(|(entity, _)| *entity);
    let mut surface_overlays: Vec<(EntityId, String, i32)> = world
        .query_ids::<(&SurfaceOverlay,)>()
        .map(|(entity, (overlay,))| (entity, overlay.surface.clone(), overlay.priority))
        .collect();
    surface_overlays.sort_unstable_by_key(|(entity, _, _)| *entity);
    let mut surface_cells: Vec<(EntityId, Arc<CellSurfaces>)> = world
        .query_ids::<(&SurfaceTag,)>()
        .filter_map(|(entity, (tag,))| tag.cells.clone().map(|cells| (entity, Arc::new(cells))))
        .collect();
    surface_cells.sort_unstable_by_key(|(entity, _)| *entity);
    for (entity, _, _, _, asset) in &live {
        if let Ok(Some(ShapeAsset::Terrain(grid))) = asset {
            place_cells(&mut surface_cells, *entity, grid.cells.clone());
        }
    }
    let mesh_surfaces = tagged_meshes(&live);
    let colliders = if physics.is_none() {
        live.iter()
            .filter_map(|(entity, ..)| match world.get::<Collider>(*entity) {
                Ok(Some(collider)) => Some((*entity, collider.clone())),
                _ => None,
            })
            .collect()
    } else {
        Vec::new()
    };
    Some(WriteInputs {
        teleports,
        live,
        ranks,
        query_layers,
        surface_tags,
        surface_parts,
        surface_overlays,
        surface_cells,
        mesh_surfaces,
        rejections,
        velocities,
        plane,
        joints,
        motors,
        colliders,
    })
}

/// Claims the scene's one [`Terrain`] as a static body with a synthesized collider, like a motor's:
/// the lowest entity id wins, and a `Collider` beside it is dropped. The row carries the collider
/// until the body exists. A terrain that cannot be placed gets no row, so [`PhysicsWorld::retire`]
/// removes its body and its retry latch, and a repaired pose builds it again.
fn terrain_rows<P: PhysicsPose>(
    world: &mut World,
    physics: Option<&PhysicsWorld>,
    motor_rows: &[MotorRow],
    live: &mut Vec<Claimed>,
    rejections: &mut Vec<Rejection>,
) {
    // Without the pose in the join: a `Terrain` that has none still holds the scene's one place.
    let mut terrains: Vec<(EntityId, Terrain)> = world
        .query_ids::<(&Terrain,)>()
        .map(|(entity, (terrain,))| (entity, terrain.clone()))
        .collect();
    terrains.sort_unstable_by_key(|(entity, _)| *entity);
    let mut terrains = terrains.into_iter();
    let Some((entity, terrain)) = terrains.next() else {
        return;
    };
    for (later, _) in terrains {
        rejections.push((
            later,
            code::TERRAIN_DUPLICATE,
            "a scene holds one Terrain; only the lowest entity id gets a body".to_string(),
        ));
    }
    if motor_rows.iter().any(|row| row.entity == entity) {
        rejections.push((
            entity,
            code::TERRAIN_ENTITY,
            "the entity carries a CharacterMotor beside its Terrain; the Terrain gets no body \
             until the CharacterMotor is removed"
                .to_string(),
        ));
        return;
    }
    if matches!(world.get::<Parent>(entity), Ok(Some(_))) {
        rejections.push((
            entity,
            code::TERRAIN_ENTITY,
            "the entity carries a Parent beside its Terrain; the Terrain gets no body until the \
             Parent is removed"
                .to_string(),
        ));
        return;
    }
    let claimed = live.len();
    live.retain(|(other, ..)| *other != entity);
    if live.len() != claimed {
        rejections.push((
            entity,
            code::TERRAIN_ENTITY,
            "the entity carries a Collider beside its Terrain; the Collider is dropped until \
             it is removed"
                .to_string(),
        ));
    }
    let translation = match terrain_translation::<P>(world, entity) {
        Ok(translation) => translation,
        Err(reason) => {
            rejections.push((entity, code::TERRAIN_ENTITY, reason.to_string()));
            return;
        }
    };
    let asset = match world.resource_mut::<TerrainGrids>() {
        Some(grids) => grids
            .get(&terrain.source)
            .map(|grid| Some(ShapeAsset::Terrain(grid))),
        None => Err(Diagnostic::new(
            code::TERRAIN_UNAVAILABLE,
            "no terrain library is installed on this world; the host installs one at load",
        )),
    };
    let collider = Collider {
        shape: Shape::Terrain {
            source: terrain.source,
            edge_walls: terrain.edge_walls,
        },
        body: Body::new_static(),
        layer: None,
        sensor: false,
    };
    let stale = physics.is_none_or(|physics| {
        !physics.has_body(entity) || physics.is_stale(entity, &collider, mesh_hash_of(&asset))
    });
    // Identity, not the authored quaternion: the body never takes a rotation.
    live.push((
        entity,
        translation,
        [0.0, 0.0, 0.0, 1.0],
        stale.then_some(collider),
        asset,
    ));
}

/// Where `entity`'s terrain body goes, or why its pose cannot place one.
fn terrain_translation<P: PhysicsPose>(
    world: &World,
    entity: EntityId,
) -> Result<[f32; 3], &'static str> {
    let Ok(Some(pose)) = world.get::<P>(entity) else {
        return Err(
            "the entity has no Transform to place its Terrain at; the Terrain gets no body \
             until it has one",
        );
    };
    if pose.rotation_quat()[..3].iter().any(|c| c.abs() > 1e-6) {
        return Err(
            "a Terrain cannot be rotated; it gets no body until its Transform has \
             identity rotation",
        );
    }
    if pose.scale().iter().any(|s| (s - 1.0).abs() > 1e-6) {
        return Err(
            "a Terrain cannot be scaled; it gets no body until its Transform has \
             unit scale",
        );
    }
    Ok(pose.translation())
}

/// Pushes the gathered state into `physics`: retires what is gone, creates, rebuilds and pushes
/// bodies, then reconciles joints and motors.
fn apply(world: &World, physics: &mut PhysicsWorld, inputs: &WriteInputs) {
    for (entity, code, reason) in &inputs.rejections {
        physics.queue_rejection(ShapeRejection {
            entity: *entity,
            code: *code,
            reason: reason.clone(),
            related: Vec::new(),
        });
    }

    let gone: Vec<EntityId> = physics
        .retire(&inputs.ranks)
        .into_iter()
        .filter(|entity| !world.is_alive(*entity))
        .collect();
    physics.note_despawned(&gone);

    let velocities = &inputs.velocities;
    let teleports = &inputs.teleports;
    for (entity, translation, rotation, source, mesh) in &inputs.live {
        let (entity, translation, rotation) = (*entity, *translation, *rotation);
        let mesh = mesh.clone();
        let velocity = velocities
            .binary_search_by_key(&entity, |(candidate, _)| *candidate)
            .ok()
            .map(|index| velocities[index].1);
        if let Some(collider) = source {
            if physics.retune_in_place(entity, collider, mesh_hash_of(&mesh)) {
                physics.push(entity, translation, rotation, velocity);
                if teleports.contains(&entity) {
                    physics.snap_kinematic(entity, translation, rotation);
                }
            } else {
                physics.rebuild(entity, collider, translation, rotation, velocity, mesh);
            }
        } else if physics.has_body(entity) {
            physics.push(entity, translation, rotation, velocity);
            if teleports.contains(&entity) {
                physics.snap_kinematic(entity, translation, rotation);
            }
        } else if let Ok(Some(collider)) = world.get::<Collider>(entity) {
            physics.create(entity, collider, translation, rotation, velocity, mesh);
        }
    }

    physics.reconcile_joints(&inputs.joints);
    physics.drive_joints(&inputs.motors);
    physics.apply_queued_impulses();
}

/// Reconciles the body set with the colliders physics [`claims`] and pushes this tick's authored
/// state in.
///
/// Bodies are created, rebuilt, pushed and woken, and joints inserted, in ascending ECS **spawn
/// rank**, which unrelated spawn and despawn churn cannot reorder, so the creation-order handle
/// table (and with it rapier's whole call history) is reproducible from the scene alone. Blasts and
/// partner wakes follow spawn rank too, through a side table the write refreshes; retirement stays
/// in table order.
///
/// Tick 1 adopts the world [`prime`] built at commit when the inputs it gathers equal the prime's,
/// field for field; otherwise the prime is dropped and the world is built here.
fn write<P: PhysicsPose, R: ParentPose>(
    world: &mut World,
    ctx: &SystemCtx,
    settings: &PhysicsSettings,
) {
    // Taken out before the query so the staleness check can read it: `query_ids` borrows `world`
    // mutably, and a `PhysicsWorld` still living in `world`'s resources would not be readable at
    // the same time. A prime beside a live world is stray: dropped.
    // It stays out until the end on purpose: a panic in here drops it, and the next write builds
    // a new one from the components.
    let physics_taken = world.remove_resource::<PhysicsWorld>();
    let primed = world
        .remove_resource::<PrimedPhysics>()
        .filter(|_| physics_taken.is_none());
    let Some(inputs) = gather::<P, R>(world, physics_taken.as_ref(), settings, true) else {
        return;
    };
    let held = world.resource::<GameClock>().map(|clock| clock.held());
    let adopted = primed.and_then(|primed| {
        (primed.inputs == inputs
            && primed.settings == *settings
            && primed.tick_rate == ctx.time.rate())
        .then_some(primed.world)
    });
    if let Some(mut physics) = adopted {
        physics.note_pose_time(world);
        physics.last_write_frame = Some(ctx.frame.as_u64());
        physics.last_write_held = held;
        physics.sync_collider_owners(world);
        world.insert_resource(physics);
        return;
    }
    let mut physics = physics_taken
        .unwrap_or_else(|| PhysicsWorld::new(ctx.time.rate()).with_plane(inputs.plane));
    physics.carried.clear();
    physics.set_ranks(&inputs.ranks);
    physics.apply_settings(settings);
    physics.set_query_layers(&inputs.query_layers);
    physics.set_surface_tags(
        &inputs.surface_tags,
        &inputs.surface_parts,
        &inputs.surface_overlays,
        &inputs.surface_cells,
        &inputs.mesh_surfaces,
    );
    physics.note_pose_time(world);
    physics.last_write_frame = Some(ctx.frame.as_u64());
    physics.last_write_held = held;
    apply(world, &mut physics, &inputs);
    physics.sync_collider_owners(world);
    world.insert_resource(physics);
}

/// Builds the scene's physics world and runs its first collision detection now, so the first
/// [`WRITE`] only has to adopt it. Call it once a scene's entities exist and its settings are
/// known, before the first tick.
///
/// A pure cache: the first write gathers the same inputs a cold tick 1 would and adopts the world
/// only when they equal the ones it was built from — a game system that moved a body, set a
/// velocity or edited a collider on tick 1 sends the write down the cold path instead. WorldHash and
/// the tick's contacts are identical either way. A no-op when a [`PhysicsWorld`] or a prime
/// already exists, or when nothing is claimed. `settings` and `tick_rate` must be the ones the
/// [`install`] call and the schedule use, or the prime is dropped.
/// A panic in here leaves nothing behind: the [`PrimedPhysics`] is inserted last.
///
/// # Example
/// ```
/// use ludion_core::time::{FrameIndex, TickRate};
/// use ludion_ecs::World;
/// use ludion_physics::{NoParent, PhysicsSpace, PrimedPhysics, prime};
/// # use ludion_physics::PhysicsPose;
/// # use schemars::JsonSchema;
/// # use serde::{Deserialize, Serialize};
/// # #[derive(Serialize, Deserialize, JsonSchema)]
/// # struct Pose { translation: [f32; 3], rotation: [f32; 4] }
/// # impl PhysicsPose for Pose {
/// #     fn translation(&self) -> [f32; 3] { self.translation }
/// #     fn set_translation(&mut self, t: [f32; 3]) { self.translation = t; }
/// #     fn rotation_quat(&self) -> [f32; 4] { self.rotation }
/// #     fn set_rotation_quat(&mut self, r: [f32; 4]) { self.rotation = r; }
/// # }
/// let mut world = World::new();
/// // Nothing is claimed, so nothing is built.
/// prime::<Pose, NoParent>(&mut world, PhysicsSpace::Free, TickRate::DEFAULT, FrameIndex(0));
/// assert!(world.resource::<PrimedPhysics>().is_none());
/// ```
pub fn prime<P: PhysicsPose, R: ParentPose>(
    world: &mut World,
    settings: impl Into<PhysicsSettings>,
    tick_rate: TickRate,
    frame: FrameIndex,
) {
    if world.resource::<PhysicsWorld>().is_some() || world.resource::<PrimedPhysics>().is_some() {
        return;
    }
    let settings = settings.into();
    let Some(inputs) = gather::<P, R>(world, None, &settings, false) else {
        return;
    };
    let mut physics = PhysicsWorld::new(tick_rate).with_plane(inputs.plane);
    physics.set_ranks(&inputs.ranks);
    physics.apply_settings(&settings);
    physics.set_query_layers(&inputs.query_layers);
    physics.set_surface_tags(
        &inputs.surface_tags,
        &inputs.surface_parts,
        &inputs.surface_overlays,
        &inputs.surface_cells,
        &inputs.mesh_surfaces,
    );
    physics.last_write_frame = Some(frame.as_u64());
    physics.last_write_held = world.resource::<GameClock>().map(|clock| clock.held());
    apply(world, &mut physics, &inputs);
    physics.sync_collider_owners(world);
    physics.prime_detection();
    world.insert_resource(PrimedPhysics {
        world: physics,
        inputs,
        settings,
        tick_rate,
    });
}

/// One motor entity this tick: the body-centre pose it writes, and the synthesized `Collider` its
/// body is built from — or the `L1294` reason the motor cannot have one.
struct MotorRow {
    entity: EntityId,
    centre: [f32; 3],
    /// The body's rotation: identity for an upright capsule, the yawed lying one otherwise.
    rotation: [f32; 4],
    collider: Result<Collider, String>,
    /// Parked by `suspend_character`: the row gets no body.
    suspended: bool,
    /// The state names a posture the motor does not declare: the row is the base shape.
    posture_fallback: Option<String>,
}

/// Every `CharacterMotor` with a pose, ascending by entity. The pose is the **feet**; the body
/// centre sits half the height in force above it.
fn motor_rows<P: PhysicsPose>(world: &mut World) -> Vec<MotorRow> {
    let motors: Vec<(EntityId, CharacterMotor, [f32; 3], [f32; 4])> = world
        .query_ids::<(&CharacterMotor, &P)>()
        .map(|(entity, (motor, pose))| {
            (
                entity,
                motor.clone(),
                pose.translation(),
                pose.rotation_quat(),
            )
        })
        .collect();
    motors
        .into_iter()
        .map(|(entity, motor, feet, rotation)| {
            let state = world.get::<CharacterMotorState>(entity).ok().flatten();
            let force = in_force(&motor, state);
            let height = force.motor.height;
            let collider = match check_in_force(&force)
                .map_err(|(pointer, reason)| (pointer.to_string(), reason))
                .and_then(|()| check_postures(&motor))
            {
                Ok(()) => Ok(force.solver_collider()),
                Err((pointer, reason)) => Err(motor_invalid(&reason, &pointer).message),
            };
            let (centre, rotation) = match &force.lying {
                Some(lying) => {
                    let yaw = yaw_of(rotation);
                    (lying_centre(lying, feet, yaw), lying_rotation(yaw))
                }
                None => (
                    [feet[0], feet[1] + height / 2.0, feet[2]],
                    [0.0, 0.0, 0.0, 1.0],
                ),
            };
            let posture_fallback = posture_unknown(&motor, state)
                .then(|| state.and_then(|state| state.posture.clone()))
                .flatten();
            MotorRow {
                entity,
                centre,
                rotation,
                collider,
                suspended: state.is_some_and(|state| state.suspended),
                posture_fallback,
            }
        })
        .collect()
}

/// Advances the solver by one fixed timestep. A world with no [`PhysicsWorld`] resource has
/// nothing to step — no collider in it has been claimed yet.
///
/// A gameplay scale `0 < s < 1` (`GameClock::scale`) runs the step at `s` of the timestep,
/// composing by minimum with any scale the game set; a held tick (`s == 0`) and an unscaled
/// one (`s == 1`) call nothing, so a hold still does not reach physics.
fn step(world: &mut World, ctx: &SystemCtx) {
    let scale = ctx.game_scale();
    discard_on_panic(world, |world| {
        if let Some(physics) = world.resource_mut::<PhysicsWorld>() {
            if scale > 0.0 && scale < 1.0 {
                // Clamped to the solver's own minimum; the in-range scale cannot be rejected.
                let _ = physics.scale_time(scale.max(crate::MIN_TIME_SCALE));
            }
            physics.step();
        }
    });
}

/// Runs `f`; if it panics, removes the half-changed [`PhysicsWorld`] before the panic goes on, so
/// the next [`WRITE`] builds one from the components.
fn discard_on_panic(world: &mut World, f: impl FnOnce(&mut World)) {
    if let Err(payload) = catch_unwind(AssertUnwindSafe(|| f(world))) {
        world.remove_resource::<PhysicsWorld>();
        resume_unwind(payload);
    }
}

/// Writes each rigid body's resolved pose and velocity back into its components, in handle-table
/// order, then rebases the edit-detection baseline to the pose the components read back — a pose
/// component may store the pose lossily (Euler angles), and the next tick's write compares against
/// what the component reports, not what the solver held.
///
/// A rigid body whose entity has no [`Velocity`] component simply does not expose its velocity —
/// the mirror never inserts one, because a component appearing under a game is a change to the
/// world hash that nothing asked for.
fn mirror<P: PhysicsPose>(world: &mut World, _ctx: &SystemCtx) {
    discard_on_panic(world, |world| {
        let Some(mut physics) = world.remove_resource::<PhysicsWorld>() else {
            return;
        };
        let resolved = physics.resolved();
        let broken: Vec<EntityId> = physics
            .joint_events()
            .iter()
            .map(|event| event.joint)
            .collect();
        world.insert_resource(physics);
        let mut read_back = Vec::with_capacity(resolved.len());
        for (entity, translation, rotation, velocity) in resolved {
            if let Ok(Some(pose)) = world.get_mut::<P>(entity) {
                pose.set_translation(translation);
                pose.set_rotation_quat(rotation);
                read_back.push((entity, pose.translation(), pose.rotation_quat()));
            }
            if let Ok(Some(existing)) = world.get_mut::<Velocity>(entity) {
                *existing = velocity;
            }
        }
        if let Some(physics) = world.resource_mut::<PhysicsWorld>() {
            physics.rebase_mirrored(&read_back);
        }
        // A joint exists iff its component does (`Plan/physics.md` design decision 4): the break
        // itself already removed the rapier joint in `step`, this just catches the component up.
        for carrier in broken {
            let _ = world.remove::<Joint>(carrier);
        }
    });
}
