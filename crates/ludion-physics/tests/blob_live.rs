//! A blob a live world wrote is never refused. Each world is loaded back at every tick, must encode
//! to the same bytes, and from every 25th tick runs on beside the original, loaded a second time
//! on the way. Each world runs on 1, 2 and 8 threads.

use crate::common::TestPose;
use crate::ragdoll::{self, collider, floor, physics, rigid, schedule_with, spawn};
use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::ids::EntityId;
use ludion_core::math;
use ludion_core::par;
use ludion_core::time::{FrameIndex, TickRate};
use ludion_ecs::{Schedule, SystemCtx, SystemPanic, World};
use ludion_physics::{
    Blast, ColliderMeshes, Falloff, PhysicsSettings, PhysicsSpace, PhysicsWorld, QueryFilter,
    Terrain, TerrainGrid, TerrainGrids, TriangleMesh,
};
use ludion_spatial::{
    Body, Collider, CompoundPart, Joint, JointKind, JointMotor, RigidBody, Shape, Velocity,
};

/// How a world is driven before each tick. `S` is all it remembers, so a run resumed from a
/// checkpoint drives on exactly as the original did.
type Drive<S> = fn(&mut S, &mut World, u64);

const EVERY: u64 = 25;
const ON: u64 = 20;

fn copy<T: ludion_ecs::Component + Clone>(from: &World, to: &mut World, entity: EntityId) {
    if let Ok(Some(value)) = from.get::<T>(entity) {
        to.insert(entity, value.clone()).unwrap();
    }
}

fn ecs_of(source: &World) -> World {
    let mut world = World::new();
    let live: Vec<EntityId> = source.entities().collect();
    match source.allocator_state() {
        Some(state) => world.restore_allocator(&state).unwrap(),
        None => world.restore_entities(&live).unwrap(),
    }
    for entity in live {
        copy::<TestPose>(source, &mut world, entity);
        copy::<Collider>(source, &mut world, entity);
        copy::<Velocity>(source, &mut world, entity);
        copy::<Joint>(source, &mut world, entity);
        copy::<JointMotor>(source, &mut world, entity);
        copy::<Terrain>(source, &mut world, entity);
    }
    if let Some(order) = source.spawn_order() {
        world.restore_spawn_order(&order).unwrap();
    }
    world
}

/// One tick. A system panic is left caught: one world here panics on purpose and goes on.
fn step(world: &mut World, schedule: &mut Schedule, frame: u64) {
    schedule.run(
        world,
        &SystemCtx::new(FrameIndex::new(frame), TickRate::DEFAULT),
    );
    if let Some(panic) = world.remove_resource::<SystemPanic>() {
        assert!(
            panic.message.contains("injected"),
            "tick {frame}: {} panicked: {}",
            panic.system,
            panic.message
        );
    }
}

fn blob_of(world: &mut World) -> Option<Vec<u8>> {
    let physics = world.resource::<PhysicsWorld>()?;
    Some(physics.to_bytes().unwrap())
}

fn load(bytes: &[u8], frame: u64) -> PhysicsWorld {
    PhysicsWorld::from_bytes(bytes, TickRate::DEFAULT)
        .unwrap_or_else(|why| panic!("tick {frame}: a live blob was refused: {why}"))
}

fn at_each_thread_count(scene: fn()) {
    for threads in [1, 2, 8] {
        par::with_threads(threads, scene);
    }
}

fn free() -> PhysicsSettings {
    PhysicsSettings::new(PhysicsSpace::Free)
}

fn never_refused<S: Clone>(
    world: World,
    state: S,
    drive: Drive<S>,
    ticks: u64,
    resources: fn(&mut World),
) {
    never_refused_with(&free(), world, state, drive, ticks, resources);
}

