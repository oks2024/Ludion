//! A panic in a physics system is reported once and leaves no half-changed `PhysicsWorld`.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use ludion_core::ids::EntityId;
use ludion_core::time::{FrameIndex, TickRate};
use ludion_ecs::{Schedule, SystemCtx, SystemPanic, World};
use ludion_physics::{
    ColliderMeshes, NoParent, PhysicsPose, PhysicsSpace, PhysicsWorld, TriangleMesh, install,
    sync_mesh_surfaces,
};
use ludion_spatial::{Body, Collider, RigidBody, Shape, Velocity};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// A pose whose next rotation write panics, once, when `fuse` is set.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug)]
struct FusedPose {
    translation: [f32; 3],
    rotation: [f32; 4],
    fuse: bool,
}

impl PhysicsPose for FusedPose {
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
        assert!(!std::mem::take(&mut self.fuse), "injected pose panic");
        self.rotation = rotation;
    }
}

fn spawn_falling(world: &mut World, x: f32) -> EntityId {
    let entity = world.spawn();
    let pose = FusedPose {
        translation: [x, 10.0, 0.0],
        rotation: [0.0, 0.0, 0.0, 1.0],
        fuse: false,
    };
    world.insert(entity, pose).unwrap();
    let collider = Collider {
        shape: Shape::Box {
            half_extents: [0.5; 3],
        },
        body: Body::Rigid(RigidBody::default()),
        layer: None,
        sensor: false,
    };
    world.insert(entity, collider).unwrap();
    world.insert(entity, Velocity::default()).unwrap();
    entity
}

fn height(world: &World, entity: EntityId) -> f32 {
    world.get::<FusedPose>(entity).unwrap().unwrap().translation[1]
}

#[test]
fn a_panic_in_mirror_drops_the_physics_world() {
    let mut world = World::new();
    let bodies = [0.0, 3.0, 6.0].map(|x| spawn_falling(&mut world, x));
    let mut schedule = Schedule::new();
    install::<FusedPose, NoParent>(&mut schedule, PhysicsSpace::Free);
    let mut frame = 0;
    let mut tick = |world: &mut World| {
        schedule.run(
            world,
            &SystemCtx::new(FrameIndex::new(frame), TickRate::DEFAULT),
        );
        frame += 1;
    };
    for _ in 0..10 {
        tick(&mut world);
    }
    assert!(world.resource::<SystemPanic>().is_none());

    world.get_mut::<FusedPose>(bodies[1]).unwrap().unwrap().fuse = true;
    tick(&mut world);
    let panic = world
        .remove_resource::<SystemPanic>()
        .expect("the tick reports the injected panic");
    assert_eq!(panic.system, ludion_physics::MIRROR);
    assert_eq!(panic.message, "injected pose panic");
    assert!(
        world.resource::<PhysicsWorld>().is_none(),
        "a half-mirrored physics world stayed"
    );

    for _ in 0..5 {
        let before = bodies.map(|body| height(&world, body));
        tick(&mut world);
        assert!(world.resource::<SystemPanic>().is_none());
        for (body, before) in bodies.into_iter().zip(before) {
            let after = height(&world, body);
            assert!(after < before, "a body went from {before} to {after}");
        }
    }
}

#[test]
fn a_panic_while_the_colliders_are_read_keeps_the_mesh_library() {
    let fuse = Arc::new(AtomicBool::new(true));
    let armed = fuse.clone();
    let library = ColliderMeshes::new(Box::new(move |_| {
        assert!(
            !armed.swap(false, Ordering::Relaxed),
            "injected loader panic"
        );
        Ok(TriangleMesh {
            vertices: vec![[-5.0, 0.0, -5.0], [-5.0, 0.0, 5.0], [5.0, 0.0, 0.0]],
            triangles: vec![[0, 1, 2]],
            hash: 1,
            surfaces: Vec::new(),
            triangle_surfaces: Vec::new(),
        })
    }));
    let mut world = World::new();
    world.insert_resource(library);
    let floor = world.spawn();
    let pose = FusedPose {
        translation: [0.0; 3],
        rotation: [0.0, 0.0, 0.0, 1.0],
        fuse: false,
    };
    world.insert(floor, pose).unwrap();
    let collider = Collider {
        shape: Shape::Mesh {
            path: "floor.mesh.yaml".into(),
        },
        body: Body::new_static(),
        layer: None,
        sensor: false,
    };
    world.insert(floor, collider).unwrap();

    // The restore's refill, outside any schedule.
    catch_unwind(AssertUnwindSafe(|| sync_mesh_surfaces(&mut world)))
        .expect_err("the loader panics");
    assert!(
        world.resource::<ColliderMeshes>().is_some(),
        "the refill lost it"
    );

    fuse.store(true, Ordering::Relaxed);
    let mut schedule = Schedule::new();
    install::<FusedPose, NoParent>(&mut schedule, PhysicsSpace::Free);
    let mut frame = 0;
    let mut tick = |world: &mut World| {
        schedule.run(
            world,
            &SystemCtx::new(FrameIndex::new(frame), TickRate::DEFAULT),
        );
        frame += 1;
    };
    tick(&mut world);
    let panic = world
        .remove_resource::<SystemPanic>()
        .expect("the tick reports the injected panic");
    assert_eq!(panic.system, ludion_physics::WRITE);
    assert!(
        world.resource::<ColliderMeshes>().is_some(),
        "the write lost it"
    );

    tick(&mut world);
    assert!(world.resource::<SystemPanic>().is_none());
    let physics = world.resource::<PhysicsWorld>().expect("built");
    assert_eq!(physics.body_count(), 1, "the mesh collider has no body");
}

#[test]
fn a_missing_mesh_library_stays_missing() {
    let mut world = World::new();
    sync_mesh_surfaces(&mut world);
    assert!(world.resource::<ColliderMeshes>().is_none());
}
