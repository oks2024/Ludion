//! A rigid body tied to a `ThrustMotor` body by a ball `Joint`, the motor as `a`: what the load
//! does behind it, and what the motor feels of it. The motor is kinematic, so the solver cannot
//! slow it; to the motor's own queries the load is an ordinary rigid prop. The routes are drawn
//! from fixed seeds, named in every message.
//!
//! A joint to a kinematic body can drag a load through static geometry: the solver moves the body
//! whatever the load meets. Give such a joint a `break_impulse`.

#[allow(dead_code)]
mod common;

use common::TestPose;
use ludion_core::ids::EntityId;
use ludion_core::math::sqrt;
use ludion_core::rng::DeterministicRng;
use ludion_core::time::{FrameIndex, GameClock, TickRate};
use ludion_ecs::{Schedule, SystemCtx, SystemPanic, World};
use ludion_physics::{
    IgnoreCollisions, JointBroken, NoParent, PhysicsSettings, PhysicsSpace, PhysicsWorld,
    ThrustIntent, ThrustLinear, ThrustMotor, ThrustReport, ThrustTurn, install, move_thrust,
};
use ludion_spatial::{Body, Collider, Joint, JointKind, RigidBody, Shape, Velocity};

const SEEDS: [u64; 6] = [11, 12, 13, 14, 15, 16];
const TICKS: usize = 600;
/// The last ticks of a route go straight at full thrust.
const CRUISE: usize = 180;
/// The motor box, and the point of its tail the joint holds.
const HALF: [f32; 3] = [0.5, 0.3, 0.6];
const HITCH: [f32; 3] = [0.0, 0.0, HALF[2]];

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

    fn solid(&mut self, at: [f32; 3], shape: Shape, body: Body) -> EntityId {
        let entity = self.world.spawn();
        self.world.insert(entity, TestPose::at(at)).unwrap();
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
        entity
    }

    fn motor(&mut self, at: [f32; 3], motor: ThrustMotor) -> EntityId {
        let body = self.solid(at, Shape::Box { half_extents: HALF }, Body::new_kinematic());
        self.world.insert(body, motor).unwrap();
        self.world.insert(body, Velocity::default()).unwrap();
        body
    }

    fn drive(&mut self, body: EntityId, intent: ThrustIntent) -> ThrustReport {
        self.world.resource_mut::<GameClock>().unwrap().advance();
        let report = move_thrust::<TestPose>(&mut self.world, body, intent).expect("moves");
        self.step();
        report
    }

    fn pose(&self, entity: EntityId) -> TestPose {
        common::pose_of(&self.world, entity)
    }

    fn velocity(&self, entity: EntityId) -> Velocity {
        *self.world.get::<Velocity>(entity).unwrap().unwrap()
    }
}

#[derive(Clone, Copy)]
struct Load {
    cube: bool,
    mass: f32,
    /// The sphere's radius, or the cube's half edge.
    radius: f32,
    break_impulse: Option<f32>,
    /// The motor's `IgnoreCollisions` names the load.
    ignored: bool,
}

impl Load {
    fn shape(self) -> Shape {
        if self.cube {
            Shape::Box {
                half_extents: [self.radius; 3],
            }
        } else {
            Shape::Sphere {
                radius: self.radius,
            }
        }
    }
}

/// The load tied to a motor, with the joint's point on the load as it stood when built.
#[derive(Clone, Copy)]
struct Towed {
    load: EntityId,
    motor: EntityId,
    on_load: [f32; 3],
}

impl Towed {
    /// Ties a load `tow` metres behind the motor's centre and steps once, which builds the joint.
    fn new(scene: &mut Scene, motor: EntityId, tow: f32, load: Load) -> Towed {
        let origin = scene.pose(motor).translation;
        let entity = scene.solid(
            add(origin, [0.0, 0.0, tow]),
            load.shape(),
            Body::Rigid(RigidBody {
                mass: load.mass,
                ..RigidBody::default()
            }),
        );
        scene.world.insert(entity, Velocity::default()).unwrap();
        scene
            .world
            .insert(
                entity,
                Joint {
                    a: motor,
                    b: entity,
                    kind: JointKind::Ball { limits: None },
                    anchor: HITCH,
                    break_impulse: load.break_impulse,
                    collide: false,
                    zero: None,
                },
            )
            .unwrap();
        if load.ignored {
            let ignore = IgnoreCollisions { with: vec![entity] };
            scene.world.insert(motor, ignore).unwrap();
        }
        scene.step();
        Towed {
            load: entity,
            motor,
            on_load: [0.0, 0.0, HITCH[2] - tow],
        }
    }