fn never_refused_with<S: Clone>(
    settings: &PhysicsSettings,
    mut world: World,
    mut state: S,
    drive: Drive<S>,
    ticks: u64,
    resources: fn(&mut World),
) {
    let mut schedule = schedule_with(settings.clone());
    resources(&mut world);
    // `None` where the tick was caught in a panic that dropped the physics world.
    let mut blobs: Vec<Option<Vec<u8>>> = Vec::new();
    let mut checkpoints = Vec::new();
    for frame in 0..ticks {
        drive(&mut state, &mut world, frame);
        step(&mut world, &mut schedule, frame);
        let bytes = blob_of(&mut world);
        if let Some(bytes) = &bytes {
            let restored = load(bytes, frame);
            assert!(
                restored.to_bytes().unwrap() == *bytes,
                "tick {frame}: the loaded blob encodes to other bytes"
            );
            if frame % EVERY == 0 {
                checkpoints.push((frame, ecs_of(&world), state.clone()));
            }
        }
        blobs.push(bytes);
    }
    for (from, mut world, mut state) in checkpoints {
        let mut schedule = schedule_with(settings.clone());
        resources(&mut world);
        world.insert_resource(load(blobs[from as usize].as_ref().unwrap(), from));
        for frame in from + 1..(from + 1 + ON).min(ticks) {
            drive(&mut state, &mut world, frame);
            step(&mut world, &mut schedule, frame);
            let bytes = blob_of(&mut world);
            assert!(
                bytes == blobs[frame as usize],
                "tick {frame}: the run resumed at tick {from} differs"
            );
            if frame == from + ON / 2
                && let Some(bytes) = &bytes
            {
                world.insert_resource(load(bytes, frame));
            }
        }
    }
}

fn nothing(_: &mut World) {}

fn cube(half: f32) -> Shape {
    Shape::Box {
        half_extents: [half; 3],
    }
}

fn sleepy() -> Body {
    Body::Rigid(RigidBody {
        mass: 1.0,
        sleep_after_ticks: Some(5),
        ..RigidBody::default()
    })
}

fn joint(a: EntityId, b: EntityId, kind: JointKind, break_impulse: Option<f32>) -> Joint {
    Joint {
        a,
        b,
        kind,
        anchor: [0.0, 0.6, 0.0],
        break_impulse,
        collide: false,
        zero: None,
    }
}

/// Bodies and joints spawned and despawned on a fixed pattern, reusing slots, on stepped and
/// frozen ticks.
#[test]
fn a_churned_world() {
    at_each_thread_count(|| {
        let mut world = World::new();
        floor(&mut world);
        never_refused(
            world,
            Vec::<EntityId>::new(),
            |alive, world, frame| {
                if frame % 3 == 0 {
                    let at = [
                        (frame % 7) as f32 * 0.7 - 2.0,
                        2.0,
                        (frame % 5) as f32 * 0.4,
                    ];
                    let new = spawn(world, cube(0.3), rigid(1.0), at, [0.0; 3]);
                    if let Some(&old) = alive.last()
                        && frame % 2 == 0
                    {
                        let kind = ragdoll::ball(40.0);
                        world.insert(new, joint(old, new, kind, None)).unwrap();
                    }
                    alive.push(new);
                }
                if frame % 5 == 0 && alive.len() > 4 {
                    let gone = alive.remove((frame as usize / 5) % alive.len());
                    world.despawn(gone).unwrap();
                }
                if frame % 11 == 7
                    && let Some(&last) = alive.last()
                {
                    world.remove::<Joint>(last).unwrap();
                }
                if frame % 7 == 0 && frame > 0 {
                    physics(world).freeze();
                }
            },
            170,
            nothing,
        );
    });
}

/// A pile that falls asleep, is hit and wakes; two sleeping groups then joined.
#[test]
fn a_sleeping_pile() {
    at_each_thread_count(|| {
        let mut world = World::new();
        floor(&mut world);
        let left: Vec<EntityId> = (0..3)
            .map(|i| {
                let at = [-5.0, 0.5 + i as f32, 0.0];
                spawn(&mut world, cube(0.5), sleepy(), at, [0.0; 3])
            })
            .collect();
        let right: Vec<EntityId> = (0..3)
            .map(|i| {
                let at = [5.0, 0.5 + i as f32, 0.0];
                spawn(&mut world, cube(0.5), sleepy(), at, [0.0; 3])
            })
            .collect();
        never_refused(
            world,
            (left, right),
            |(left, right), world, frame| {
                if frame == 60 {
                    spawn(
                        world,
                        Shape::Sphere { radius: 0.4 },
                        rigid(3.0),
                        [-9.0, 1.0, 0.0],
                        [15.0, 0.0, 0.0],
                    );
                }
                if frame == 130 {
                    let kind = ragdoll::ball(170.0);
                    world
                        .insert(right[0], joint(left[0], right[0], kind, None))
                        .unwrap();
                }
            },
            180,
            nothing,
        );
    });
}

