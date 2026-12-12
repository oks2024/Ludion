//! `ThrustPlane`'s spring, and the hard lock it leaves untouched. Each test calls `move_thrust`
//! between ticks of a world that has `install`'s systems.

#[allow(dead_code)]
mod common;

use common::TestPose;
use ludion_core::ids::EntityId;
use ludion_core::math::{cos, euler_xyz_degrees_to_quat, sin};
use ludion_core::time::{FrameIndex, GameClock, TickRate};
use ludion_ecs::{Schedule, SemanticValidate, SystemCtx, SystemPanic, World};
use ludion_physics::{
    NoParent, PhysicsSettings, PhysicsSpace, ThrustCollision, ThrustIntent, ThrustLinear,
    ThrustMotor, ThrustMotorState, ThrustPlane, ThrustReport, ThrustSpring, ThrustTurn, install,
    move_thrust, thrust_motor_fault,
};
use ludion_spatial::{Body, Collider, Plane, Shape, Velocity};
use serde_json::json;

struct Rig {
    world: World,
    schedule: Schedule,
    frame: u64,
    body: EntityId,
}

fn cuboid(half: [f32; 3]) -> Shape {
    Shape::Box { half_extents: half }
}

fn free_space() -> PhysicsSettings {
    PhysicsSettings {
        gravity: [0.0; 3],
        ..PhysicsSettings::new(PhysicsSpace::Free)
    }
}

fn rig(shape: Shape, motor: ThrustMotor, pose: TestPose) -> Rig {
    let mut world = World::new();
    world.insert_resource(GameClock::default());
    let body = world.spawn();
    world.insert(body, pose).unwrap();
    world
        .insert(
            body,
            Collider {
                shape,
                body: Body::new_kinematic(),
                layer: None,
                sensor: false,
            },
        )
        .unwrap();
    world.insert(body, motor).unwrap();
    let mut schedule = Schedule::new();
    install::<TestPose, NoParent>(&mut schedule, free_space());
    let mut rig = Rig {
        world,
        schedule,
        frame: 0,
        body,
    };
    rig.tick();
    rig
}

impl Rig {
    fn run(&mut self) {
        let clock = *self.world.resource::<GameClock>().unwrap();
        let ctx =
            SystemCtx::new(FrameIndex::new(self.frame), TickRate::DEFAULT).with_clock(&clock, true);
        self.schedule.run(&mut self.world, &ctx);
        if let Some(panic) = self.world.resource::<SystemPanic>() {
            panic!("{} panicked: {}", panic.system, panic.message);
        }
        self.frame += 1;
    }

    fn tick(&mut self) {
        self.world.resource_mut::<GameClock>().unwrap().advance();
        self.run();
    }

    /// One tick with `intent`: the move, then the step.
    fn drive(&mut self, intent: ThrustIntent) -> ThrustReport {
        self.world.resource_mut::<GameClock>().unwrap().advance();
        let report = move_thrust::<TestPose>(&mut self.world, self.body, intent).expect("moves");
        self.run();
        report
    }

    /// Spawns a collider and steps once so the solver has it.
    fn collider(&mut self, pose: TestPose, shape: Shape, body: Body) -> EntityId {
        let entity = self.world.spawn();
        self.world.insert(entity, pose).unwrap();
        self.world
            .insert(
                entity,
                Collider {
                    shape,
                    body,
                    layer: None,
                    sensor: false,
                },
            )
            .unwrap();
        self.tick();
        entity
    }

    fn pose(&self) -> TestPose {
        *self.world.get::<TestPose>(self.body).unwrap().unwrap()
    }

    fn velocity(&self) -> Velocity {
        self.world
            .get::<Velocity>(self.body)
            .unwrap()
            .copied()
            .unwrap_or_default()
    }

    fn remainder(&self) -> [f32; 3] {
        self.world
            .get::<ThrustMotorState>(self.body)
            .unwrap()
            .map_or([0.0; 3], |s| s.remainder)
    }

    fn set_motor(&mut self, edit: impl FnOnce(&mut ThrustMotor)) {
        let mut motor = self
            .world
            .get::<ThrustMotor>(self.body)
            .unwrap()
            .unwrap()
            .clone();
        edit(&mut motor);
        self.world.insert(self.body, motor).unwrap();
    }
}