    /// The distance between the joint's two points.
    fn error(&self, scene: &Scene) -> f32 {
        let (a, b) = (scene.pose(self.motor), scene.pose(self.load));
        length(sub(point(&a, HITCH), point(&b, self.on_load)))
    }
}

fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn length(v: [f32; 3]) -> f32 {
    sqrt(v[0] * v[0] + v[1] * v[1] + v[2] * v[2])
}

/// The world point of `local` on a body posed at `pose`.
fn point(pose: &TestPose, local: [f32; 3]) -> [f32; 3] {
    let [x, y, z, w] = pose.rotation;
    let q = [x, y, z];
    let t = cross(q, local).map(|c| 2.0 * c);
    let turned = add(add(local, t.map(|c| c * w)), cross(q, t));
    add(pose.translation, turned)
}

fn finite(pose: &TestPose) -> bool {
    pose.translation
        .iter()
        .chain(&pose.rotation)
        .all(|c| c.is_finite())
}

fn bits(scene: &Scene, entity: EntityId) -> Vec<u32> {
    let pose = scene.pose(entity);
    let velocity = scene.velocity(entity);
    pose.translation
        .iter()
        .chain(&pose.rotation)
        .chain(&velocity.linear)
        .chain(&velocity.angular)
        .map(|c| c.to_bits())
        .collect()
}

fn between(rng: &mut DeterministicRng, low: f32, high: f32) -> f32 {
    low + (high - low) * rng.next_f32()
}

/// A seed's case: the tow distance, the motor's speed and thrust, the load and the route.
struct Case {
    tow: f32,
    motor: ThrustMotor,
    load: Load,
    route: Vec<ThrustIntent>,
}

/// Turn rates and thrust drawn anew every 30 to 90 ticks, then a straight cruise. `direction`
/// is the sign of the thrust: `1` ahead, `-1` astern.
fn case(seed: u64, direction: f32) -> Case {
    let mut rng = DeterministicRng::new(seed);
    let tow = between(&mut rng, 1.5, 6.0);
    let motor = ThrustMotor {
        max_speed: between(&mut rng, 8.0, 30.0),
        acceleration: between(&mut rng, 10.0, 30.0),
        ..ThrustMotor::default()
    };
    let load = Load {
        cube: rng.next_u32().is_multiple_of(2),
        mass: 1.0,
        radius: 0.4,
        break_impulse: None,
        ignored: false,
    };
    let mut route = Vec::with_capacity(TICKS);
    while route.len() < TICKS - CRUISE {
        let held = rng
            .gen_range_usize(30..91)
            .min(TICKS - CRUISE - route.len());
        let intent = ThrustIntent {
            linear: ThrustLinear::Axes {
                forward: direction * between(&mut rng, 0.2, 1.0),
                right: 0.0,
                up: 0.0,
            },
            turn: ThrustTurn::Rates {
                pitch: between(&mut rng, -1.0, 1.0),
                yaw: between(&mut rng, -1.0, 1.0),
                roll: 0.0,
            },
        };
        route.extend(std::iter::repeat_n(intent, held));
    }
    route.resize(TICKS, thrust(direction));
    Case {
        tow,
        motor,
        load,
        route,
    }
}

fn thrust(forward: f32) -> ThrustIntent {
    ThrustIntent {
        linear: ThrustLinear::Axes {
            forward,
            right: 0.0,
            up: 0.0,
        },
        ..ThrustIntent::default()
    }
}

#[derive(Default)]
struct Run {
    motor: Vec<Vec<u32>>,
    /// The motor's pose after every tick.
    poses: Vec<TestPose>,
    /// The load's pose and velocity after every tick.
    load_bits: Vec<Vec<u32>>,
    error: Vec<f32>,
    load: Vec<[f32; 3]>,
    /// Ticks on which the motor's report named the load.
    met_load: usize,
    breaks: Vec<(usize, JointBroken)>,
    trace: String,
}