/// Ragdolls, a joint that breaks, and joint edits pending on a frozen tick.
#[test]
fn ragdolls_and_broken_joints() {
    at_each_thread_count(|| {
        let (mut world, _, parts) = ragdoll::ragdoll_world([1.0, -2.0, 0.0]);
        let anchor = spawn(
            &mut world,
            cube(0.3),
            Body::new_static(),
            [8.0, 4.0, 0.0],
            [0.0; 3],
        );
        let weight = spawn(
            &mut world,
            cube(0.3),
            rigid(20.0),
            [8.0, 3.0, 0.0],
            [0.0; 3],
        );
        world
            .insert(
                weight,
                joint(anchor, weight, JointKind::Fixed {}, Some(0.02)),
            )
            .unwrap();
        never_refused(
            world,
            (parts, anchor),
            |(parts, anchor), world, frame| {
                if frame == 30 {
                    physics(world).freeze();
                    world.remove::<Joint>(parts[2]).unwrap();
                }
                if frame == 33 {
                    physics(world).freeze();
                    let spare = spawn(world, cube(0.2), rigid(1.0), [8.0, 2.0, 0.0], [0.0; 3]);
                    world
                        .insert(spare, joint(*anchor, spare, ragdoll::knee(30.0), None))
                        .unwrap();
                }
                if frame == 90 {
                    world.despawn(parts[0]).unwrap();
                }
            },
            160,
            nothing,
        );
    });
}

/// Static, kinematic and rigid bodies with sensors, and live `Collider` edits that rebuild.
#[test]
fn edited_colliders() {
    at_each_thread_count(|| {
        let mut world = World::new();
        floor(&mut world);
        let lift = spawn(
            &mut world,
            cube(0.5),
            Body::new_kinematic(),
            [0.0, 1.0, 0.0],
            [0.0; 3],
        );
        let wall = spawn(
            &mut world,
            cube(0.5),
            Body::new_static(),
            [3.0, 0.5, 0.0],
            [0.0; 3],
        );
        let zone = spawn(
            &mut world,
            cube(1.0),
            Body::new_static(),
            [0.0, 1.0, 0.0],
            [0.0; 3],
        );
        world.get_mut::<Collider>(zone).unwrap().unwrap().sensor = true;
        let loose = spawn(&mut world, cube(0.4), sleepy(), [0.0, 3.0, 0.0], [0.0; 3]);
        never_refused(
            world,
            [lift, wall, zone, loose],
            |&mut [lift, wall, zone, loose], world, frame| {
                let x = (frame % 40) as f32 * 0.05;
                world
                    .get_mut::<TestPose>(lift)
                    .unwrap()
                    .unwrap()
                    .translation = [x, 1.0, 0.0];
                let mut edit = |entity, change: fn(&mut Collider)| {
                    change(world.get_mut::<Collider>(entity).unwrap().unwrap());
                };
                match frame {
                    20 => edit(wall, |c| c.shape = cube(0.8)),
                    40 => edit(zone, |c| c.sensor = false),
                    45 => edit(zone, |c| c.sensor = true),
                    60 => edit(wall, |c| c.body = Body::new_kinematic()),
                    70 => edit(loose, |c| c.shape = Shape::Sphere { radius: 0.4 }),
                    90 => edit(lift, |c| c.body = rigid(2.0)),
                    100 => {
                        physics(world).freeze();
                        let new = collider(cube(0.6), Body::new_static());
                        *world.get_mut::<Collider>(wall).unwrap().unwrap() = new;
                    }
                    _ => {}
                }
            },
            160,
            nothing,
        );
    });
}

/// A body given a NaN velocity on a stepped tick, and another on a frozen one.
#[test]
fn nan_velocities() {
    at_each_thread_count(|| {
        let mut world = World::new();
        floor(&mut world);
        let bodies: Vec<EntityId> = (0..4)
            .map(|i| {
                let at = [i as f32 * 0.9, 0.5 + i as f32 * 0.2, 0.0];
                spawn(&mut world, cube(0.5), rigid(1.0), at, [0.0; 3])
            })
            .collect();
        never_refused(
            world,
            bodies,
            |bodies, world, frame| {
                let mut poison = |entity| {
                    world.get_mut::<Velocity>(entity).unwrap().unwrap().linear = [f32::NAN; 3];
                };
                match frame {
                    40 => poison(bodies[1]),
                    80 => {
                        poison(bodies[2]);
                        physics(world).freeze();
                    }
                    81 => physics(world).freeze(),
                    _ => {}
                }
            },
            150,
            nothing,
        );
    });
}