fn fnv(hash: u64, values: &[f32]) -> u64 {
    values
        .iter()
        .flat_map(|v| v.to_bits().to_le_bytes())
        .fold(hash, |h, byte| {
            (h ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
        })
}

/// A room on a hard plane, driven by a script that meets a slanted wall and a moving one.
fn hard_lock_run(axes: Plane, collision: ThrustCollision, mut hash: u64) -> u64 {
    // `u` is across, `v` ahead, `n` the plane's normal; far enough out that moves are rounded.
    let place = move |u: f32, v: f32, n: f32| match axes {
        Plane::Xz => [1000.0 + u, n, -1000.0 - v],
        Plane::Xy => [1000.0 + u, 1000.0 + v, n],
    };
    let turned = |tilt: f32, yaw: f32| match axes {
        Plane::Xz => euler_xyz_degrees_to_quat([tilt, yaw, 0.0]),
        Plane::Xy => euler_xyz_degrees_to_quat([tilt, 0.0, yaw]),
    };
    let flat = move |u: f32, v: f32, n: f32| match axes {
        Plane::Xz => [u, n, v],
        Plane::Xy => [u, v, n],
    };
    let motor = ThrustMotor {
        strafe_acceleration: 6.0,
        lift_acceleration: 9.0,
        collision,
        plane: Some(ThrustPlane {
            axes,
            at: 0.0,
            spring: None,
        }),
        ..ThrustMotor::default()
    };
    let start = TestPose::at(place(0.0, 0.0, 0.0));
    let mut rig = rig(Shape::Sphere { radius: 0.5 }, motor, start);
    let slanted = rig.collider(
        TestPose {
            translation: place(0.0, 8.0, 0.0),
            rotation: turned(20.0, 25.0),
        },
        cuboid(flat(12.0, 1.0, 6.0)),
        Body::new_static(),
    );
    let mut behind = -4.0;
    let driven = rig.collider(
        TestPose::at(place(0.0, behind, 0.0)),
        cuboid(flat(12.0, 1.0, 6.0)),
        Body::new_kinematic(),
    );
    let (mut hit, mut pushed) = (0, 0);
    for tick in 0..180 {
        if tick == 90 {
            rig.set_motor(|m| m.plane.as_mut().unwrap().at = 0.25);
        }
        behind += 2.0 / 60.0;
        rig.world
            .insert(driven, TestPose::at(place(0.0, behind, 0.0)))
            .unwrap();
        let linear = if (60..120).contains(&tick) {
            let [x, y, z] = flat(3.0, -7.0, 3.0);
            let z = if axes == Plane::Xz { -z } else { z };
            ThrustLinear::Velocity([x, y, z])
        } else {
            ThrustLinear::Axes {
                forward: 1.0,
                right: 0.25,
                up: 1.0,
            }
        };
        let turn = ThrustTurn::Rates {
            pitch: 0.5,
            yaw: if (60..120).contains(&tick) { -0.4 } else { 0.2 },
            roll: 0.5,
        };
        let report = rig.drive(ThrustIntent { linear, turn });
        hit += report
            .contacts
            .iter()
            .filter(|c| c.entity == slanted)
            .count();
        pushed += report
            .contacts
            .iter()
            .filter(|c| c.entity == driven)
            .count();
        let (pose, velocity) = (rig.pose(), rig.velocity());
        hash = fnv(hash, &pose.translation);
        hash = fnv(hash, &pose.rotation);
        hash = fnv(hash, &velocity.linear);
        hash = fnv(hash, &velocity.angular);
        hash = fnv(hash, &rig.remainder());
    }
    assert!(
        hit > 0 && pushed > 0,
        "{axes:?} {collision:?}: slanted wall met {hit} times, moving wall {pushed}"
    );
    hash
}

#[test]
fn thrust_the_hard_lock_is_unchanged_bit_for_bit() {
    let mut hash = 0xcbf2_9ce4_8422_2325;
    for axes in [Plane::Xz, Plane::Xy] {
        for collision in [
            ThrustCollision::Slide,
            ThrustCollision::Bounce { restitution: 0.5 },
        ] {
            hash = hard_lock_run(axes, collision, hash);
        }
    }
    assert_eq!(hash, 0xf1e2_b2f9_691c_d1f4, "{hash:#018x}");
}

// ---------------------------------------------------------------------------------------------
// The spring. Every room is seeded: a random plane, collision mode, tunables and `at`, near the
// origin, at 1 km or at 50 km on every axis. Heights are read along the plane's normal.

const SEEDS: u64 = 60;
const SKIN: f32 = 0.01;
const RADIUS: f32 = 0.5;

fn dt() -> f32 {
    #[allow(clippy::cast_possible_truncation)]
    let dt = TickRate::DEFAULT.seconds_per_tick() as f32;
    dt
}

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Rng {
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        for _ in 0..5 {
            rng.unit();
        }
        rng
    }

    fn unit(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        #[allow(clippy::cast_precision_loss)]
        let unit = (self.0 >> 40) as f32 / (1u64 << 24) as f32;
        unit
    }

    fn range(&mut self, low: f32, high: f32) -> f32 {
        low + self.unit() * (high - low)
    }

    fn sign(&mut self) -> f32 {
        if self.unit() < 0.5 { -1.0 } else { 1.0 }
    }
}

#[derive(Clone, Copy, Debug)]
struct Case {
    seed: u64,
    far: f32,
    axes: Plane,
    collision: ThrustCollision,
    response: f32,
    max_offset: f32,
    /// The world coordinate along the normal the case is built around.
    base: f32,
    /// The body's first heading, in degrees about the normal.
    yaw: f32,
}

impl Case {
    fn new(seed: u64) -> (Case, Rng) {
        let mut rng = Rng::new(seed);
        let far = [0.0, 1000.0, 50_000.0][(seed % 3) as usize];
        let axes = if (seed / 3).is_multiple_of(2) {
            Plane::Xz
        } else {
            Plane::Xy
        };
        let collision = match (seed / 6) % 3 {
            0 => ThrustCollision::Slide,
            1 => ThrustCollision::Stop,
            _ => ThrustCollision::Bounce {
                restitution: rng.range(0.3, 1.0),
            },
        };
        let case = Case {
            seed,
            far,
            axes,
            collision,
            response: rng.range(0.5, 20.0),
            max_offset: rng.range(0.2, 3.0),
            base: far + rng.range(-5.0, 5.0),
            yaw: rng.range(-180.0, 180.0),
        };
        (case, rng)
    }

    fn motor(&self) -> ThrustMotor {
        ThrustMotor {
            collision: self.collision,
            plane: Some(ThrustPlane {
                axes: self.axes,
                at: self.base,
                spring: Some(ThrustSpring {
                    response: self.response,
                    max_offset: self.max_offset,
                }),
            }),
            ..ThrustMotor::default()
        }
    }

    /// No thrust and no speed limit of its own: only the spring and contacts move it.
    fn passive(&self) -> ThrustMotor {
        ThrustMotor {
            max_speed: 0.0,
            acceleration: 0.0,
            drag: 0.0,
            grip: 0.0,
            ..self.motor()
        }
    }

    fn ni(&self) -> usize {
        match self.axes {
            Plane::Xz => 1,
            Plane::Xy => 2,
        }
    }

