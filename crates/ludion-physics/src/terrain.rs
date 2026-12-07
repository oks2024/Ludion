//! [`Terrain`]: a scene's ground as one static body built from a baked height grid, with
//! [`TerrainGrids`] as the library the grid comes from.
//!
//! The library has the shape of [`ColliderMeshes`](crate::ColliderMeshes): a loader installed by the
//! host, lazy and memoized per source, a resource that is never hashed or snapshotted. A body is
//! identified by [`TerrainGrid::hash`], which rides its snapshot row. This crate never reads a
//! terrain document; the host's loader does.
//!
//! The body carries up to five colliders under one entity: the heightfield and the four edge walls.
//! A query can therefore report the terrain entity more than once.

use std::collections::BTreeMap;
use std::sync::Arc;

use ludion_core::diagnostics::Diagnostic;
use ludion_core::ids::EntityId;
use ludion_spatial::Shape;
use rapier3d::prelude::{ColliderBuilder, Vector};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::surface_tag::CellSurfaces;
use crate::world::PhysicsWorld;

/// The edge walls' thickness in metres.
const WALL_THICKNESS: f32 = 1.0;
/// How far outside the extent edges the walls' inner faces stand, in metres, so that a downward ray
/// on an edge meets the ground and not a wall's top.
const WALL_MARGIN: f32 = 0.01;
/// How far the edge walls reach below the lowest height, in metres.
const WALL_BELOW: f32 = 1.0;
/// How far the edge walls reach above the highest height, in metres.
const WALL_ABOVE: f32 = 50.0;

/// The scene's ground: a static body built from the baked height grid of a `kind: terrain`
/// document, with invisible walls along its four edges.
///
/// ```yaml
/// - Transform:
///     translation: [0.0, 0.0, 0.0]
/// - Terrain:
///     source: terrain/valley.terrain.yaml
///     edge_walls: true
/// ```
///
/// The grid is centred on the entity's translation and its heights are added to that `y`. Rotation
/// and scale must be identity, the entity carries no `Collider`, `CharacterMotor` or `Parent`, and
/// the scene needs a `physics:` block. A scene holds one terrain: only the lowest entity id gets a
/// body, which in a loaded scene is the first listed, because entities spawn in file order.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Terrain {
    /// The `kind: terrain` document, relative to the content root.
    #[serde(default)]
    #[schemars(with = "ludion_ecs::AssetPathSchema")]
    pub source: String,
    /// Whether four walls stop bodies from leaving the extent (default `true`).
    #[serde(default = "walls_by_default")]
    pub edge_walls: bool,
}

fn walls_by_default() -> bool {
    true
}

/// A baked height grid, as the physics engine builds a heightfield from it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TerrainGrid {
    /// Grid points per side, x then z.
    pub size: [u32; 2],
    /// Metres between neighbouring points.
    pub spacing: f32,
    /// Every height in metres, row-major (`iz * size_x + ix`), shared with the host's bake. The
    /// heightfield collider holds the one copy: parry owns a column-major matrix of its own.
    pub heights: Arc<[f32]>,
    /// A key over everything the grid was baked from: two loads with equal hashes are the same
    /// terrain. It is the only part of the grid the world hash covers.
    pub hash: u64,
    /// One surface per cell, row-major over `(size_x - 1) * (size_z - 1)`; `None` when the terrain
    /// tags no surface. An index past `surfaces` leaves the cell to the entity's `SurfaceTag`, then
    /// the scene's `default_surface`. Behind an `Arc`: the write compares it every tick.
    pub cells: Option<Arc<CellSurfaces>>,
    /// The water depth in metres at every point, in the layout of `heights`; `None` for a dry
    /// terrain. Derived from what the grid was baked from, so `hash` does not cover it.
    pub water: Option<Vec<f32>>,
}

impl TerrainGrid {
    /// The extent in metres, x then z.
    pub(crate) fn extent(&self) -> [f32; 2] {
        self.size
            .map(|points| points.saturating_sub(1) as f32 * self.spacing)
    }