fn grid() -> TriangleMesh {
    let mut vertices = Vec::new();
    for z in [-2.0, 0.0, 2.0] {
        for x in [-2.0, 0.0, 2.0] {
            vertices.push([x, 0.3, z]);
        }
    }
    let mut triangles = Vec::new();
    for row in 0..2u32 {
        for col in 0..2u32 {
            let a = row * 3 + col;
            let (b, c, d) = (a + 1, a + 3, a + 4);
            triangles.push([a, c, b]);
            triangles.push([b, c, d]);
        }
    }
    TriangleMesh {
        vertices,
        triangles,
        hash: 1,
        ..Default::default()
    }
}

fn meshes(world: &mut World) {
    world.insert_resource(ColliderMeshes::new(Box::new(|path| match path {
        "floor.mesh.yaml" => Ok(grid()),
        other => Err(Diagnostic::new(
            code::ASSET_FILE_IO,
            format!("no mesh at `{other}`"),
        )),
    })));
}

/// Scaled time, over a pile on a mesh and a heightfield with a compound in it.
#[test]
fn shapes_in_scaled_time() {
    at_each_thread_count(|| {
        let mut world = World::new();
        floor(&mut world);
        let mesh = Shape::Mesh {
            path: "floor.mesh.yaml".into(),
        };
        spawn(&mut world, mesh, Body::new_static(), [0.0; 3], [0.0; 3]);
        let ground = Shape::Heightfield {
            rows: 3,
            cols: 3,
            heights: vec![0.0, 0.2, 0.0, 0.3, 0.1, 0.3, 0.0, 0.2, 0.0],
            scale: [4.0, 1.0, 4.0],
        };
        spawn(
            &mut world,
            ground,
            Body::new_static(),
            [5.0, 0.0, 0.0],
            [0.0; 3],
        );
        let part = |shape, translation| CompoundPart {
            shape,
            translation,
            rotation: [0.0; 3],
        };
        let dumbbell = Shape::Compound {
            parts: vec![
                part(cube(0.3), [-0.5, 0.0, 0.0]),
                part(Shape::Sphere { radius: 0.3 }, [0.5, 0.0, 0.0]),
            ],
        };
        spawn(
            &mut world,
            dumbbell.clone(),
            rigid(2.0),
            [0.0, 2.0, 0.0],
            [0.0; 3],
        );
        spawn(
            &mut world,
            dumbbell,
            rigid(2.0),
            [4.0, 2.0, 0.0],
            [1.0, 0.0, 0.0],
        );
        for i in 0..5 {
            let at = [(i % 2) as f32 * 4.0, 1.0 + i as f32 * 0.8, 0.2];
            spawn(&mut world, cube(0.3), rigid(1.0), at, [0.0; 3]);
        }
        never_refused(
            world,
            (),
            |_, world, frame| {
                if (30..100).contains(&frame) {
                    let scale = [0.05, 0.3, 0.75, 1.0][(frame % 4) as usize];
                    physics(world).scale_time(scale).unwrap();
                }
            },
            150,
            meshes,
        );
    });
}

/// All bodies removed, then new ones.
#[test]
fn an_emptied_world() {
    at_each_thread_count(|| {
        let mut world = World::new();
        floor(&mut world);
        for i in 0..5 {
            let at = [i as f32 * 0.8, 0.5, 0.0];
            spawn(&mut world, cube(0.5), rigid(1.0), at, [0.0; 3]);
        }
        never_refused(
            world,
            (),
            |_, world, frame| {
                if frame == 40 || frame == 110 {
                    if frame == 110 {
                        physics(world).freeze();
                    }
                    for entity in world.entities().collect::<Vec<_>>() {
                        world.despawn(entity).unwrap();
                    }
                }
                if frame == 70 || frame == 130 {
                    floor(world);
                    for i in 0..3 {
                        let at = [i as f32, 1.0, 0.0];
                        spawn(world, cube(0.5), rigid(1.0), at, [0.0; 3]);
                    }
                }
            },
            160,
            nothing,
        );
    });
}