    /// A world vector from across, ahead and along the normal.
    fn vector(&self, u: f32, v: f32, n: f32) -> [f32; 3] {
        match self.axes {
            Plane::Xz => [u, n, -v],
            Plane::Xy => [u, v, n],
        }
    }

    /// The world point at across `u`, ahead `v` and `n` above `base`.
    fn point(&self, u: f32, v: f32, n: f32) -> [f32; 3] {
        let [x, y, z] = self.vector(u, v, 0.0);
        let mut at = [self.far + x, self.far + y, self.far + z];
        at[self.ni()] = self.base + n;
        at
    }

    fn pose(&self, u: f32, v: f32, n: f32) -> TestPose {
        let rotation = match self.axes {
            Plane::Xz => euler_xyz_degrees_to_quat([0.0, self.yaw, 0.0]),
            Plane::Xy => euler_xyz_degrees_to_quat([0.0, 0.0, self.yaw]),
        };
        TestPose {
            translation: self.point(u, v, n),
            rotation,
        }
    }

    /// Box half extents from across, ahead and normal.
    fn half(&self, u: f32, v: f32, n: f32) -> Shape {
        cuboid(self.vector(u, v, n).map(f32::abs))
    }

    /// One position step at the far end of the case.
    fn step(&self) -> f32 {
        let edge = self.far.abs() + 8.0;
        edge.next_up() - edge
    }

    fn tolerance(&self) -> f32 {
        1e-4 + self.step()
    }
}

fn sphere() -> Shape {
    Shape::Sphere { radius: RADIUS }
}

impl Rig {
    fn of(case: &Case, motor: ThrustMotor, height: f32) -> Rig {
        rig(sphere(), motor, case.pose(0.0, 0.0, height))
    }

    fn height(&self, case: &Case) -> f32 {
        self.pose().translation[case.ni()] - case.base
    }

    /// The height with the part the position is too coarse to hold.
    fn fine_height(&self, case: &Case) -> f32 {
        (self.pose().translation[case.ni()] - case.base) + self.remainder()[case.ni()]
    }

    fn normal_speed(&self, case: &Case) -> f32 {
        self.velocity().linear[case.ni()]
    }

    fn set_velocity(&mut self, linear: [f32; 3]) {
        let velocity = Velocity {
            linear,
            angular: [0.0; 3],
        };
        self.world.insert(self.body, velocity).unwrap();
    }

    fn set_at(&mut self, at: f32) {
        self.set_motor(|m| m.plane.as_mut().unwrap().at = at);
    }

    fn place(&mut self, entity: EntityId, translation: [f32; 3]) {
        self.world
            .insert(entity, TestPose::at(translation))
            .unwrap();
    }

    fn bits(&self) -> [u32; 7] {
        let pose = self.pose();
        let [x, y, z] = pose.translation;
        let [a, b, c, d] = pose.rotation;
        [x, y, z, a, b, c, d].map(f32::to_bits)
    }

    fn scaled(&mut self, scale: f32) -> f32 {
        let clock = self.world.resource_mut::<GameClock>().unwrap();
        clock.scale(scale);
        dt() * scale
    }

    /// The speed the next tick begins with, from the documented formula and the body as it is:
    /// for a motor with no drag or thrust in the plane.
    fn incoming(&self, at: f32, spring: ThrustSpring, ni: usize, g: f32) -> f32 {
        let linear = self.velocity().linear;
        let v = linear[ni];
        let x = ((self.pose().translation[ni] - at) + self.remainder()[ni])
            .clamp(-spring.max_offset, spring.max_offset);
        let h = spring.response * g;
        let next = (v / (1.0 + h) - spring.response * h * x / (1.0 + h)) / (1.0 + h);
        let in_plane: f32 = (0..3)
            .filter(|&i| i != ni)
            .map(|i| linear[i] * linear[i])
            .sum();
        (in_plane + next * next).sqrt()
    }

    fn settled(&self, case: &Case) -> bool {
        self.height(case) == 0.0 && self.normal_speed(case) == 0.0
    }
}

fn coast() -> ThrustIntent {
    ThrustIntent::default()
}

fn climb(up: f32) -> ThrustIntent {
    ThrustIntent {
        linear: ThrustLinear::Axes {
            forward: 0.0,
            right: 0.0,
            up,
        },
        ..ThrustIntent::default()
    }
}

fn desired(velocity: [f32; 3]) -> ThrustIntent {
    ThrustIntent {
        linear: ThrustLinear::Velocity(velocity),
        ..ThrustIntent::default()
    }
}

/// Drives a body released at rest off `at` until it is at rest on it, without ever passing it.
fn released(case: &Case, height: f32, scale: f32) {
    let mut rig = Rig::of(case, case.motor(), height);
    let (tol, sign) = (case.tolerance(), rig.height(case).signum());
    let mut previous = rig.height(case).abs();
    // The offset shrinks as `(1 + wt) * exp(-wt)`: gone by `wt = 18`.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let ticks = (18.0 / (case.response.min(30.0) * dt() * scale)) as usize + 60;
    for tick in 0..ticks {
        if scale < 1.0 {
            rig.scaled(scale);
        }
        rig.drive(coast());
        let x = rig.height(case);
        assert!(
            x * sign >= -tol && x.abs() <= previous + tol,
            "seed {} tick {tick}: from {previous} to {x}",
            case.seed
        );
        previous = x.abs();
        if rig.settled(case) {
            let rest = rig.bits();
            for _ in 0..5 {
                rig.drive(coast());
                assert_eq!(
                    rig.bits(),
                    rest,
                    "seed {} tick {tick}: moves again",
                    case.seed
                );
            }
            return;
        }
    }
    panic!(
        "seed {}: still {previous} off `at` after {ticks} ticks, {case:?}",
        case.seed
    );
}