/// Runs `case` with its load, or with none, among whatever `scenery` adds.
fn run_case(case: &Case, load: Option<Load>, scenery: &dyn Fn(&mut Scene), seed: u64) -> Run {
    let mut scene = Scene::new();
    let motor = scene.motor([0.0; 3], case.motor.clone());
    scenery(&mut scene);
    let towed = load.map(|load| Towed::new(&mut scene, motor, case.tow, load));
    if towed.is_none() {
        scene.step();
    }
    let mut out = Run::default();
    for (tick, intent) in case.route.iter().enumerate() {
        let report = scene.drive(motor, *intent);
        out.motor.push(bits(&scene, motor));
        out.poses.push(scene.pose(motor));
        let Some(towed) = towed else {
            continue;
        };
        let pose = scene.pose(towed.load);
        assert!(
            finite(&pose) && finite(&scene.pose(motor)),
            "seed {seed}, tick {tick}: a pose is not finite"
        );
        out.error.push(towed.error(&scene));
        out.load.push(pose.translation);
        out.load_bits.push(bits(&scene, towed.load));
        out.met_load += usize::from(report.contacts.iter().any(|c| c.entity == towed.load));
        let physics = scene.world.resource::<PhysicsWorld>().unwrap();
        out.breaks
            .extend(physics.joint_events().iter().map(|event| (tick, *event)));
        out.trace.push_str(&format!(
            "{:?} {:?} {pose:?} {report:?}\n",
            scene.pose(motor),
            scene.velocity(motor)
        ));
    }
    out
}

fn open_space(_: &mut Scene) {}

/// Two walls across the route with a gap the motor passes and a load of radius `0.8` does not.
fn gate(scene: &mut Scene) {
    for side in [-1.0, 1.0] {
        scene.solid(
            [side * (GAP / 2.0 + 5.0), 0.0, GATE - 0.5],
            Shape::Box {
                half_extents: [5.0, 10.0, 0.5],
            },
            Body::new_static(),
        );
    }
}

/// The gate's near face and the width of its gap, in metres.
const GATE: f32 = -19.5;
const GAP: f32 = 1.3;

/// The largest anchor error seen over hundreds of seeds, about doubled.
const ANCHOR: f32 = 0.004;
/// An anchor error no unobstructed load shows, so the load met something.
const CAUGHT: f32 = 4.0 * ANCHOR;

fn worst(values: &[f32]) -> f32 {
    values.iter().copied().fold(0.0, f32::max)
}

#[test]
fn a_towed_load_follows_and_never_slows_the_motor() {
    for seed in SEEDS {
        let case = case(seed, 1.0);
        let alone = run_case(&case, None, &open_space, seed);
        for mass in [1.0, 1000.0] {
            let load = Load { mass, ..case.load };
            let towing = run_case(&case, Some(load), &open_space, seed);
            assert!(
                towing.motor == alone.motor,
                "seed {seed}, {mass} kg: the motor's pose or velocity differs"
            );
            let error = worst(&towing.error);
            assert!(
                error < ANCHOR,
                "seed {seed}, {mass} kg: anchor error {error}"
            );
            let end = length(towing.load[TICKS - 1]);
            assert!(
                end > 10.0,
                "seed {seed}, {mass} kg: the load ends {end} m away"
            );
        }
    }
}

#[test]
fn backing_into_a_free_load_pushes_it() {
    for seed in SEEDS {
        let case = case(seed, -1.0);
        let alone = run_case(&case, None, &open_space, seed);
        let towing = run_case(&case, Some(case.load), &open_space, seed);
        assert!(
            towing.motor == alone.motor,
            "seed {seed}: the motor differs"
        );
        let end = length(towing.load[TICKS - 1]);
        assert!(end > 10.0, "seed {seed}: the load ends {end} m away");
        assert!(worst(&towing.error) < ANCHOR, "seed {seed}");

        // Close enough behind the hull for the motor's casts to meet it.
        let near = Case {
            tow: HITCH[2] + case.load.radius + 0.02,
            route: vec![thrust(-1.0); TICKS],
            ..case
        };
        let alone = run_case(&near, None, &open_space, seed);
        let towing = run_case(&near, Some(near.load), &open_space, seed);
        assert!(towing.met_load > 0, "seed {seed}: the load was never met");
        assert!(
            towing.motor == alone.motor,
            "seed {seed}: a free load changed the motor"
        );
    }
}