fn blast(world: &mut World, center: [f32; 3]) {
    physics(world)
        .radial_impulse(Blast {
            center,
            radius: 5.0,
            impulse: 4.0,
            falloff: Falloff::Linear,
            filter: QueryFilter::new(),
        })
        .unwrap();
}

fn heap(world: &mut World, [x, y, z]: [f32; 3]) {
    spawn(
        world,
        Shape::Box {
            half_extents: [20.0, 0.5, 20.0],
        },
        Body::new_static(),
        [x, y - 0.5, z],
        [0.0; 3],
    );
    for i in 0..16_u32 {
        let at = [
            x + (i % 4) as f32 * 0.9 - 1.5,
            y + 0.5 + (i / 8) as f32 * 1.05,
            z + (i / 4 % 2) as f32 * 0.9,
        ];
        spawn(world, cube(0.45), sleepy(), at, [0.0; 3]);
    }
}

const FAR: [f32; 3] = [50_000.0, 0.0, -50_000.0];

/// 50 km from the origin, blasted again and again: every blast's own tick is loaded.
#[test]
fn blasts_far_from_the_origin() {
    at_each_thread_count(|| {
        let mut world = World::new();
        heap(&mut world, FAR);
        never_refused(
            world,
            (),
            |_, world, frame| {
                if frame % 40 == 39 {
                    blast(world, FAR);
                }
            },
            160,
            nothing,
        );
    });
}

/// A hinge with a motor that is retargeted, and a chain of joints.
fn motored() -> (World, EntityId) {
    let mut world = World::new();
    floor(&mut world);
    let base = spawn(
        &mut world,
        cube(0.2),
        Body::new_static(),
        [3.0, 4.0, 2.0],
        [0.0; 3],
    );
    let arm = spawn(&mut world, cube(0.2), rigid(1.0), [4.0, 4.0, 2.0], [0.0; 3]);
    let hinge = JointKind::Hinge {
        axis: [0.0, 0.0, 1.0],
        limits: Some([-90.0, 90.0]),
    };
    world.insert(arm, joint(base, arm, hinge, None)).unwrap();
    let mut last = spawn(
        &mut world,
        cube(0.2),
        Body::new_static(),
        [-3.0, 5.0, 0.0],
        [0.0; 3],
    );
    for i in 1..5 {
        let at = [-3.0 + 0.5 * i as f32, 5.0, 0.0];
        let next = spawn(&mut world, cube(0.15), rigid(1.0), at, [0.0; 3]);
        world
            .insert(next, joint(last, next, ragdoll::ball(60.0), None))
            .unwrap();
        last = next;
    }
    (world, arm)
}

fn retarget(arm: &mut EntityId, world: &mut World, frame: u64) {
    if frame % 25 == 24 {
        let target = if (frame / 25).is_multiple_of(2) {
            -60.0
        } else {
            60.0
        };
        let motor = JointMotor {
            target: vec![target],
            stiffness: 50.0,
            damping: 5.0,
            max_force: Some(100.0),
        };
        world.insert(*arm, motor).unwrap();
    }
}

#[test]
fn joint_motors_at_one_and_64_iterations() {
    at_each_thread_count(|| {
        for iterations in [1, 64] {
            let mut settings = free();
            settings.solver_iterations = iterations;
            settings.stabilization_iterations = iterations;
            let (world, arm) = motored();
            never_refused_with(&settings, world, arm, retarget, 150, nothing);
        }
    });
}

/// The plane: no gravity, locked bodies, a sensor, and blasts.
#[test]
fn planar_space() {
    at_each_thread_count(|| {
        let mut settings = PhysicsSettings::new(PhysicsSpace::Planar);
        settings.gravity = [0.0; 3];
        let mut world = World::new();
        for x in [-6.0, 6.0] {
            let wall = Shape::Box {
                half_extents: [0.5, 1.0, 6.0],
            };
            spawn(
                &mut world,
                wall,
                Body::new_static(),
                [x, 0.0, 0.0],
                [0.0; 3],
            );
        }
        for i in 0..10_u32 {
            let shape = if i % 2 == 0 {
                Shape::Circle { radius: 0.4 }
            } else {
                Shape::Aabb {
                    half_extents: [0.35; 2],
                }
            };
            let at = [(i % 5) as f32 - 2.0, 0.0, (i / 5) as f32];
            let velocity = [(i as f32 - 4.5) * 0.8, 0.0, (i % 3) as f32 - 1.0];
            spawn(&mut world, shape, sleepy(), at, velocity);
        }
        let zone = spawn(
            &mut world,
            cube(1.0),
            Body::new_static(),
            [0.0, 0.0, -2.0],
            [0.0; 3],
        );
        world.get_mut::<Collider>(zone).unwrap().unwrap().sensor = true;
        never_refused_with(
            &settings,
            world,
            (),
            |_, world, frame| {
                if frame % 50 == 30 {
                    blast(world, [0.0, 0.0, 0.5]);
                }
            },
            150,
            nothing,
        );
    });
}