#[test]
fn thrust_a_released_body_returns_to_at_without_overshoot_and_then_holds_still() {
    for seed in 1..=SEEDS {
        let (mut case, mut rng) = Case::new(seed);
        case.response = case.response.max(2.0);
        let height = rng.range(-1.0, 1.0) * case.max_offset;
        released(&case, height, 1.0);
        if seed <= 6 {
            for (response, scale) in [(1000.0, 1.0), (1e25, 1.0), (20.0, 0.1), (20.0, 0.01)] {
                released(&Case { response, ..case }, height, scale);
            }
        }
    }
}

#[test]
fn thrust_lift_settles_at_its_height_and_a_written_speed_stays_within_the_limit() {
    for seed in 1..=SEEDS {
        let (mut case, mut rng) = Case::new(seed);
        case.response = case.response.max(2.0);
        let lift = rng.range(1.0, 60.0);
        let up = rng.sign();
        let motor = ThrustMotor {
            lift_acceleration: lift,
            ..case.motor()
        };
        let mut rig = Rig::of(&case, motor, 0.0);
        let tol = case.tolerance();
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let ticks = (16.0 / (case.response * dt())) as usize + 30;
        for tick in 0..ticks {
            rig.drive(climb(up));
            let x = rig.height(&case);
            assert!(
                x.abs() <= case.max_offset + tol,
                "seed {seed} tick {tick}: {x} past {case:?}"
            );
        }
        let wanted = up * (lift / (case.response * case.response)).min(case.max_offset);
        let x = rig.height(&case);
        assert!(
            (x - wanted).abs() <= tol + 2e-3 && rig.normal_speed(&case).abs() <= 1e-2,
            "seed {seed}: at {x} moving {}, wanted {wanted}, {case:?}",
            rig.normal_speed(&case)
        );

        rig.set_velocity(case.vector(0.0, 0.0, rng.sign() * rng.range(5.0, 50.0)));
        for tick in 0..ticks * 2 {
            rig.drive(coast());
            let x = rig.height(&case);
            assert!(
                x.abs() <= case.max_offset + tol,
                "seed {seed} tick {tick}: {x} past {case:?}"
            );
        }
        assert!(rig.settled(&case), "seed {seed}: {}", rig.height(&case));
    }
}

#[test]
fn thrust_a_moving_at_is_trailed_and_never_left_behind_the_limit() {
    for seed in 1..=SEEDS {
        let (mut case, mut rng) = Case::new(seed);
        case.response = case.response.max(2.0);
        let tol = case.tolerance();

        // Rising at 2 m/s: the lag is `4 / response`.
        let rising = Case {
            max_offset: 4.0,
            ..case
        };
        let mut rig = Rig::of(&rising, rising.motor(), 0.0);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let ticks = (14.0 / (case.response * dt())) as u16 + 30;
        let mut at = case.base;
        for tick in 1..=ticks {
            at = case.base + 2.0 * dt() * f32::from(tick);
            rig.set_at(at);
            rig.drive(coast());
        }
        let lag = at - case.base - rig.fine_height(&rising);
        assert!(
            (lag - 4.0 / case.response).abs() <= 0.02 + 3.0 * case.step(),
            "seed {seed}: lag {lag}, wanted {}",
            4.0 / case.response
        );

        // A sine `at` against a still one.
        let (mut moving, mut still) = (
            Rig::of(&case, case.motor(), 0.0),
            Rig::of(&case, case.motor(), 0.0),
        );
        let (amplitude, frequency) = (rng.range(0.2, 3.0), rng.range(0.5, 9.0));
        let mut thrust = climb(0.0);
        thrust.linear = ThrustLinear::Axes {
            forward: 1.0,
            right: 0.0,
            up: 0.0,
        };
        for tick in 0..60_u16 {
            let at = case.base + amplitude * sin(frequency * f32::from(tick) * dt());
            moving.set_at(at);
            moving.drive(thrust);
            still.drive(thrust);
            let x = moving.pose().translation[case.ni()] - at;
            assert!(
                x.abs() <= case.max_offset + tol,
                "seed {seed} tick {tick}: {x} past {case:?}"
            );
            let (a, b) = (moving.velocity().linear, still.velocity().linear);
            for i in (0..3).filter(|&i| i != case.ni()) {
                assert!(
                    (a[i] - b[i]).abs() <= 1e-3,
                    "seed {seed} tick {tick}: in-plane {a:?} against {b:?}"
                );
            }
        }

        // A 20 m jump, free and with a wall in the way.
        for walled in [false, true] {
            let sign = if seed.is_multiple_of(2) { 1.0 } else { -1.0 };
            let mut rig = Rig::of(&case, case.motor(), 0.0);
            if walled {
                rig.collider(
                    TestPose::at(case.point(0.0, 0.0, sign * 5.0)),
                    case.half(10.0, 10.0, 0.5),
                    Body::new_static(),
                );
            }
            let at = case.base + sign * 20.0;
            rig.set_at(at);
            rig.drive(coast());
            if walled {
                for tick in 0..10 {
                    let n = sign * rig.height(&case);
                    assert!(
                        (3.0..=4.0 + tol).contains(&n),
                        "seed {seed} tick {tick}: at {n}, {case:?}"
                    );
                    rig.drive(coast());
                }
            } else {
                let x = rig.pose().translation[case.ni()] - at;
                let v = rig.normal_speed(&case).abs();
                assert!(
                    x.abs() <= case.max_offset + tol && v <= case.response * case.max_offset + 1e-3,
                    "seed {seed}: {x} off moving {v}, {case:?}"
                );
            }
        }
    }
}

