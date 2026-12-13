//! A [`CharacterMotor`] far from the origin: the part of a move its `f32` feet cannot hold is
//! carried to the next, so slow walks keep their speed, and near the origin nothing changes.

mod common;

use std::sync::{Arc, Mutex};

use common::{TestPose, pose_of, tick};
use ludion_core::ids::EntityId;
use ludion_core::math::sin_cos;
use ludion_core::time::TickRate;
use ludion_ecs::{Schedule, World};
use ludion_physics::{
    CharacterMotor, CharacterMotorState, MotorError, NoParent, PhysicsSpace, install,
    move_character, move_characters, suspend_character, teleport_character,
};
use ludion_spatial::{Body, Collider, Shape};

const RADIUS: f32 = 0.28;
const SKIN: f32 = 0.01;
const FAR: f32 = 50_000.0;
const FLAT: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

fn dt() -> f32 {
    TickRate::DEFAULT.seconds_per_tick() as f32
}

fn spawn_box(world: &mut World, center: [f32; 3], half: [f32; 3], rotation: [f32; 4]) {
    let entity = world.spawn();
    world
        .insert(
            entity,
            TestPose {
                translation: center,
                rotation,
            },
        )
        .unwrap();
    world
        .insert(
            entity,
            Collider {
                shape: Shape::Box { half_extents: half },
                body: Body::new_static(),
                layer: None,
                sensor: false,
            },
        )
        .unwrap();
}

/// A static floor whose top is `y = 0`, centred under `(x, z)`.
fn floor(world: &mut World, x: f32, z: f32) {
    spawn_box(world, [x, -0.5, z], [30.0, 0.5, 30.0], FLAT);
}

struct Rig {
    world: World,
    schedule: Schedule,
    hero: EntityId,
    drive: Arc<Mutex<[f32; 3]>>,
    frame: u64,
}

impl Rig {
    /// A hero at `feet` moved every tick by [`Rig::drive`], through `move_character` or a batch
    /// of one.
    fn new(feet: [f32; 3], batched: bool, build: impl FnOnce(&mut World)) -> Rig {
        let mut world = World::new();
        build(&mut world);
        let hero = world.spawn();
        world.insert(hero, TestPose::at(feet)).unwrap();
        world
            .insert(
                hero,
                CharacterMotor {
                    radius: RADIUS,
                    height: 0.9,
                    step_height: 0.25,
                    skin_width: SKIN,
                    ..CharacterMotor::default()
                },
            )
            .unwrap();
        let drive: Arc<Mutex<[f32; 3]>> = Arc::default();
        let input = drive.clone();
        let mut schedule = Schedule::new();
        schedule.add_system_shared(
            "test-motor",
            Arc::new(move |world: &mut World, _: &ludion_ecs::SystemCtx| {
                let displacement = *input.lock().unwrap();
                if batched {
                    let mut out = [Err(MotorError::NoPhysicsWorld)];
                    move_characters::<TestPose, NoParent>(world, &[(hero, displacement)], &mut out);
                } else {
                    let _ = move_character::<TestPose, NoParent>(world, hero, displacement);
                }
            }),
        );
        install::<TestPose, NoParent>(&mut schedule, PhysicsSpace::Free);
        Rig {
            world,
            schedule,
            hero,
            drive,
            frame: 0,
        }
    }

    fn walk(&mut self, displacement: [f32; 3], ticks: u64) -> &mut Rig {
        *self.drive.lock().unwrap() = displacement;
        for _ in 0..ticks {
            tick(&mut self.world, &mut self.schedule, self.frame);
            self.frame += 1;
        }
        self
    }

    fn feet(&self) -> [f32; 3] {
        pose_of(&self.world, self.hero).translation
    }

    fn state(&self) -> CharacterMotorState {
        self.world
            .get::<CharacterMotorState>(self.hero)
            .unwrap()
            .cloned()
            .expect("the motor writes its state")
    }

    fn remainder_bits(&self) -> [u32; 3] {
        self.state().remainder.map(f32::to_bits)
    }
}

#[test]
fn motor_slow_walk_keeps_its_speed_at_50_km() {
    const DIAGONAL: f32 = std::f32::consts::FRAC_1_SQRT_2;
    for at in [FAR, -FAR] {
        for (x, z, along) in [
            (at, 0.0, [1.0, 0.0]),
            (0.0, at, [0.0, 1.0]),
            (at, at, [DIAGONAL, DIAGONAL]),
        ] {
            for speed in [0.01, 0.05, 0.12, 1.0] {
                let mut rig = Rig::new([x, SKIN, z], false, |world| floor(world, x, z));
                rig.walk([0.0, -0.05, 0.0], 5);
                let start = rig.feet();
                let step = speed * dt();
                rig.walk([along[0] * step, -0.05, along[1] * step], 600);
                let end = rig.feet();
                let (dx, dz) = (end[0] - start[0], end[2] - start[2]);
                let moved = (dx * dx + dz * dz).sqrt();
                let asked = speed * 600.0 * dt();
                println!("50km ({x}, {z}) {speed} m/s over 10 s: asked {asked}, moved {moved}");
                let allowed = (asked * 0.01).max(0.004);
                assert!(
                    (moved - asked).abs() <= allowed,
                    "({x}, {z}), {speed} m/s: asked {asked}, moved {moved}"
                );
            }
        }
    }
}