/// A mesh loader that panics on one path: the tick that asks for it is caught part way through.
fn booby_trapped(world: &mut World) {
    world.insert_resource(ColliderMeshes::new(Box::new(|path| {
        assert!(path != "boom.mesh.yaml", "injected loader panic");
        Ok(grid())
    })));
}

#[test]
fn after_a_caught_mesh_loader_panic() {
    at_each_thread_count(|| {
        let mut world = World::new();
        heap(&mut world, [0.0; 3]);
        let mesh = |path: &str| Shape::Mesh { path: path.into() };
        let ground = spawn(
            &mut world,
            mesh("floor.mesh.yaml"),
            Body::new_static(),
            [8.0, 0.0, 0.0],
            [0.0; 3],
        );
        spawn(&mut world, cube(0.4), rigid(1.0), [8.0, 2.0, 0.0], [0.0; 3]);
        never_refused(
            world,
            ground,
            |ground, world, frame| {
                if frame == 51 || frame == 111 {
                    assert!(
                        world.resource::<PhysicsWorld>().is_none(),
                        "tick {frame}: the write system's panic left a physics world"
                    );
                }
                let path = match frame {
                    50 | 110 => "boom.mesh.yaml",
                    51 | 111 => "floor.mesh.yaml",
                    _ => return,
                };
                world.get_mut::<Collider>(*ground).unwrap().unwrap().shape =
                    Shape::Mesh { path: path.into() };
            },
            150,
            booby_trapped,
        );
    });
}

/// A box too large for its bounding box once turned: the step disables its collider.
#[test]
fn a_quarantined_collider() {
    at_each_thread_count(|| {
        let mut world = World::new();
        let huge = spawn(&mut world, cube(2.4e38), rigid(1.0), [0.0; 3], [0.0; 3]);
        // 45 degrees about (1, 1, 1).
        let turn = std::f32::consts::FRAC_PI_8;
        let axis = ludion_core::math::sin(turn) / ludion_core::math::sqrt(3.0);
        world.get_mut::<TestPose>(huge).unwrap().unwrap().rotation =
            [axis, axis, axis, ludion_core::math::cos(turn)];
        never_refused(world, huge, |_, _, _| {}, 40, nothing);
    });
}

/// A world with nothing in it, before and after its first step.
#[test]
fn an_empty_world() {
    at_each_thread_count(|| {
        let bytes = PhysicsWorld::new(TickRate::DEFAULT).to_bytes().unwrap();
        assert!(load(&bytes, 0).to_bytes().unwrap() == bytes);
        never_refused(
            World::new(),
            (),
            |_, _, _| {},
            30,
            |world| {
                world.insert_resource(PhysicsWorld::new(TickRate::DEFAULT));
            },
        );
    });
}

thread_local! {
    /// The contact caches `sliding_over_shapes` has seen a blob hold.
    static CACHES: std::cell::RefCell<std::collections::BTreeSet<&'static str>> =
        const { std::cell::RefCell::new(std::collections::BTreeSet::new()) };
}

fn solver_of(blob: &[u8]) -> rapier3d::pipeline::PhysicsWorld {
    use bincode::Options;
    // The body, after magic, version and pin, starts with the solver world.
    let start = 10 + usize::from(u16::from_le_bytes([blob[8], blob[9]]));
    bincode::DefaultOptions::new()
        .with_fixint_encoding()
        .allow_trailing_bytes()
        .deserialize(&blob[start..])
        .unwrap()
}

/// Notes which contact caches the world's blob holds.
fn note_caches(world: &mut World) {
    let Some(blob) = blob_of(world) else { return };
    let solver = solver_of(&blob);
    CACHES.with_borrow_mut(|seen| {
        seen.extend(
            solver
                .narrow_phase
                .contact_pairs()
                .filter_map(|pair| pair.workspace_kind()),
        );
    });
}