/// A wedge across the way: its slope starts just under the body 3 m ahead and rises `degrees` to
/// `top` above where the body's underside rides, stays there a metre and drops.
fn ramp(rig: &mut Rig, case: &Case, degrees: f32, top: f32) -> (Vec<(f32, f32)>, f32, f32) {
    let slope = sin(degrees.to_radians()) / cos(degrees.to_radians());
    let low = -RADIUS - 0.05;
    let high = -RADIUS + top;
    let crest = 3.0 + (high - low) / slope;
    let end = crest + 1.0;
    let outline = vec![
        (3.0, low),
        (crest, high),
        (end, high),
        (end, -3.0),
        (3.0, -3.0),
    ];
    let points = outline
        .iter()
        .flat_map(|&(v, n)| [case.vector(-60.0, v, n), case.vector(60.0, v, n)])
        .collect();
    rig.collider(
        TestPose::at(case.point(0.0, 0.0, 0.0)),
        Shape::Convex { points },
        Body::new_static(),
    );
    (outline, crest, end)
}

/// The clearance between the body at `(v, n)` and the wedge's side view, from outside it.
fn clearance(outline: &[(f32, f32)], v: f32, n: f32) -> f32 {
    let nearest = (0..outline.len())
        .map(|i| {
            let (a, b) = (outline[i], outline[(i + 1) % outline.len()]);
            let (x, y) = (b.0 - a.0, b.1 - a.1);
            let t = (((v - a.0) * x + (n - a.1) * y) / (x * x + y * y)).clamp(0.0, 1.0);
            let (dv, dn) = (v - a.0 - t * x, n - a.1 - t * y);
            dv * dv + dn * dn
        })
        .fold(f32::MAX, f32::min);
    nearest.sqrt() - RADIUS
}

fn ahead(rig: &Rig, case: &Case) -> f32 {
    match case.axes {
        Plane::Xz => case.far - rig.pose().translation[2],
        Plane::Xy => rig.pose().translation[1] - case.far,
    }
}

#[test]
fn thrust_a_ramp_lower_than_the_limit_is_climbed_and_a_higher_one_blocks() {
    for seed in 1..=SEEDS * 2 {
        let (case, mut rng) = Case::new(seed);
        let degrees = rng.range(5.0, 60.0);
        let higher = seed.is_multiple_of(2);
        let top = if higher {
            case.max_offset + 0.6
        } else {
            0.6 * case.max_offset
        };
        // Fast enough that the spring's pull down the slope cannot stall the climb.
        let slope = sin(degrees.to_radians()) / cos(degrees.to_radians());
        let pace = 5.0 + 1.5 * case.response * top * slope;
        let motor = ThrustMotor {
            max_speed: 500.0,
            acceleration: 1e4,
            strafe_acceleration: 1e4,
            ..case.motor()
        };
        let mut rig = Rig::of(&case, motor, 0.0);
        let (outline, crest, end) = ramp(&mut rig, &case, degrees, top);
        let tol = case.tolerance();
        let slides = case.collision == ThrustCollision::Slide;
        let forward = desired(case.vector(0.0, pace, 0.0));
        let (mut highest, mut met) = (0.0_f32, false);
        for tick in 0..240 {
            // Only a body that begins a tick within half a skin is depenetrated, by a skin at most;
            // the ramp may then hold it there.
            let gap = clearance(&outline, ahead(&rig, &case), rig.height(&case));
            let beyond = rig.height(&case) > case.max_offset + tol;
            let pushed = if beyond || gap < SKIN / 2.0 + tol {
                SKIN
            } else {
                0.0
            };
            let report = rig.drive(forward);
            met |= !report.contacts.is_empty();
            let x = rig.height(&case);
            highest = highest.max(x);
            assert!(
                x >= -case.max_offset - tol && x <= case.max_offset + tol + pushed,
                "seed {seed} tick {tick}: {x} past {degrees}° {case:?}"
            );
            if higher {
                assert!(
                    ahead(&rig, &case) < crest,
                    "seed {seed} tick {tick}: over a ramp taller than the limit, {case:?}"
                );
            } else if ahead(&rig, &case) > end + 1.0 {
                break;
            }
        }
        assert!(met || higher, "seed {seed}: the ramp is not met");
        if !higher && slides {
            assert!(
                ahead(&rig, &case) > end + 1.0 && highest >= 0.9 * top - tol,
                "seed {seed}: at {} of {end}, highest {highest} of {top}, {degrees}° {case:?}",
                ahead(&rig, &case)
            );
            for _ in 0..1500 {
                rig.drive(desired([0.0; 3]));
                if rig.settled(&case) {
                    break;
                }
            }
            assert!(rig.settled(&case), "seed {seed}: {}", rig.height(&case));
        }
    }
}

#[test]
fn thrust_a_settled_body_climbs_a_ramp_on_its_first_contact() {
    for seed in 1..=SEEDS {
        let (mut case, mut rng) = Case::new(seed);
        case.collision = ThrustCollision::Slide;
        let degrees = rng.range(10.0, 45.0);
        let motor = ThrustMotor {
            acceleration: 1e4,
            strafe_acceleration: 1e4,
            ..case.motor()
        };
        let mut rig = Rig::of(&case, motor, 0.0);
        ramp(&mut rig, &case, degrees, 0.6 * case.max_offset);
        let forward = desired(case.vector(0.0, rng.range(6.0, 15.0), 0.0));
        let mut ticks = 0;
        while rig.drive(forward).contacts.is_empty() {
            assert!(rig.settled(&case), "seed {seed}: left `at` with no contact");
            ticks += 1;
            assert!(ticks < 120, "seed {seed}: the ramp is not met");
        }
        assert!(
            rig.fine_height(&case) > 0.0,
            "seed {seed} tick {ticks}: {} after meeting the ramp, {case:?}",
            rig.fine_height(&case)
        );
    }
}