/// The motor's poses written to a kinematic body with no motor drag the load the same way, so
/// what a load does at a wall is the solver's doing with any kinematic anchor.
#[test]
fn a_plain_kinematic_body_tows_the_same() {
    for seed in SEEDS {
        let case = Case {
            route: vec![thrust(1.0); TICKS],
            ..case(seed, 1.0)
        };
        let load = Load {
            radius: 0.8,
            ..case.load
        };
        let driven = run_case(&case, Some(load), &gate, seed);
        let error = worst(&driven.error);
        assert!(
            error > CAUGHT,
            "seed {seed}: the load missed the gate, {error}"
        );

        let mut scene = Scene::new();
        let plain = scene.solid(
            [0.0; 3],
            Shape::Box { half_extents: HALF },
            Body::new_kinematic(),
        );
        scene.world.insert(plain, Velocity::default()).unwrap();
        gate(&mut scene);
        let towed = Towed::new(&mut scene, plain, case.tow, load);
        for (tick, pose) in driven.poses.iter().enumerate() {
            scene.world.resource_mut::<GameClock>().unwrap().advance();
            scene.world.insert(plain, *pose).unwrap();
            scene.step();
            assert!(
                bits(&scene, towed.load) == driven.load_bits[tick],
                "seed {seed}, tick {tick}: the load differs"
            );
        }
    }
}

/// Nothing is asserted about where the load ends: the joint carries it into the wall.
#[test]
fn a_load_backed_into_a_wall_never_holds_its_motor() {
    for seed in SEEDS {
        let case = Case {
            route: vec![thrust(-1.0); TICKS],
            ..case(seed, -1.0)
        };
        let radius = case.load.radius;
        // The case's tow distance, and close enough behind the hull for the motor to meet the load.
        for tow in [case.tow, HITCH[2] + radius + 0.02] {
            let case = Case {
                tow,
                motor: case.motor.clone(),
                route: case.route.clone(),
                ..case
            };
            let face = tow + radius + 0.02;
            let wall = |scene: &mut Scene| {
                scene.solid(
                    [0.0, 0.0, face + 0.5],
                    Shape::Box {
                        half_extents: [10.0, 10.0, 0.5],
                    },
                    Body::new_static(),
                );
            };
            for ignored in [false, true] {
                let load = Load {
                    ignored,
                    ..case.load
                };
                let towing = run_case(&case, Some(load), &wall, seed);
                let rear = towing.poses[TICKS - 1].translation[2] + HALF[2];
                let gap = face - rear;
                assert!(
                    (0.005..0.02).contains(&gap),
                    "seed {seed}, tow {tow}, ignored {ignored}: {gap} m off the wall"
                );
            }
        }
    }
}

#[test]
fn a_snagged_load_never_holds_the_motor() {
    for seed in SEEDS {
        let case = Case {
            route: vec![thrust(1.0); TICKS],
            ..case(seed, 1.0)
        };
        let alone = run_case(&case, None, &gate, seed);
        let load = Load {
            radius: 0.8,
            ..case.load
        };
        let held = run_case(&case, Some(load), &gate, seed);
        assert!(held.motor == alone.motor, "seed {seed}: the motor differs");
        let error = worst(&held.error);
        assert!(
            error > CAUGHT,
            "seed {seed}: the load missed the gate, {error}"
        );

        let load = Load {
            break_impulse: Some(5.0),
            ..load
        };
        let towing = run_case(&case, Some(load), &gate, seed);
        assert!(
            towing.motor == alone.motor,
            "seed {seed}: the motor differs"
        );
        let [(tick, broken)] = towing.breaks[..] else {
            panic!("seed {seed}: breaks {:?}", towing.breaks);
        };
        assert!(broken.impulse > 5.0, "seed {seed}: {broken:?}");
        let at = towing.load[tick][2];
        assert!(
            at < GATE + 2.0,
            "seed {seed}: broke short of the gate, at {at}"
        );
        // An impact sinks the load a little into the wall; it never reaches the middle of it.
        let low = towing
            .load
            .iter()
            .map(|p| p[2])
            .fold(f32::INFINITY, f32::min);
        assert!(
            low > GATE - 0.5,
            "seed {seed}: the load reached {low}, past the gate"
        );
    }
}

#[test]
fn a_towed_run_is_the_same_twice() {
    for seed in SEEDS {
        let case = case(seed, 1.0);
        let once = run_case(&case, Some(case.load), &open_space, seed);
        let again = run_case(&case, Some(case.load), &open_space, seed);
        assert!(once.trace == again.trace, "seed {seed}: the traces differ");
    }
}