/// A mesh of 4 by 4 squares, 8 m to a side, with low bumps.
fn bumps(raise: f32) -> TriangleMesh {
    let mut vertices = Vec::new();
    for z in 0..5u32 {
        for x in 0..5u32 {
            let y = 0.2 + raise * ((x + 2 * z) % 3) as f32 * 0.08;
            vertices.push([x as f32 * 2.0 - 4.0, y, z as f32 * 2.0 - 4.0]);
        }
    }
    let mut triangles = Vec::new();
    for row in 0..4u32 {
        for col in 0..4u32 {
            let a = row * 5 + col;
            let (b, c, d) = (a + 1, a + 5, a + 6);
            triangles.push([a, c, b]);
            triangles.push([b, c, d]);
        }
    }
    TriangleMesh {
        vertices,
        triangles,
        hash: u64::from(raise.to_bits()),
        ..Default::default()
    }
}

fn ground_shapes(world: &mut World) {
    world.insert_resource(ColliderMeshes::new(Box::new(|path| match path {
        "bumps.mesh.yaml" => Ok(bumps(1.0)),
        "raised.mesh.yaml" => Ok(bumps(2.0)),
        other => Err(Diagnostic::new(
            code::ASSET_FILE_IO,
            format!("no mesh at `{other}`"),
        )),
    })));
    world.insert_resource(TerrainGrids::new(Box::new(|_| {
        Ok(TerrainGrid {
            size: [6, 5],
            spacing: 1.6,
            heights: (0..30).map(|i| (i % 4) as f32 * 0.1).collect(),
            hash: 3,
            cells: None,
            water: None,
        })
    })));
}

fn field(peak: f32) -> Shape {
    let mut heights = vec![0.0; 25];
    for (i, height) in heights.iter_mut().enumerate() {
        *height = if i % 3 == 0 { peak } else { 0.05 };
    }
    Shape::Heightfield {
        rows: 5,
        cols: 5,
        heights,
        scale: [8.0, 1.0, 8.0],
    }
}

fn lumps(spread: f32) -> Shape {
    let part = |shape, translation| CompoundPart {
        shape,
        translation,
        rotation: [0.0; 3],
    };
    let points = vec![
        [-0.3, -0.25, -0.3],
        [0.3, -0.25, -0.3],
        [0.0, -0.25, 0.35],
        [0.0, 0.3, 0.0],
    ];
    Shape::Compound {
        parts: vec![
            part(Shape::Convex { points }, [-spread, 0.0, 0.0]),
            part(cube(0.25), [spread, 0.0, 0.0]),
            part(Shape::Sphere { radius: 0.2 }, [0.0, 0.0, spread]),
        ],
    }
}