#[test]
fn thrust_a_sprung_return_runs_the_same_far_from_the_origin() {
    // Where a position step is 3.9 mm, the spring reads the offset with the owed move.
    for seed in 1..=12 {
        let (mut case, mut rng) = Case::new(seed);
        case.response = rng.range(5.0, 20.0);
        case.max_offset = 2.0;
        let run = |far: f32| {
            let case = Case {
                far,
                base: far,
                ..case
            };
            let mut rig = Rig::of(&case, case.motor(), 1.0);
            (0..60)
                .map(|_| {
                    rig.drive(coast());
                    (rig.normal_speed(&case), rig.fine_height(&case))
                })
                .collect::<Vec<_>>()
        };
        for (tick, (near, far)) in run(0.0).into_iter().zip(run(50_000.0)).enumerate() {
            assert!(
                (near.0 - far.0).abs() <= 1e-3 && (near.1 - far.1).abs() <= 1e-3,
                "seed {seed} tick {tick}: {near:?} near, {far:?} far, {case:?}"
            );
        }
    }
}

#[test]
fn thrust_a_body_slides_along_the_crease_between_a_ramp_and_the_limit() {
    for seed in 1..=SEEDS {
        let (mut case, mut rng) = Case::new(seed);
        let bounce = ThrustCollision::Bounce {
            restitution: rng.range(0.3, 1.0),
        };
        case.response = case.response.min(8.0);
        let degrees = rng.range(20.0, 60.0);
        let top = case.max_offset + 0.6;
        for collision in [ThrustCollision::Slide, bounce] {
            case.collision = collision;
            let motor = ThrustMotor {
                max_speed: 500.0,
                acceleration: 1e4,
                strafe_acceleration: 1e4,
                ..case.motor()
            };
            let mut rig = Rig::of(&case, motor, 0.0);
            ramp(&mut rig, &case, degrees, top);
            let slope = sin(degrees.to_radians()) / cos(degrees.to_radians());
            let pace = 5.0 + 1.5 * case.response * top * slope;
            let across = rng.sign() * rng.range(2.0, 4.0);
            let intent = desired(case.vector(across, pace, 0.0));
            let axis = case.vector(1.0, 0.0, 0.0);
            let side = |rig: &Rig| {
                let p = rig.pose().translation;
                (0..3).map(|i| (p[i] - case.far) * axis[i]).sum::<f32>()
            };
            for _ in 0..90 {
                rig.drive(intent);
            }
            let before = side(&rig);
            for _ in 0..30 {
                rig.drive(intent);
            }
            let went = side(&rig) - before;
            assert!(
                went / across >= 0.95 * 30.0 * dt(),
                "seed {seed}: {went} m across at {across} m/s, {degrees}° {case:?}"
            );
        }
    }
}

/// A body over a kinematic floor, the floor's top and `at` both scripted in gameplay time.
struct Over {
    rig: Rig,
    case: Case,
    floor: EntityId,
    time: f32,
    top: f32,
    /// The floor's speed at the last physics step, which is what a move reads.
    speed: f32,
}

impl Over {
    fn new(case: Case, motor: ThrustMotor, top: f32) -> Over {
        let mut rig = Rig::of(&case, motor, 0.0_f32.max(top + RADIUS + 0.1));
        let floor = rig.collider(
            TestPose::at(case.point(0.0, 0.0, top - 0.5)),
            case.half(30.0, 30.0, 0.5),
            Body::new_kinematic(),
        );
        Over {
            rig,
            case,
            floor,
            time: 0.0,
            top,
            speed: 0.0,
        }
    }

    /// One tick of `g` gameplay seconds with the floor's top at `top` and `at` at `at`, both
    /// above `base`; checks the limit and the speed rule. `drive` false skips the move.
    fn tick(&mut self, what: &str, g: f32, top: f32, at: f32, drive: bool) {
        let case = self.case;
        let spring = case.motor().plane.unwrap().spring.unwrap();
        // The move reads the last step; this tick's step takes the floor to `top`.
        let (seen, floor_speed) = (self.top, self.speed);
        let travel = floor_speed * g;
        self.speed = (top - self.top).abs() / g;
        self.top = top;
        self.rig.place(self.floor, case.point(0.0, 0.0, top - 0.5));
        self.rig.set_at(case.base + at);
        if drive {
            let incoming = self.rig.incoming(case.base + at, spring, case.ni(), g);
            let report = self.rig.drive(coast());
            let slack = 1e-2 + 3.0 * case.step() / g + 1e-5 * incoming;
            let bound = incoming.max(floor_speed) + slack;
            assert!(
                report.speed <= bound && report.speed.is_finite(),
                "seed {} {what}: speed {} over {bound}, {case:?}",
                case.seed,
                report.speed
            );
            let x = self.rig.height(&case) - at;
            let pushed = seen + RADIUS + SKIN - at;
            let tol = case.tolerance() + travel;
            assert!(
                x <= case.max_offset.max(pushed) + tol && x >= -case.max_offset - tol,
                "seed {} {what}: {x} off `at`, floor {seen}, at {at}, {case:?}",
                case.seed
            );
        } else {
            self.rig.tick();
        }
    }
}

#[test]
fn thrust_a_moving_floor_under_the_spring_never_adds_speed_or_passes_the_limit() {
    for seed in 1..=SEEDS {
        let (case, mut rng) = Case::new(seed);
        let pace = rng.range(0.3, 3.0);
        let kind = (seed / 2) % 3;
        let follows = [0.0, 1.0, -1.0][(seed % 3) as usize];
        let start = [-2.0, 0.2, -0.5][kind as usize];
        let mut over = Over::new(case, case.passive(), start);
        over.rig
            .set_velocity(case.vector(rng.range(-2.0, 2.0), rng.range(-2.0, 2.0), 0.0));
        for tick in 0..150_u16 {
            over.time += dt();
            let top = match kind {
                // Rising past the upper limit, then holding there.
                0 => (start + pace * over.time).min(case.max_offset),
                1 => start - pace * over.time,
                _ => start + 0.7 * sin(pace * 2.0 * over.time),
            };
            let at = follows * (top - start);
            over.tick(&format!("tick {tick}"), dt(), top, at, true);
        }
    }
}