    /// The water depth at local `(x, z)`, interpolated over the triangle the collider uses; 0 on a
    /// dry terrain and outside the extent.
    ///
    /// # Example
    /// ```
    /// use ludion_physics::TerrainGrid;
    ///
    /// let grid = TerrainGrid {
    ///     size: [2, 2],
    ///     spacing: 2.0,
    ///     heights: vec![0.0; 4].into(),
    ///     water: Some(vec![1.0, 0.0, 1.0, 0.0]),
    ///     ..TerrainGrid::default()
    /// };
    /// assert_eq!(grid.water_depth(0.0, 0.0), 0.5);
    /// assert_eq!(grid.water_depth(5.0, 0.0), 0.0);
    /// ```
    pub fn water_depth(&self, x: f32, z: f32) -> f32 {
        let Some(water) = &self.water else {
            return 0.0;
        };
        let [ex, ez] = self.extent();
        let u = (x + ex / 2.0) / self.spacing;
        let v = (z + ez / 2.0) / self.spacing;
        let [nx, nz] = self.size.map(|points| points.saturating_sub(1) as f32);
        if !(0.0..=nx).contains(&u) || !(0.0..=nz).contains(&v) {
            return 0.0;
        }
        let [sx, sz] = self.size.map(|points| points as usize);
        let ix = (u.floor() as usize).min(sx.saturating_sub(2));
        let iz = (v.floor() as usize).min(sz.saturating_sub(2));
        let (fx, fz) = (u - ix as f32, v - iz as f32);
        let at = |ix: usize, iz: usize| water.get(iz * sx + ix).copied().unwrap_or(0.0);
        let (d01, d10) = (at(ix + 1, iz), at(ix, iz + 1));
        if fx + fz <= 1.0 {
            let d00 = at(ix, iz);
            d00 + fx * (d01 - d00) + fz * (d10 - d00)
        } else {
            let d11 = at(ix + 1, iz + 1);
            d11 + (1.0 - fx) * (d10 - d11) + (1.0 - fz) * (d01 - d11)
        }
    }
}

/// Reads and bakes the terrain at a content-root-relative path, or says why it cannot.
pub type TerrainLoader = Box<dyn Fn(&str) -> Result<TerrainGrid, Diagnostic> + Send + Sync>;

/// The lazy, memoized grid library a world's [`Terrain`] reads from.
///
/// ```
/// use ludion_core::codes::code;
/// use ludion_core::diagnostics::Diagnostic;
/// use ludion_physics::{TerrainGrid, TerrainGrids};
///
/// let mut grids = TerrainGrids::new(Box::new(|path| match path {
///     "flat.terrain.yaml" => Ok(TerrainGrid {
///         size: [3, 2],
///         spacing: 1.0,
///         heights: vec![0.0; 6].into(),
///         hash: 7,
///         cells: None,
///         water: None,
///     }),
///     other => Err(Diagnostic::new(
///         code::TERRAIN_UNAVAILABLE,
///         format!("no terrain at `{other}`"),
///     )),
/// }));
/// assert_eq!(grids.get("flat.terrain.yaml").unwrap().heights.len(), 6);
/// assert!(grids.get("missing.terrain.yaml").is_err());
/// ```
pub struct TerrainGrids {
    loader: TerrainLoader,
    loaded: BTreeMap<String, Result<Arc<TerrainGrid>, Diagnostic>>,
}

impl TerrainGrids {
    /// A library that reads grids through `loader`.
    pub fn new(loader: TerrainLoader) -> Self {
        Self {
            loader,
            loaded: BTreeMap::new(),
        }
    }

    /// The grid of `source`, loaded on first use. A failure is memoized too, so a broken document
    /// is read once, not every tick.
    pub fn get(&mut self, source: &str) -> Result<Arc<TerrainGrid>, Diagnostic> {
        if let Some(loaded) = self.loaded.get(source) {
            return loaded.clone();
        }
        let loaded = (self.loader)(source).map(Arc::new);
        self.loaded.insert(source.to_string(), loaded.clone());
        loaded
    }