/// Bodies sliding over a mesh, a heightfield, a terrain and compounds, asleep and woken, while the
/// shapes under and among them are edited.
#[test]
fn sliding_over_shapes() {
    at_each_thread_count(|| {
        CACHES.with_borrow_mut(|seen| seen.clear());
        let mut world = World::new();
        ground_shapes(&mut world);
        let still = [0.0; 3];
        let mesh_of = |path: &str| Shape::Mesh { path: path.into() };
        let mesh = spawn(
            &mut world,
            mesh_of("bumps.mesh.yaml"),
            Body::new_static(),
            [0.0; 3],
            still,
        );
        let hills = spawn(
            &mut world,
            field(0.3),
            Body::new_static(),
            [9.0, 0.0, 0.0],
            still,
        );
        let land = world.spawn();
        world.insert(land, TestPose::at([-9.0, 0.0, 0.0])).unwrap();
        let terrain = Terrain {
            source: "land.terrain.yaml".into(),
            edge_walls: true,
        };
        world.insert(land, terrain).unwrap();
        let post = spawn(
            &mut world,
            lumps(0.6),
            Body::new_static(),
            [3.0, 0.5, 2.0],
            still,
        );
        let mut movers = Vec::new();
        for (i, x) in [-9.0, -1.0, 0.0, 1.0, 8.0, 9.0, 10.0]
            .into_iter()
            .enumerate()
        {
            let z = (i % 3) as f32 - 1.0;
            let at = [x as f32, 1.2, z];
            let shape = match i % 3 {
                0 => lumps(0.3),
                1 => cube(0.3),
                _ => Shape::Sphere { radius: 0.3 },
            };
            let body = if i % 2 == 0 { sleepy() } else { rigid(1.0) };
            movers.push(spawn(&mut world, shape, body, at, [1.5, 0.0, 0.5]));
        }
        // One compound and one ball fall on the standing compound.
        movers.push(spawn(
            &mut world,
            lumps(0.3),
            rigid(1.0),
            [3.0, 2.0, 2.0],
            still,
        ));
        movers.push(spawn(
            &mut world,
            Shape::Sphere { radius: 0.3 },
            rigid(1.0),
            [3.6, 1.4, 2.0],
            still,
        ));
        never_refused(
            world,
            (movers, [mesh, hills, post]),
            |(movers, [mesh, hills, post]), world, frame| {
                let mut edit = |entity, shape: Shape| {
                    world.get_mut::<Collider>(entity).unwrap().unwrap().shape = shape;
                };
                match frame {
                    40 => edit(*post, lumps(0.9)),
                    55 => edit(movers[0], cube(0.3)),
                    70 => edit(
                        *mesh,
                        Shape::Mesh {
                            path: "raised.mesh.yaml".into(),
                        },
                    ),
                    85 => edit(*hills, field(0.6)),
                    100 => edit(movers[0], lumps(0.4)),
                    120 => edit(movers[2], lumps(0.3)),
                    // Frozen, with a shape changed: the old pairs are still in the graph.
                    130 => {
                        edit(*post, lumps(0.5));
                        physics(world).freeze();
                    }
                    145 => edit(movers[4], Shape::Sphere { radius: 0.4 }),
                    _ => {}
                }
                if frame % 45 == 44 {
                    for (i, &mover) in movers.iter().enumerate() {
                        let way = if (i as u64 + frame / 45).is_multiple_of(2) {
                            1.0
                        } else {
                            -1.0
                        };
                        world.get_mut::<Velocity>(mover).unwrap().unwrap().linear =
                            [1.2 * way, 1.0, -0.6 * way];
                    }
                }
                if frame % 9 == 3 {
                    note_caches(world);
                }
            },
            200,
            ground_shapes,
        );
        let seen = CACHES.with_borrow(|seen| seen.iter().copied().collect::<Vec<_>>());
        assert_eq!(
            seen,
            [
                "composite-composite",
                "composite-shape",
                "heightfield-composite",
                "heightfield-shape",
                "mesh-shape"
            ]
        );
    });
}

/// `count` points spread evenly over a sphere of radius 1.
fn even_sphere(count: u16) -> Vec<[f32; 3]> {
    let golden = std::f32::consts::PI * (3.0 - math::sqrt(5.0));
    (0..count)
        .map(|i| {
            let y = 1.0 - 2.0 * (f32::from(i) + 0.5) / f32::from(count);
            let ring = math::sqrt(1.0 - y * y);
            let angle = golden * f32::from(i);
            [ring * math::cos(angle), y, ring * math::sin(angle)]
        })
        .collect()
}

/// Neighbouring triangles of so dense a hull are close enough to coplanar that parry drops every
/// edge between them and keeps no face. Balls and rays work on it.
#[test]
fn a_smooth_hull_with_no_face() {
    at_each_thread_count(|| {
        let mut world = World::new();
        let hull = Shape::Convex {
            points: even_sphere(18_500),
        };
        spawn(&mut world, hull, Body::new_static(), [0.0; 3], [0.0; 3]);
        let ball = Shape::Sphere { radius: 0.3 };
        spawn(&mut world, ball, rigid(1.0), [0.0, 1.3, 0.0], [0.0; 3]);
        never_refused(
            world,
            (),
            |_, world, frame| {
                if frame != 5 {
                    return;
                }
                let solver = solver_of(&blob_of(world).unwrap());
                let faces: Vec<usize> = solver
                    .colliders
                    .iter()
                    .filter_map(|(_, c)| c.shape().as_convex_polyhedron())
                    .map(|hull| hull.faces().len())
                    .collect();
                assert_eq!(faces, [0]);
                let touching = solver
                    .narrow_phase
                    .contact_pairs()
                    .any(|pair| pair.has_any_active_contact());
                assert!(touching, "the ball does not rest on the hull");
            },
            30,
            nothing,
        );
    });
}