#[test]
fn thrust_skipped_calls_a_scaled_clock_and_a_freeze_keep_the_limit_and_the_speed_rule() {
    for seed in 1..=SEEDS {
        let (case, mut rng) = Case::new(seed);
        let mut over = Over::new(case, case.passive(), -1.0);
        over.rig
            .set_velocity(case.vector(rng.range(-2.0, 2.0), rng.range(-2.0, 2.0), 0.0));
        let (swing, pace) = (rng.range(0.2, 1.0), rng.range(1.0, 5.0));
        let gap = 11 + seed % 4;
        for tick in 0..90_u64 {
            if (60..65).contains(&tick) {
                over.rig.world.resource_mut::<GameClock>().unwrap().hold();
                let held = (over.rig.bits(), over.rig.velocity().linear);
                over.rig.drive(coast());
                assert_eq!(
                    (over.rig.bits(), over.rig.velocity().linear),
                    held,
                    "seed {seed} tick {tick}: a held clock moved it"
                );
                continue;
            }
            let scale = match seed % 4 {
                0 => 1.0,
                1 => 0.1,
                2 => 0.5,
                _ if (tick / 5).is_multiple_of(2) => 1.0,
                _ => 0.5,
            };
            let g = if scale < 1.0 {
                over.rig.scaled(scale)
            } else {
                dt()
            };
            over.time += g;
            let top = -1.0 + swing * sin(pace * over.time);
            let at = swing * sin(1.7 * pace * over.time);
            let skipped = tick % 17 == 3 || (20..20 + gap).contains(&tick);
            over.tick(&format!("tick {tick}"), g, top, at, !skipped);
        }
    }
}

/// Coasts a sprung body down a duct of four kinematic walls turned `turn` degrees about the
/// plane's normal, drifting across it in the plane at `drift` m/s; returns the distance along it.
fn down_duct(case: &Case, turn: f32, clearance: f32, drift: f32) -> (f32, bool) {
    let (s, c) = (sin(turn.to_radians()), cos(turn.to_radians()));
    let turned = |u: f32, v: f32| (u * c - v * s, u * s + v * c);
    let axis = turned(0.0, 1.0);
    let yaw = |mut pose: TestPose| {
        pose.rotation = Case { yaw: turn, ..*case }.pose(0.0, 0.0, 0.0).rotation;
        pose
    };
    let motor = ThrustMotor {
        max_speed: 400.0,
        drag: 0.0,
        grip: 0.0,
        ..case.motor()
    };
    let mut rig = rig(sphere(), motor, case.pose(0.0, 0.0, 0.0));
    rig.set_velocity(case.vector(10.0 * axis.0, 10.0 * axis.1, 0.0));
    let reach = 1.0 + clearance;
    let walls: Vec<_> = [(-reach, 0.0), (reach, 0.0), (0.0, -reach), (0.0, reach)]
        .into_iter()
        .map(|(u, n)| {
            let shape = if n == 0.0 {
                case.half(0.5, 40.0, 3.0)
            } else {
                case.half(3.0, 40.0, 0.5)
            };
            let (x, v) = turned(u, 0.0);
            let pose = yaw(TestPose::at(case.point(x, v, n)));
            (rig.collider(pose, shape, Body::new_kinematic()), u, n)
        })
        .collect();
    let mut stuck = false;
    let mut shift = 0.0;
    for _ in 0..40 {
        shift += drift * dt();
        for &(wall, u, n) in &walls {
            let (x, v) = turned(u + shift, 0.0);
            let pose = yaw(TestPose::at(case.point(x, v, n)));
            rig.world.insert(wall, pose).unwrap();
        }
        stuck |= rig.drive(coast()).stuck;
    }
    let along = match case.axes {
        Plane::Xz => [
            rig.pose().translation[0] - case.far,
            case.far - rig.pose().translation[2],
        ],
        Plane::Xy => [
            rig.pose().translation[0] - case.far,
            rig.pose().translation[1] - case.far,
        ],
    };
    (along[0] * axis.0 + along[1] * axis.1, stuck)
}

#[test]
fn thrust_a_duct_moving_as_one_costs_a_sprung_body_no_distance() {
    for seed in 1..=SEEDS {
        let (mut case, mut rng) = Case::new(seed);
        if case.collision == ThrustCollision::Stop {
            case.collision = ThrustCollision::Slide;
        }
        let turn = rng.range(-180.0, 180.0);
        let clearance = rng.range(0.02, 0.04);
        let drift = rng.sign() * rng.range(1.0, 6.0);
        let (still, _) = down_duct(&case, turn, clearance, 0.0);
        let (moving, stuck) = down_duct(&case, turn, clearance, drift);
        assert!(
            moving >= 0.95 * still && !stuck,
            "seed {seed}: {moving} m against {still} m, stuck {stuck}, {case:?}"
        );
    }
}

#[test]
fn thrust_a_bounce_on_the_floor_the_spring_presses_on_settles() {
    for seed in 1..=SEEDS {
        let (mut case, mut rng) = Case::new(seed);
        case.response = case.response.max(3.0);
        case.collision = ThrustCollision::Bounce {
            restitution: rng.range(0.6, 1.0),
        };
        // The floor holds the body this far above `at`, and it starts at the limit.
        let held = rng.range(0.3, 0.8) * case.max_offset;
        // The default motor: with no thrust at all, rounding far out could bounce a soft spring's
        // body by a fraction of a position step.
        let mut rig = Rig::of(&case, case.motor(), case.max_offset);
        rig.collider(
            TestPose::at(case.point(0.0, 0.0, held - RADIUS - 0.5)),
            case.half(10.0, 10.0, 0.5),
            Body::new_static(),
        );
        for _ in 0..400 {
            rig.drive(coast());
        }
        let rest = rig.height(&case);
        let h = case.response * dt();
        for tick in 0..20 {
            rig.drive(coast());
            // At rest it never leaves the floor again. Far out a tick may fall short of it and
            // keep the spring's own speed until the next one meets it.
            let (v, x) = (rig.normal_speed(&case), rig.height(&case));
            let pull = case.response * h * x / ((1.0 + h) * (1.0 + h));
            assert!(
                v <= 1e-6
                    && v >= -(2.0 * pull).max(40.0 * dt())
                    && (x - rest).abs() <= case.tolerance(),
                "seed {seed} tick {tick}: chattering at {v} m/s, {case:?}"
            );
        }
    }
}