    /// The grid of `source` if [`get`](TerrainGrids::get) has already loaded it; never loads. The
    /// read seam for a consumer of the baked heights that must not bake.
    ///
    /// # Example
    /// ```
    /// use ludion_physics::{TerrainGrid, TerrainGrids};
    ///
    /// let mut grids = TerrainGrids::new(Box::new(|_| Ok(TerrainGrid::default())));
    /// assert!(grids.loaded("a.terrain.yaml").is_none());
    /// grids.get("a.terrain.yaml").unwrap();
    /// assert!(grids.loaded("a.terrain.yaml").is_some());
    /// ```
    pub fn loaded(&self, source: &str) -> Option<&Arc<TerrainGrid>> {
        self.loaded.get(source)?.as_ref().ok()
    }
}

/// The four edge walls of `grid`, in the body's local space.
pub(crate) fn edge_walls(grid: &TerrainGrid) -> [ColliderBuilder; 4] {
    let [half_x, half_z] = grid.extent().map(|extent| extent / 2.0);
    let (low, high) = grid
        .heights
        .iter()
        .fold((f32::MAX, f32::MIN), |(low, high), &h| {
            (low.min(h), high.max(h))
        });
    let (bottom, top) = (low - WALL_BELOW, high + WALL_ABOVE);
    let (half_y, y) = ((top - bottom) / 2.0, (top + bottom) / 2.0);
    let half_t = WALL_THICKNESS / 2.0;
    let [inner_x, inner_z] = [half_x + WALL_MARGIN, half_z + WALL_MARGIN];
    // The walls running along x are longer by a thickness at each end, which closes the corners.
    let along_x = |z: f32| {
        ColliderBuilder::cuboid(inner_x + WALL_THICKNESS, half_y, half_t)
            .translation(Vector::new(0.0, y, z))
    };
    let along_z = |x: f32| {
        ColliderBuilder::cuboid(half_t, half_y, inner_z).translation(Vector::new(x, y, 0.0))
    };
    [
        along_z(-inner_x - half_t),
        along_z(inner_x + half_t),
        along_x(-inner_z - half_t),
        along_x(inner_z + half_t),
    ]
}

impl PhysicsWorld {
    /// The entity and document path of the terrain body, `None` without one.
    ///
    /// # Example
    /// ```
    /// use ludion_core::time::TickRate;
    /// use ludion_physics::PhysicsWorld;
    ///
    /// assert!(PhysicsWorld::new(TickRate::DEFAULT).terrain_source().is_none());
    /// ```
    pub fn terrain_source(&self) -> Option<(EntityId, &str)> {
        self.table
            .iter()
            .find_map(|entry| match &entry.source.shape {
                Shape::Terrain { source, .. } => Some((entry.entity, source.as_str())),
                _ => None,
            })
    }

    /// The [`TerrainGrid::hash`] the terrain body was built from, `None` without one: what the world
    /// hash covers of a terrain.
    ///
    /// # Example
    /// ```
    /// use ludion_core::time::TickRate;
    /// use ludion_physics::PhysicsWorld;
    ///
    /// assert_eq!(PhysicsWorld::new(TickRate::DEFAULT).terrain_digest(), None);
    /// ```
    pub fn terrain_digest(&self) -> Option<u64> {
        self.table
            .iter()
            .find(|entry| matches!(entry.source.shape, Shape::Terrain { .. }))
            .and_then(|entry| entry.mesh_hash)
    }
}

#[cfg(test)]
mod tests {
    use ludion_core::codes::code;
    use ludion_core::diagnostics::DiagnosticCode;
    use ludion_core::time::{FrameIndex, TickRate};
    use ludion_ecs::{Parent, Schedule, SystemCtx, SystemPanic, World};
    use ludion_spatial::{Body, Collider, NoParent};
    use rapier3d::prelude::ShapeType;

    use super::*;
    use crate::contacts::ContactPhase;
    use crate::pose::PhysicsPose;
    use crate::queries::QueryFilter;
    use crate::surface_tag::{SurfaceTable, SurfaceTag};
    use crate::systems::{PhysicsSettings, PhysicsSpace, install, sync_mesh_surfaces};

    #[derive(Serialize, Deserialize, JsonSchema, Clone)]
    struct Pose {
        translation: [f32; 3],
        rotation: [f32; 4],
        scale: [f32; 3],
    }

