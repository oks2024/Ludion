//! Work bounds and the pose source, which need the crate's own counters and solver access.

use ludion_core::ids::EntityId;
use ludion_core::time::{FrameIndex, TickRate};
use ludion_ecs::{Schedule, SystemCtx, SystemPanic, World};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::geometry::visited;
use super::{SolidPick, SolidView};
use crate::{
    ColliderMeshes, NoParent, PhysicsPose, PhysicsSpace, PhysicsWorld, QueryFilter, Terrain,
    TerrainGrid, TerrainGrids, TriangleMesh, install,
};
use ludion_spatial::{Body, Collider, Shape};

#[derive(Serialize, Deserialize, JsonSchema, Clone)]
struct Pose {
    translation: [f32; 3],
    rotation: [f32; 4],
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
}

fn spawn(world: &mut World, at: [f32; 3]) -> EntityId {
    let entity = world.spawn();
    let pose = Pose {
        translation: at,
        rotation: [0.0, 0.0, 0.0, 1.0],
    };
    world.insert(entity, pose).unwrap();
    entity
}

fn step(world: &mut World) {
    let mut schedule = Schedule::new();
    install::<Pose, NoParent>(&mut schedule, PhysicsSpace::Free);
    schedule.run(
        world,
        &SystemCtx::new(FrameIndex::new(0), TickRate::DEFAULT),
    );
    assert!(world.resource::<SystemPanic>().is_none());
}

fn height(i: u32, j: u32) -> f32 {
    ((i * 7 + j * 13) % 11) as f32 * 0.05
}

#[test]
fn probes_of_huge_grids_visit_few_triangles() {
    const fn assert_sync<T: Sync>() {}
    assert_sync::<SolidView<'static>>();

    // A 1 km terrain and a 200 000 triangle mesh, side by side.
    const POINTS: u32 = 1001;
    const COLUMNS: u32 = 401;
    const ROWS: u32 = 251;
    let terrain = TerrainGrid {
        size: [POINTS, POINTS],
        spacing: 1.0,
        heights: (0..POINTS * POINTS)
            .map(|k| height(k / POINTS, k % POINTS))
            .collect(),
        hash: 1,
        ..TerrainGrid::default()
    };
    let vertices = (0..ROWS * COLUMNS)
        .map(|k| {
            let (i, j) = (k / COLUMNS, k % COLUMNS);
            [j as f32, height(i, j), i as f32]
        })
        .collect();
    let triangles: Vec<[u32; 3]> = (0..(ROWS - 1) * (COLUMNS - 1))
        .flat_map(|k| {
            let at = k / (COLUMNS - 1) * COLUMNS + k % (COLUMNS - 1);
            [
                [at, at + COLUMNS, at + 1],
                [at + 1, at + COLUMNS, at + COLUMNS + 1],
            ]
        })
        .collect();
    assert_eq!(triangles.len(), 200_000);
    let mesh = TriangleMesh {
        vertices,
        triangles,
        hash: 2,
        ..TriangleMesh::default()
    };
    let mut world = World::new();
    world.insert_resource(TerrainGrids::new(Box::new(move |_| Ok(terrain.clone()))));
    world.insert_resource(ColliderMeshes::new(Box::new(move |_| Ok(mesh.clone()))));
    let ground = spawn(&mut world, [0.0; 3]);
    let source = Terrain {
        source: "ground".into(),
        edge_walls: true,
    };
    world.insert(ground, source).unwrap();
    let slab = spawn(&mut world, [600.0, 0.0, 0.0]);
    let collider = Collider {
        shape: Shape::Mesh {
            path: "slab".into(),
        },
        body: Body::new_static(),
        layer: None,
        sensor: false,
    };
    world.insert(slab, collider).unwrap();
    step(&mut world);
    let physics = world.resource::<PhysicsWorld>().unwrap();
    assert_eq!(physics.body_count(), 2);

    visited::take();
    let picks = [ground, slab].map(|entity| SolidPick { entity, pose: None });
    let view = physics.solid_view([0.0; 3], &picks).unwrap();
    assert_eq!(visited::take(), 0, "building a view read triangles");
    for (solid, [x, z]) in [[13.3, -40.2], [712.6, 101.4]].into_iter().enumerate() {
        let few = |probe: &str| {
            let count = visited::take();
            assert!(
                (1..200).contains(&count),
                "{probe} of solid {solid}: {count}"
            );
        };
        let mut segments = Vec::new();
        view.slice(
            solid,
            0.25,
            [x - 2.0, z - 2.0],
            [x + 2.0, z + 2.0],
            &mut segments,
        );
        assert!(!segments.is_empty());
        few("slice");
        assert!(view.floor_below([x, 5.0, z], 10.0).is_some());
        few("floor_below");
        assert!(!view.body_fits([x, -0.2, z], 0.4, 1.8));
        few("body_fits");
        let mut blocked = Vec::new();
        view.blocked_heights([x, z], [x + 4.0, z + 0.5], -1.0, 2.0, &mut blocked);
        assert!(!blocked.is_empty());
        few("blocked_heights");
    }
}

/// The collider's own position is a step behind a body that has just been posed.
#[test]
fn solids_are_posed_by_the_body_not_the_collider() {
    let mut world = World::new();
    let entity = spawn(&mut world, [0.0; 3]);
    let collider = Collider {
        shape: Shape::Box {
            half_extents: [0.5; 3],
        },
        body: Body::new_kinematic(),
        layer: None,
        sensor: false,
    };
    world.insert(entity, collider).unwrap();
    step(&mut world);
    let physics = world.resource_mut::<PhysicsWorld>().unwrap();
    let handle = physics.table[0].body;
    let body = physics.rapier.bodies.get_mut(handle).unwrap();
    body.set_position(
        crate::world::to_pose([4.0, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0]),
        false,
    );
    let filter = physics.sweep_filter(&QueryFilter::new()).unwrap();
    assert_eq!(physics.solids(&filter)[0].min, [3.5, -0.5, -0.5]);
    let pick = SolidPick { entity, pose: None };
    let view = physics.solid_view([0.0; 3], &[pick]).unwrap();
    assert_eq!(view.solids()[0].min, [3.5, -0.5, -0.5]);
    assert!(view.floor_below([4.0, 3.0, 0.0], 5.0).is_some());
}