#[test]
fn thrust_a_stiff_spring_leaves_a_bounce_off_a_wall_its_restitution() {
    for seed in 1..=SEEDS {
        let (mut case, mut rng) = Case::new(seed);
        let restitution = rng.range(0.3, 1.0);
        case.collision = ThrustCollision::Bounce { restitution };
        case.response = 20.0;
        let pace = rng.range(5.0, 20.0);
        let motor = ThrustMotor {
            max_speed: 400.0,
            drag: 0.0,
            grip: 0.0,
            ..case.motor()
        };
        let mut rig = Rig::of(&case, motor, case.max_offset);
        rig.collider(
            TestPose::at(case.point(0.0, 4.0, 0.0)),
            case.half(10.0, 0.5, 10.0),
            Body::new_static(),
        );
        rig.set_velocity(case.vector(0.0, pace, 0.0));
        let mut ticks = 0;
        while rig.drive(coast()).contacts.is_empty() {
            ticks += 1;
            assert!(ticks < 60, "seed {seed}: no wall");
        }
        let back = rig.velocity().linear;
        let along = case.vector(0.0, 1.0, 0.0);
        let back = back[0] * along[0] + back[1] * along[1] + back[2] * along[2];
        assert!(
            (back + restitution * pace).abs() <= 1e-2,
            "seed {seed}: left at {back}, came at {pace} with {restitution}"
        );
    }
}

#[test]
fn thrust_two_sprung_runs_give_equal_bits_and_a_desired_normal_speed_changes_none() {
    for seed in 1..=12 {
        let (case, _) = Case::new(seed);
        let run = |normal: f32| {
            let motor = ThrustMotor {
                strafe_acceleration: 9.0,
                lift_acceleration: 9.0,
                ..case.motor()
            };
            let mut rig = Rig::of(&case, motor, 0.3 * case.max_offset);
            ramp(&mut rig, &case, 30.0, 0.5 * case.max_offset);
            (0..90)
                .map(|_| {
                    rig.drive(desired(case.vector(2.0, 7.0, normal)));
                    (rig.bits(), rig.velocity().linear.map(f32::to_bits))
                })
                .collect::<Vec<_>>()
        };
        let first = run(0.0);
        assert_eq!(first, run(0.0), "seed {seed}: two runs differ");
        assert_eq!(first, run(-5.0), "seed {seed}: the normal part is read");
    }
}

#[test]
fn thrust_a_sprung_body_turns_as_a_hard_locked_one() {
    for seed in 1..=12 {
        let (case, mut rng) = Case::new(seed);
        // Tilted off the plane to begin with.
        let start = TestPose {
            translation: case.point(0.0, 0.0, 0.0),
            rotation: euler_xyz_degrees_to_quat([
                rng.range(-80.0, 80.0),
                rng.range(-180.0, 180.0),
                rng.range(-80.0, 80.0),
            ]),
        };
        let motor = ThrustMotor {
            lift_acceleration: 20.0,
            ..case.motor()
        };
        let mut locked = motor.clone();
        locked.plane.as_mut().unwrap().spring = None;
        let mut sprung = rig(sphere(), motor, start);
        let mut hard = rig(sphere(), locked, start);
        for tick in 0..60 {
            let intent = ThrustIntent {
                turn: ThrustTurn::Rates {
                    pitch: rng.range(-1.0, 1.0),
                    yaw: rng.range(-1.0, 1.0),
                    roll: rng.range(-1.0, 1.0),
                },
                ..climb(1.0)
            };
            sprung.drive(intent);
            hard.drive(intent);
            assert_eq!(
                sprung.pose().rotation.map(f32::to_bits),
                hard.pose().rotation.map(f32::to_bits),
                "seed {seed} tick {tick}"
            );
        }
        assert!(sprung.height(&case) > 0.0, "seed {seed}: no lift");
    }
}

#[test]
fn thrust_a_bad_spring_field_is_refused_at_its_pointer() {
    for (field, pointer) in [
        ("response", "/plane/spring/response"),
        ("max_offset", "/plane/spring/max_offset"),
    ] {
        for value in [0.0, -1.0] {
            let motor = json!({ "plane": { "axes": "xz", "spring": { field: value } } });
            let found: Vec<_> = ThrustMotor::validate_semantics(&motor)
                .into_iter()
                .map(|d| (d.code.as_str().to_string(), d.path))
                .collect();
            assert_eq!(
                found,
                vec![("L1790".to_string(), Some(pointer.to_string()))],
                "{field} {value}"
            );
        }
        for value in [f32::NAN, f32::INFINITY] {
            let mut spring = ThrustSpring::default();
            match field {
                "response" => spring.response = value,
                _ => spring.max_offset = value,
            }
            let motor = ThrustMotor {
                plane: Some(ThrustPlane {
                    axes: Plane::Xz,
                    at: 0.0,
                    spring: Some(spring),
                }),
                ..ThrustMotor::default()
            };
            assert_eq!(thrust_motor_fault(&motor).map(|f| f.0), Some(pointer));
        }
    }
}