    fn placed(translation: [f32; 3], rotation: [f32; 4]) -> Pose {
        Pose {
            translation,
            rotation,
            scale: [1.0; 3],
        }
    }

    impl PhysicsPose for Pose {
        fn translation(&self) -> [f32; 3] {
            self.translation
        }
        fn set_translation(&mut self, translation: [f32; 3]) {
            self.translation = translation;
        }
        fn rotation_quat(&self) -> [f32; 4] {
            self.rotation
        }
        fn set_rotation_quat(&mut self, rotation: [f32; 4]) {
            self.rotation = rotation;
        }
        fn scale(&self) -> [f32; 3] {
            self.scale
        }
    }

    const IDENTITY: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

    /// 5 by 4 points, 2 m apart (8 m by 6 m), rising along x.
    fn grids(hash: u64) -> TerrainGrids {
        TerrainGrids::new(Box::new(move |source| match source {
            "hill.terrain.yaml" => Ok(TerrainGrid {
                size: [5, 4],
                spacing: 2.0,
                heights: (0..20).map(|i| (i % 5) as f32 * 0.5).collect(),
                hash,
                cells: None,
                water: None,
            }),
            other => Err(Diagnostic::new(
                code::TERRAIN_FILE,
                format!("no terrain at `{other}`"),
            )),
        }))
    }

    fn terrain(source: &str, edge_walls: bool) -> Terrain {
        Terrain {
            source: source.into(),
            edge_walls,
        }
    }

    fn spawn(world: &mut World, at: [f32; 3], rotation: [f32; 4], terrain: Terrain) -> EntityId {
        let entity = world.spawn();
        world.insert(entity, placed(at, rotation)).unwrap();
        world.insert(entity, terrain).unwrap();
        entity
    }

    fn tick(world: &mut World, frame: u64) {
        let mut schedule = Schedule::new();
        install::<Pose, NoParent>(&mut schedule, PhysicsSpace::Free);
        schedule.run(
            world,
            &SystemCtx::new(FrameIndex::new(frame), TickRate::DEFAULT),
        );
        if let Some(panic) = world.resource::<SystemPanic>() {
            panic!("{} panicked: {}", panic.system, panic.message);
        }
    }

    fn physics(world: &World) -> &PhysicsWorld {
        world.resource::<PhysicsWorld>().expect("a physics world")
    }

    fn rejected(world: &mut World) -> Vec<(EntityId, DiagnosticCode)> {
        world
            .resource_mut::<PhysicsWorld>()
            .expect("a physics world")
            .take_rejections()
            .into_iter()
            .map(|rejection| (rejection.entity, rejection.code))
            .collect()
    }

    fn height_under(world: &World, x: f32, z: f32) -> f32 {
        let hits = physics(world)
            .ray_cast([x, 20.0, z], [0.0, -1.0, 0.0], 40.0, &QueryFilter::new())
            .unwrap();
        assert_eq!(hits.len(), 1, "{hits:?}");
        hits[0].point[1]
    }

    #[test]
    fn the_body_is_static_and_walled_unless_asked_otherwise() {
        for (walls, colliders) in [(true, 5), (false, 1)] {
            let mut world = World::new();
            world.insert_resource(grids(7));
            let entity = spawn(
                &mut world,
                [10.0, 3.0, -4.0],
                IDENTITY,
                terrain("hill.terrain.yaml", walls),
            );
            tick(&mut world, 0);

            let physics = physics(&world);
            assert_eq!(physics.static_bodies().count(), 1);
            assert_eq!(physics.rapier.colliders.len(), colliders);
            let entry = &physics.table[0];
            assert_eq!(entry.entity, entity);
            assert_eq!(
                physics.rapier.colliders[entry.collider]
                    .shape()
                    .shape_type(),
                ShapeType::HeightField
            );
            assert_eq!(physics.terrain_digest(), Some(7));
            // x rises 0.25 m per metre from the low edge at x = 6.
            let height = height_under(&world, 11.0, -4.5);
            assert!((height - 4.25).abs() < 4.25e-4, "{height}");
        }
    }

