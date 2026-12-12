//! Many `ThrustMotor` bodies give the same bits at 1, 2 and 8 threads. `move_thrust` itself is
//! serial; what splits across workers is the physics step the motors feed, so the scene is large
//! enough for it: each of the motors pushes its own rigid prop.

#[allow(dead_code)]
mod common;

use common::TestPose;
use ludion_core::ids::EntityId;
use ludion_core::par::with_threads;
use ludion_core::rng::DeterministicRng;
use ludion_core::time::{FrameIndex, GameClock, TickRate};
use ludion_ecs::{Schedule, SystemCtx, SystemPanic, World};
use ludion_physics::{
    NoParent, PhysicsSettings, PhysicsSpace, PhysicsWorld, ThrustIntent, ThrustLinear, ThrustMotor,
    ThrustMotorState, install, move_thrust,
};
use ludion_spatial::{Body, Collider, RigidBody, Shape, Velocity};

const PAIRS: usize = 600;
const TICKS: usize = 60;
/// Metres between neighbouring motors: far enough that no pair meets another.
const SPACING: f32 = 20.0;

struct Scene {
    world: World,
    schedule: Schedule,
    frame: u64,
}

impl Scene {
    fn new() -> Scene {
        let mut world = World::new();
        world.insert_resource(GameClock::default());
        let mut schedule = Schedule::new();
        let settings = PhysicsSettings {
            gravity: [0.0; 3],
            ..PhysicsSettings::new(PhysicsSpace::Free)
        };
        install::<TestPose, NoParent>(&mut schedule, settings);
        let mut scene = Scene {
            world,
            schedule,
            frame: 0,
        };
        scene.step();
        scene
    }

    fn step(&mut self) {
        let clock = *self.world.resource::<GameClock>().unwrap();
        let ctx =
            SystemCtx::new(FrameIndex::new(self.frame), TickRate::DEFAULT).with_clock(&clock, true);
        self.schedule.run(&mut self.world, &ctx);
        if let Some(panic) = self.world.resource::<SystemPanic>() {
            panic!("{} panicked: {}", panic.system, panic.message);
        }
        self.frame += 1;
    }

    fn sphere(&mut self, at: [f32; 3], body: Body) -> EntityId {
        let entity = self.world.spawn();
        self.world.insert(entity, TestPose::at(at)).unwrap();
        self.world
            .insert(
                entity,
                Collider {
                    shape: Shape::Sphere { radius: 0.5 },
                    body,
                    layer: None,
                    sensor: false,
                },
            )
            .unwrap();
        self.world.insert(entity, Velocity::default()).unwrap();
        entity
    }
}

struct Run {
    /// Pose, velocity and motor state of every body after every tick.
    bits: Vec<Vec<u32>>,
    world: Vec<u8>,
    /// Kinematic-rigid contact pairs touching, and bodies that moved, on the middle tick.
    touching: usize,
    moved: usize,
}

/// A unit vector drawn evenly enough over the sphere.
fn direction(rng: &mut DeterministicRng) -> [f32; 3] {
    loop {
        let v = [0; 3].map(|_| rng.next_f32() * 2.0 - 1.0);
        let square = v[0] * v[0] + v[1] * v[1] + v[2] * v[2];
        if (0.01..=1.0).contains(&square) {
            let length = ludion_core::math::sqrt(square);
            return v.map(|c| c / length);
        }
    }
}

fn run() -> Run {
    let mut scene = Scene::new();
    let mut rng = DeterministicRng::new(7);
    let motor = ThrustMotor {
        max_speed: 6.0,
        acceleration: 30.0,
        strafe_acceleration: 30.0,
        lift_acceleration: 30.0,
        ..ThrustMotor::default()
    };
    let mut bodies = Vec::with_capacity(2 * PAIRS);
    let mut drivers = Vec::with_capacity(PAIRS);
    for i in 0..PAIRS {
        let at = [i % 10, i / 10 % 10, i / 100].map(|c| c as f32 * SPACING);
        let way = direction(&mut rng);
        let driver = scene.sphere(at, Body::new_kinematic());
        scene.world.insert(driver, motor.clone()).unwrap();
        let ahead = [0, 1, 2].map(|k| at[k] + way[k] * 1.02);
        let prop = scene.sphere(
            ahead,
            Body::Rigid(RigidBody {
                mass: 5.0,
                ..RigidBody::default()
            }),
        );
        bodies.extend([driver, prop]);
        drivers.push((driver, way.map(|c| c * motor.max_speed)));
    }
    scene.step();

    let mut out = Run {
        bits: Vec::with_capacity(TICKS),
        world: Vec::new(),
        touching: 0,
        moved: 0,
    };
    for tick in 0..TICKS {
        let before: Vec<TestPose> = bodies
            .iter()
            .map(|&body| common::pose_of(&scene.world, body))
            .collect();
        scene.world.resource_mut::<GameClock>().unwrap().advance();
        for &(driver, velocity) in &drivers {
            let intent = ThrustIntent {
                linear: ThrustLinear::Velocity(velocity),
                ..ThrustIntent::default()
            };
            move_thrust::<TestPose>(&mut scene.world, driver, intent).expect("moves");
        }
        scene.step();
        let mut bits = Vec::new();
        for (&body, before) in bodies.iter().zip(&before) {
            let pose = common::pose_of(&scene.world, body);
            let velocity = *scene.world.get::<Velocity>(body).unwrap().unwrap();
            let state = scene.world.get::<ThrustMotorState>(body).unwrap();
            bits.extend(
                pose.translation
                    .iter()
                    .chain(&pose.rotation)
                    .chain(&velocity.linear)
                    .chain(&velocity.angular)
                    .chain(state.iter().flat_map(|s| &s.remainder))
                    .map(|c| c.to_bits()),
            );
            if tick == TICKS / 2 {
                out.moved += usize::from(pose != *before);
            }
        }
        out.bits.push(bits);
        if tick == TICKS / 2 {
            let physics = scene.world.resource::<PhysicsWorld>().unwrap();
            out.touching = physics.contact_pair_census().rigid_kinematic.touching;
        }
    }
    out.world = scene
        .world
        .resource::<PhysicsWorld>()
        .unwrap()
        .to_bytes()
        .expect("the physics world encodes");
    out
}

#[test]
fn many_thrust_motors_give_the_same_bits_at_any_thread_count() {
    let one = with_threads(1, run);
    println!(
        "{} touching pairs, {} moved bodies",
        one.touching, one.moved
    );
    // Four blocks of contact pairs and more than one chunk of moved colliders.
    assert!(one.touching >= 256, "{} touching pairs", one.touching);
    assert!(one.moved > 1024, "{} moved bodies", one.moved);
    for threads in [2, 8] {
        let other = with_threads(threads, run);
        for (tick, (a, b)) in one.bits.iter().zip(&other.bits).enumerate() {
            assert!(a == b, "{threads} threads differ at tick {tick}");
        }
        assert!(
            one.world == other.world,
            "{threads} threads: the physics world differs"
        );
    }
}