/// Where a 3 s walk at 1 m/s up a 30° slope through `(x, z)` ends, relative to where it starts.
fn slope_walk(x: f32, z: f32) -> [f32; 3] {
    let (s, c) = sin_cos(30f32.to_radians());
    let (half_s, half_c) = sin_cos(15f32.to_radians());
    let start = [x - 3.0, -3.0 * s / c + 0.2, z];
    let mut rig = Rig::new(start, false, |world| {
        // Rising toward +x, its top through `(x, 0, z)`.
        spawn_box(
            world,
            [x + 0.25 * s, -0.25 * c, z],
            [5.0, 0.25, 5.0],
            [0.0, 0.0, half_s, half_c],
        );
    });
    rig.walk([0.0, -0.05, 0.0], 30);
    assert!(rig.state().grounded, "settled on the slope");
    let from = rig.feet();
    rig.walk([dt(), -0.05, 0.0], 180);
    let to = rig.feet();
    [to[0] - from[0], to[1] - from[1], to[2] - from[2]]
}

#[test]
fn motor_thirty_degree_slope_at_50_km_matches_the_origin() {
    let near = slope_walk(0.0, 0.0);
    let far = slope_walk(FAR, FAR);
    println!("30 degree slope, 3 s at 1 m/s: at the origin {near:?}, at 50 km {far:?}");
    assert!(near[0] > 1.0 && near[1] > 0.5, "climbed: {near:?}");
    for axis in 0..3 {
        assert!((far[axis] - near[axis]).abs() < 0.01, "{near:?} vs {far:?}");
    }
}

#[test]
fn motor_remainder_is_zero_within_512_m() {
    let mut rig = Rig::new([300.0, SKIN, -300.0], false, |world| {
        floor(world, 300.0, -300.0)
    });
    let step = 0.37 * dt();
    rig.walk([0.0, -0.05, 0.0], 5);
    for _ in 0..300 {
        rig.walk([step, -0.05, step], 1);
        assert_eq!(rig.remainder_bits(), [0; 3]);
        let json = serde_json::to_value(rig.state()).unwrap();
        assert!(json.get("remainder").is_none(), "{json}");
    }
}

#[test]
fn motor_batch_and_single_agree_at_50_km() {
    let [mut single, mut batch] =
        [false, true].map(|batched| Rig::new([FAR, SKIN, FAR], batched, |w| floor(w, FAR, FAR)));
    let step = 0.05 * dt();
    for _ in 0..300 {
        single.walk([step, -0.05, step], 1);
        batch.walk([step, -0.05, step], 1);
        assert_eq!(
            single.feet().map(f32::to_bits),
            batch.feet().map(f32::to_bits)
        );
        if single.frame > 1 {
            assert_eq!(single.remainder_bits(), batch.remainder_bits());
        }
    }
    assert!(single.feet()[0] > FAR, "walked: {:?}", single.feet());
}

#[test]
fn motor_remainder_does_not_push_into_a_wall_at_50_km() {
    let face = FAR + 1.0;
    let mut rig = Rig::new([face - RADIUS - 0.05, SKIN, FAR], false, |world| {
        floor(world, FAR, FAR);
        spawn_box(world, [face + 0.5, 1.0, FAR], [0.5, 1.0, 5.0], FLAT);
    });
    let step = 0.05 * dt();
    rig.walk([0.0, -0.05, 0.0], 5);
    let gap = |rig: &Rig| f64::from(face) - f64::from(rig.feet()[0]) - f64::from(RADIUS);
    let mut settled = None;
    for n in 0..300 {
        rig.walk([step, -0.05, 0.0], 1);
        assert!(gap(&rig) >= f64::from(SKIN / 2.0), "gap {}", gap(&rig));
        if n >= 240 {
            let feet = rig.feet().map(f32::to_bits);
            assert_eq!(*settled.get_or_insert(feet), feet, "jitter at tick {n}");
        }
    }
    assert!(gap(&rig) < f64::from(2.0 * SKIN), "reached: {}", gap(&rig));
}

#[test]
fn motor_teleport_and_suspend_clear_the_remainder() {
    let mut rig = Rig::new([FAR, SKIN, FAR], false, |w| floor(w, FAR, FAR));
    let step = 0.01 * dt();
    let owing = |rig: &mut Rig| {
        rig.walk([0.0, -0.05, 0.0], 5);
        rig.walk([step, -0.05, step], 7);
        assert_ne!(rig.state().remainder, [0.0; 3], "a move is owed");
    };

    owing(&mut rig);
    let feet = rig.feet();
    teleport_character::<TestPose>(&mut rig.world, rig.hero, feet, 0.0).unwrap();
    assert_eq!(rig.remainder_bits(), [0; 3]);

    owing(&mut rig);
    suspend_character(&mut rig.world, rig.hero).unwrap();
    assert_eq!(rig.remainder_bits(), [0; 3]);
}