    #[test]
    fn the_walls_stand_just_outside_the_extent_edges_and_report_the_terrain() {
        let mut world = World::new();
        world.insert_resource(grids(7));
        let entity = spawn(
            &mut world,
            [0.0; 3],
            IDENTITY,
            terrain("hill.terrain.yaml", true),
        );
        tick(&mut world, 0);

        let filter = QueryFilter::new();
        for (direction, reach) in [
            ([1.0, 0.0, 0.0], 4.0),
            ([-1.0, 0.0, 0.0], 4.0),
            ([0.0, 0.0, 1.0], 3.0),
            ([0.0, 0.0, -1.0], 3.0),
        ] {
            let hits = physics(&world)
                .ray_cast([0.0, 10.0, 0.0], direction, 20.0, &filter)
                .unwrap();
            assert_eq!(hits[0].entity, entity);
            let face = reach + WALL_MARGIN;
            assert!((hits[0].distance - face).abs() < 1e-3, "{hits:?}");
        }
        let corner = ludion_spatial::Shape::Sphere { radius: 1.0 };
        let overlaps = physics(&world)
            .overlap(&corner, [4.0, 10.0, 3.0], IDENTITY, &filter)
            .unwrap();
        assert_eq!(overlaps, [entity], "two walls, one entity");
    }

    #[test]
    fn a_body_touching_two_walls_starts_one_contact_with_the_terrain() {
        let mut world = World::new();
        world.insert_resource(grids(7));
        let ground = spawn(
            &mut world,
            [0.0; 3],
            IDENTITY,
            terrain("hill.terrain.yaml", true),
        );
        let ball = world.spawn();
        world
            .insert(ball, placed([3.1, 10.0, 2.1], IDENTITY))
            .unwrap();
        let collider = Collider {
            shape: Shape::Sphere { radius: 1.0 },
            body: Body::Rigid(Default::default()),
            layer: None,
            sensor: false,
        };
        world.insert(ball, collider).unwrap();

        let mut started = Vec::new();
        for frame in 0..3 {
            tick(&mut world, frame);
            started.extend(
                physics(&world)
                    .contact_events()
                    .iter()
                    .map(|event| (event.a, event.b, event.phase)),
            );
        }
        let first = (ground, ball, ContactPhase::Started);
        assert_eq!(started.iter().filter(|&&event| event == first).count(), 1);
    }

    #[test]
    fn a_hit_reports_the_surface_of_its_cell_over_an_authored_table() {
        let cells = CellSurfaces {
            surfaces: vec!["grass".into(), "rock".into()],
            // Per row of 4 cells: two of grass, one of rock, one without a surface.
            runs: [[2, 0], [1, 1], [1, 255]].repeat(3),
        };
        let mut world = World::new();
        let shared = Arc::new(cells);
        world.insert_resource(TerrainGrids::new(Box::new(move |_| {
            Ok(TerrainGrid {
                size: [5, 4],
                spacing: 2.0,
                heights: vec![0.0; 20].into(),
                hash: 7,
                cells: Some(Arc::clone(&shared)),
                water: None,
            })
        })));
        let entity = spawn(
            &mut world,
            [0.0; 3],
            IDENTITY,
            terrain("hill.terrain.yaml", false),
        );
        let authored = SurfaceTag {
            surface: "mud".into(),
            parts: Vec::new(),
            cells: Some(CellSurfaces {
                surfaces: vec!["mud".into()],
                runs: vec![[12, 0]],
            }),
        };
        world.insert(entity, authored).unwrap();
        let names = ["grass", "rock", "mud"].map(String::from).to_vec();
        let settings = PhysicsSettings {
            surfaces: Some(SurfaceTable::new(names, None)),
            ..PhysicsSettings::new(PhysicsSpace::Free)
        };
        let mut schedule = Schedule::new();
        install::<Pose, NoParent>(&mut schedule, settings);
        schedule.run(
            &mut world,
            &SystemCtx::new(FrameIndex::new(0), TickRate::DEFAULT),
        );

        let named = |physics: &PhysicsWorld, x: f32| {
            let id = physics.surface_at(entity, [x, 0.0, 0.5]);
            id.and_then(|id| physics.surface_name(id).map(str::to_string))
        };
        for (x, surface) in [(-3.0, "grass"), (1.0, "rock"), (3.0, "mud")] {
            assert_eq!(named(physics(&world), x).as_deref(), Some(surface), "{x}");
        }
        let physics = world.resource_mut::<PhysicsWorld>().unwrap();
        physics.set_terrain_cells(entity, None);
        assert_eq!(named(physics, -3.0).as_deref(), Some("mud"));
        sync_mesh_surfaces(&mut world);
        assert_eq!(named(self::physics(&world), -3.0).as_deref(), Some("grass"));
    }

    /// A pose that cannot place the terrain: refused with no body, and built again once repaired.
    fn refused_then_repaired(world: &mut World, entity: EntityId, frame: u64, bad: Option<Pose>) {
        match bad {
            Some(pose) => {
                world.insert(entity, pose).unwrap();
            }
            None => {
                world.remove::<Pose>(entity).unwrap();
            }
        }
        tick(world, frame);
        assert_eq!(rejected(world), [(entity, code::TERRAIN_ENTITY)]);
        assert!(physics(world).rapier.colliders.is_empty());

        world.insert(entity, placed([0.0; 3], IDENTITY)).unwrap();
        tick(world, frame + 1);
        assert_eq!(rejected(world), []);
        assert_eq!(physics(world).rapier.colliders.len(), 5);
        assert!((height_under(world, 1.0, 0.0) - 1.25).abs() < 1e-3);
    }

    #[test]
    fn a_pose_that_cannot_place_the_terrain_is_refused_until_repaired() {
        let turn = std::f32::consts::FRAC_1_SQRT_2;
        let rotated = placed([0.0; 3], [0.0, turn, 0.0, turn]);
        let mut world = World::new();
        world.insert_resource(grids(7));
        let entity = spawn(
            &mut world,
            [0.0; 3],
            rotated.rotation,
            terrain("hill.terrain.yaml", true),
        );
        tick(&mut world, 0);
        assert_eq!(rejected(&mut world), [(entity, code::TERRAIN_ENTITY)]);
        assert!(physics(&world).rapier.colliders.is_empty());
        world.insert(entity, placed([0.0; 3], IDENTITY)).unwrap();
        tick(&mut world, 1);
        assert_eq!(physics(&world).rapier.colliders.len(), 5);

        // The same faults on a terrain that already has its body.
        let scaled = Pose {
            scale: [2.0, 1.0, 1.0],
            ..placed([0.0; 3], IDENTITY)
        };
        refused_then_repaired(&mut world, entity, 2, Some(rotated));
        refused_then_repaired(&mut world, entity, 4, Some(scaled));
        refused_then_repaired(&mut world, entity, 6, None);
    }

    #[test]
    fn a_first_terrain_without_a_pose_still_holds_the_place() {
        let mut world = World::new();
        world.insert_resource(grids(7));
        let first = world.spawn();
        world
            .insert(first, terrain("hill.terrain.yaml", false))
            .unwrap();
        let second = spawn(
            &mut world,
            [0.0; 3],
            IDENTITY,
            terrain("hill.terrain.yaml", false),
        );
        tick(&mut world, 0);

        let mut refusals = rejected(&mut world);
        refusals.sort_unstable_by_key(|(entity, _)| *entity);
        assert_eq!(
            refusals,
            [
                (first, code::TERRAIN_ENTITY),
                (second, code::TERRAIN_DUPLICATE)
            ]
        );
        assert!(physics(&world).rapier.colliders.is_empty());
    }

    #[test]
    fn a_failed_load_or_a_missing_library_is_refused_with_its_cause() {
        let mut world = World::new();
        world.insert_resource(grids(7));
        let entity = spawn(
            &mut world,
            [0.0; 3],
            IDENTITY,
            terrain("gone.terrain.yaml", true),
        );
        tick(&mut world, 0);
        let refusals = world
            .resource_mut::<PhysicsWorld>()
            .unwrap()
            .take_rejections();
        assert_eq!(refusals.len(), 1);
        assert_eq!(refusals[0].entity, entity);
        assert_eq!(refusals[0].code, code::TERRAIN_UNAVAILABLE);
        assert_eq!(refusals[0].related[0].code, code::TERRAIN_FILE);

        let mut bare = World::new();
        let alone = spawn(
            &mut bare,
            [0.0; 3],
            IDENTITY,
            terrain("hill.terrain.yaml", true),
        );
        tick(&mut bare, 0);
        assert_eq!(rejected(&mut bare), [(alone, code::TERRAIN_UNAVAILABLE)]);
    }

    #[test]
    fn a_second_terrain_gets_no_body() {
        let mut world = World::new();
        world.insert_resource(grids(7));
        let first = spawn(
            &mut world,
            [0.0; 3],
            IDENTITY,
            terrain("hill.terrain.yaml", false),
        );
        let second = spawn(
            &mut world,
            [50.0, 0.0, 0.0],
            IDENTITY,
            terrain("hill.terrain.yaml", false),
        );
        tick(&mut world, 0);

        assert_eq!(rejected(&mut world), [(second, code::TERRAIN_DUPLICATE)]);
        let owners: Vec<EntityId> = physics(&world)
            .static_bodies()
            .map(|body| body.entity)
            .collect();
        assert_eq!(owners, [first]);
    }

    #[test]
    fn a_collider_beside_a_terrain_is_dropped_and_none_can_be_a_terrain() {
        let mut world = World::new();
        world.insert_resource(grids(7));
        let ground = spawn(
            &mut world,
            [0.0; 3],
            IDENTITY,
            terrain("hill.terrain.yaml", false),
        );
        let crate_box = Collider {
            shape: Shape::Box {
                half_extents: [0.5; 3],
            },
            body: Body::new_static(),
            layer: None,
            sensor: false,
        };
        world.insert(ground, crate_box).unwrap();
        let forged = world.spawn();
        world.insert(forged, placed([0.0; 3], IDENTITY)).unwrap();
        let authored = Collider {
            shape: Shape::Terrain {
                source: "hill.terrain.yaml".into(),
                edge_walls: false,
            },
            body: Body::new_static(),
            layer: None,
            sensor: false,
        };
        world.insert(forged, authored).unwrap();
        tick(&mut world, 0);

        let mut refusals = rejected(&mut world);
        refusals.sort_unstable_by_key(|(entity, _)| *entity);
        assert_eq!(
            refusals,
            [
                (ground, code::TERRAIN_ENTITY),
                (forged, code::TERRAIN_ENTITY)
            ]
        );
        assert_eq!(physics(&world).rapier.colliders.len(), 1);
        assert_eq!(physics(&world).terrain_digest(), Some(7));
    }

    #[test]
    fn a_parented_terrain_gets_no_body() {
        let mut world = World::new();
        world.insert_resource(grids(7));
        let parent = world.spawn();
        let entity = spawn(
            &mut world,
            [0.0; 3],
            IDENTITY,
            terrain("hill.terrain.yaml", true),
        );
        world.insert(entity, Parent(parent)).unwrap();
        tick(&mut world, 0);

        assert_eq!(rejected(&mut world), [(entity, code::TERRAIN_ENTITY)]);
        assert!(physics(&world).rapier.colliders.is_empty());
    }

    #[test]
    fn an_edited_grid_hash_rebuilds_the_body_and_a_removed_one_takes_its_walls() {
        let mut world = World::new();
        world.insert_resource(grids(7));
        let entity = spawn(
            &mut world,
            [0.0; 3],
            IDENTITY,
            terrain("hill.terrain.yaml", true),
        );
        tick(&mut world, 0);
        let built = physics(&world).table[0].collider;
        tick(&mut world, 1);
        assert_eq!(physics(&world).table[0].collider, built, "unchanged: kept");

        world.insert_resource(grids(8));
        tick(&mut world, 2);
        assert_ne!(physics(&world).table[0].collider, built);
        assert_eq!(physics(&world).rapier.colliders.len(), 5);
        assert_eq!(physics(&world).terrain_digest(), Some(8));

        world.despawn(entity).unwrap();
        tick(&mut world, 3);
        assert!(physics(&world).rapier.colliders.is_empty());
        assert_eq!(physics(&world).terrain_digest(), None);
    }
}
