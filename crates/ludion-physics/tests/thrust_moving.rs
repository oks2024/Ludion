//! `move_thrust` among moving bodies and far from the origin: two bodies that close on each other,
//! a chase, crossing paths, a thrust motor against a `CharacterMotor`, a kinematic obstacle, and
//! slow motion at 50 km. Where order matters, a scene runs twice with the calls swapped and the
//! traces are compared as text, which for floats is bit equality.

#[allow(dead_code)]
mod common;

use common::TestPose;
use ludion_core::ids::EntityId;
use ludion_core::time::{FrameIndex, GameClock, TickRate};
use ludion_ecs::{Schedule, SystemCtx, SystemPanic, World};
use ludion_physics::{
    CharacterMotor, NoParent, PhysicsSettings, PhysicsSpace, ThrustCollision, ThrustIntent,
    ThrustLinear, ThrustMotor, ThrustPlane, ThrustReport, install, move_character, move_thrust,
};
use ludion_spatial::{Body, Collider, Plane, Shape, Velocity};

const SKIN: f32 = 0.01;

fn dt() -> f32 {
    #[allow(clippy::cast_possible_truncation)]
    let dt = TickRate::DEFAULT.seconds_per_tick() as f32;
    dt
}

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

    /// Advances the clock and runs the physics systems; the moves of the tick come before it.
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

    fn begin(&mut self) {
        self.world.resource_mut::<GameClock>().unwrap().advance();
    }

    fn thrust_body(
        &mut self,
        at: [f32; 3],
        shape: Shape,
        motor: ThrustMotor,
        v: [f32; 3],
    ) -> EntityId {
        let body = self.world.spawn();
        self.world.insert(body, TestPose::at(at)).unwrap();
        self.world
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
        self.world.insert(body, motor).unwrap();
        self.world
            .insert(
                body,
                Velocity {
                    linear: v,
                    angular: [0.0; 3],
                },
            )
            .unwrap();
        body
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

    fn drive(&mut self, body: EntityId, intent: ThrustIntent) -> ThrustReport {
        move_thrust::<TestPose>(&mut self.world, body, intent).expect("moves")
    }

    fn at(&self, entity: EntityId) -> [f32; 3] {
        self.world
            .get::<TestPose>(entity)
            .unwrap()
            .unwrap()
            .translation
    }

    fn velocity(&self, entity: EntityId) -> [f32; 3] {
        self.world
            .get::<Velocity>(entity)
            .unwrap()
            .map_or([0.0; 3], |v| v.linear)
    }
}

fn sphere() -> Shape {
    Shape::Sphere { radius: 0.5 }
}

fn coasting() -> ThrustMotor {
    ThrustMotor {
        drag: 0.0,
        grip: 0.0,
        max_speed: 400.0,
        ..ThrustMotor::default()
    }
}

fn coast() -> ThrustIntent {
    ThrustIntent::default()
}

fn bits(v: [f32; 3]) -> [u32; 3] {
    v.map(f32::to_bits)
}

/// What a run leaves, as text: pose, velocity and report of each body after each tick.
#[derive(Default)]
struct Trace {
    lines: Vec<String>,
}

impl Trace {
    fn note(&mut self, scene: &Scene, body: EntityId, report: &ThrustReport) {
        self.lines.push(format!(
            "{:?} {:?} {report:?}",
            scene.at(body),
            scene.velocity(body)
        ));
    }
}

struct HeadOn {
    trace: Vec<String>,
    least_clearance: f32,
    left: [f32; 3],
    right: [f32; 3],
    swapped: bool,
}

/// Two spheres closing along `x` at `speed` each, meeting with `gap` metres between their
/// surfaces after five ticks of approach. `flip` swaps the order of the two calls.
fn head_on(speed: f32, gap: f32, collision: ThrustCollision, flip: bool) -> HeadOn {
    let mut scene = Scene::new();
    let motor = ThrustMotor {
        collision,
        ..coasting()
    };
    let half = 0.5 + gap / 2.0 + 5.0 * speed * dt();
    let a = scene.thrust_body(
        [-half, 0.0, 0.0],
        sphere(),
        motor.clone(),
        [speed, 0.0, 0.0],
    );
    let b = scene.thrust_body([half, 0.0, 0.0], sphere(), motor, [-speed, 0.0, 0.0]);
    scene.step();
    let mut out = HeadOn {
        trace: Vec::new(),
        least_clearance: f32::INFINITY,
        left: [0.0; 3],
        right: [0.0; 3],
        swapped: false,
    };
    let mut trace = Trace::default();
    for _ in 0..40 {
        scene.begin();
        let (ra, rb) = if flip {
            let rb = scene.drive(b, coast());
            (scene.drive(a, coast()), rb)
        } else {
            let ra = scene.drive(a, coast());
            (ra, scene.drive(b, coast()))
        };
        scene.step();
        trace.note(&scene, a, &ra);
        trace.note(&scene, b, &rb);
        let clearance = scene.at(b)[0] - scene.at(a)[0] - 1.0;
        out.least_clearance = out.least_clearance.min(clearance);
        out.swapped |= scene.at(b)[0] < scene.at(a)[0];
    }
    out.left = scene.velocity(a);
    out.right = scene.velocity(b);
    out.trace = trace.lines;
    out
}

#[test]
fn thrust_head_on_bodies_never_swap_and_do_not_depend_on_call_order() {
    for speed in [10.0, 80.0] {
        for gap in [0.1, 0.5, 1.0, 2.0, 3.0] {
            let one = head_on(speed, gap, ThrustCollision::Slide, false);
            let two = head_on(speed, gap, ThrustCollision::Slide, true);
            assert_eq!(
                one.trace, two.trace,
                "order matters at {speed} m/s, gap {gap}"
            );
            assert!(!one.swapped, "swapped at {speed} m/s, gap {gap}");
            assert!(
                one.least_clearance >= -SKIN,
                "overlap {} at {speed} m/s, gap {gap}",
                one.least_clearance
            );
            assert!(
                one.left[0].abs() < 1e-3 && one.right[0].abs() < 1e-3,
                "at rest along the normal: {:?} {:?} at {speed} m/s, gap {gap}",
                one.left,
                one.right
            );
            println!(
                "head-on {speed} m/s gap {gap}: least clearance {}",
                one.least_clearance
            );
        }
    }
}

#[test]
fn thrust_head_on_bounce_one_leaves_at_the_incoming_speed() {
    for speed in [10.0, 80.0] {
        for gap in [0.1, 1.0, 3.0] {
            let bounce = ThrustCollision::Bounce { restitution: 1.0 };
            let one = head_on(speed, gap, bounce, false);
            let two = head_on(speed, gap, bounce, true);
            assert_eq!(
                one.trace, two.trace,
                "order matters at {speed} m/s, gap {gap}"
            );
            assert!(!one.swapped, "swapped at {speed} m/s, gap {gap}");
            assert!(
                (one.left[0] + speed).abs() < 1e-3 && (one.right[0] - speed).abs() < 1e-3,
                "{:?} {:?} at {speed} m/s, gap {gap}",
                one.left,
                one.right
            );
        }
    }
}

#[test]
fn thrust_catching_up_settles_at_the_slower_speed_without_passing() {
    let run = |flip: bool| {
        let mut scene = Scene::new();
        let rear = scene.thrust_body([0.0; 3], sphere(), coasting(), [10.0, 0.0, 0.0]);
        let front = scene.thrust_body([6.0, 0.0, 0.0], sphere(), coasting(), [4.0, 0.0, 0.0]);
        scene.step();
        let mut least = f32::INFINITY;
        let mut trace = Trace::default();
        for _ in 0..120 {
            scene.begin();
            let (rr, rf) = if flip {
                let rf = scene.drive(front, coast());
                (scene.drive(rear, coast()), rf)
            } else {
                let rr = scene.drive(rear, coast());
                (rr, scene.drive(front, coast()))
            };
            scene.step();
            trace.note(&scene, rear, &rr);
            trace.note(&scene, front, &rf);
            least = least.min(scene.at(front)[0] - scene.at(rear)[0] - 1.0);
        }
        assert!(least >= -SKIN, "overlap {least}");
        assert!(
            (scene.velocity(rear)[0] - 4.0).abs() < 1e-3,
            "{:?}",
            scene.velocity(rear)
        );
        assert!((scene.velocity(front)[0] - 4.0).abs() < 1e-3);
        trace.lines
    };
    assert_eq!(run(false), run(true), "order matters");
}

#[test]
fn thrust_crossing_paths_leave_no_overlap_within_a_few_ticks() {
    let run = |flip: bool| {
        let mut scene = Scene::new();
        let a = scene.thrust_body([-3.0, 0.0, 0.0], sphere(), coasting(), [10.0, 0.0, 0.0]);
        let b = scene.thrust_body([0.0, 0.0, -3.0], sphere(), coasting(), [0.0, 0.0, 10.0]);
        scene.step();
        let mut clearance = Vec::new();
        let mut trace = Trace::default();
        for _ in 0..60 {
            scene.begin();
            let (ra, rb) = if flip {
                let rb = scene.drive(b, coast());
                (scene.drive(a, coast()), rb)
            } else {
                let ra = scene.drive(a, coast());
                (ra, scene.drive(b, coast()))
            };
            scene.step();
            trace.note(&scene, a, &ra);
            trace.note(&scene, b, &rb);
            let (pa, pb) = (scene.at(a), scene.at(b));
            let (dx, dz) = (pa[0] - pb[0], pa[2] - pb[2]);
            let apart = (dx * dx + dz * dz).sqrt() - 1.0;
            clearance.push(apart);
        }
        (clearance, trace.lines)
    };
    let (first, trace_one) = run(false);
    let (_, trace_two) = run(true);
    assert_eq!(trace_one, trace_two, "order matters");
    let worst_late = first[20..].iter().copied().fold(f32::INFINITY, f32::min);
    assert!(worst_late >= -SKIN, "overlap {worst_late} after 20 ticks");
}

#[test]
fn thrust_into_a_standing_character_stops_short_and_leaves_it_in_place() {
    let mut scene = Scene::new();
    let walker = scene.world.spawn();
    scene
        .world
        .insert(walker, TestPose::at([0.0, 0.0, -5.0]))
        .unwrap();
    scene
        .world
        .insert(walker, CharacterMotor::default())
        .unwrap();
    let body = scene.thrust_body([0.0, 0.8, 0.0], sphere(), coasting(), [0.0, 0.0, -5.0]);
    scene.step();
    scene.step();
    let before = bits(scene.at(walker));
    for _ in 0..180 {
        scene.begin();
        scene.drive(body, coast());
        scene.step();
    }
    assert_eq!(
        bits(scene.at(walker)),
        before,
        "the standing body is not moved"
    );
    let z = scene.at(body)[2];
    assert!(z > -5.0 + 0.3, "stopped short: {z}");
    assert!(scene.velocity(body)[2].abs() < 1e-3);
}

#[test]
fn thrust_a_walking_character_into_a_moving_motor_does_not_depend_on_call_order() {
    let run = |flip: bool| {
        let mut scene = Scene::new();
        let body = scene.thrust_body([0.0, 0.8, -4.0], sphere(), coasting(), [0.0, 0.0, 1.0]);
        let walker = scene.world.spawn();
        scene.world.insert(walker, TestPose::default()).unwrap();
        scene
            .world
            .insert(walker, CharacterMotor::default())
            .unwrap();
        scene.step();
        scene.step();
        let mut trace = Trace::default();
        let mut met = false;
        for _ in 0..240 {
            scene.begin();
            let walk = |scene: &mut Scene| {
                move_character::<TestPose, NoParent>(&mut scene.world, walker, [0.0, 0.0, -0.05])
                    .map(|report| format!("{report:?}"))
                    .unwrap_or_default()
            };
            let (report, walked) = if flip {
                let walked = walk(&mut scene);
                (scene.drive(body, coast()), walked)
            } else {
                let report = scene.drive(body, coast());
                (report, walk(&mut scene))
            };
            scene.step();
            met |= report.contacts.iter().any(|c| c.entity == walker);
            assert!(
                scene.at(body)[2] < scene.at(walker)[2],
                "the body passed the walker"
            );
            trace.note(&scene, body, &report);
            trace.lines.push(format!(
                "{:?} {:?} {walked}",
                scene.at(walker),
                scene.velocity(walker)
            ));
        }
        assert!(met, "the body never met the walker");
        trace.lines
    };
    assert_eq!(run(false), run(true), "order matters");
}

#[test]
fn thrust_a_walking_character_into_a_resting_motor_leaves_it_in_place() {
    let mut scene = Scene::new();
    let body = scene.thrust_body([0.0, 0.8, -3.0], sphere(), coasting(), [0.0; 3]);
    let walker = scene.world.spawn();
    scene.world.insert(walker, TestPose::default()).unwrap();
    scene
        .world
        .insert(walker, CharacterMotor::default())
        .unwrap();
    scene.step();
    scene.step();
    let before = bits(scene.at(body));
    for _ in 0..240 {
        scene.begin();
        scene.drive(body, coast());
        let _ = move_character::<TestPose, NoParent>(&mut scene.world, walker, [0.0, 0.0, -0.05]);
        scene.step();
    }
    assert_eq!(
        bits(scene.at(body)),
        before,
        "the resting body is not moved"
    );
    assert!(scene.at(walker)[2] > -3.0, "the walker is held back");
}

/// A kinematic box driven along `-x` at `box_speed` toward a motor standing at the origin; its pose is
/// written each tick, before the motor's call.
fn box_into_motor(box_speed: f32, from: f32) -> (Vec<[f32; 3]>, Vec<f32>, [f32; 3]) {
    let mut scene = Scene::new();
    let body = scene.thrust_body([0.0; 3], sphere(), coasting(), [0.0; 3]);
    let wall = scene.solid(
        [from, 0.0, 0.0],
        Shape::Box {
            half_extents: [0.5, 5.0, 5.0],
        },
        Body::new_kinematic(),
    );
    scene.step();
    let mut x = from;
    let mut poses = Vec::new();
    let mut gaps = Vec::new();
    for _ in 0..120 {
        scene.begin();
        x -= box_speed * dt();
        scene
            .world
            .insert(wall, TestPose::at([x, 0.0, 0.0]))
            .unwrap();
        scene.drive(body, coast());
        scene.step();
        poses.push(scene.at(body));
        gaps.push(x - 0.5 - (scene.at(body)[0] + 0.5));
    }
    (poses, gaps, scene.velocity(body))
}

#[test]
fn thrust_a_moving_box_pushes_a_still_motor_without_overlapping_it() {
    let (poses, gaps, velocity) = box_into_motor(5.0, 4.0);
    let least = gaps.iter().copied().fold(f32::INFINITY, f32::min);
    assert!(least >= -SKIN, "overlap {least}");
    assert!(
        (velocity[0] + 5.0).abs() < 0.1,
        "carried at the box's speed: {velocity:?}"
    );
    assert!(poses.last().unwrap()[0] < -1.0, "pushed ahead of the box");
}

#[test]
fn thrust_a_box_faster_than_one_body_size_a_tick_passes_a_still_motor() {
    let (poses, _, velocity) = box_into_motor(190.0, 1.6);
    assert!(
        poses.iter().all(|p| bits(*p) == bits([0.0; 3])),
        "the documented miss: the box jumps over the motor"
    );
    assert_eq!(bits(velocity), bits([0.0; 3]));
}

// ---------------------------------------------------------------- 50 km

/// A motor that reaches a world velocity at once, so a test asks for a speed and gets it.
fn tracking(plane: bool) -> ThrustMotor {
    ThrustMotor {
        max_speed: 50.0,
        acceleration: 1000.0,
        strafe_acceleration: 1000.0,
        drag: 0.0,
        grip: 0.0,
        plane: plane.then_some(ThrustPlane {
            axes: Plane::Xz,
            at: 0.0,
            spring: None,
        }),
        ..ThrustMotor::default()
    }
}

fn velocity_intent(v: [f32; 3]) -> ThrustIntent {
    ThrustIntent {
        linear: ThrustLinear::Velocity(v),
        ..ThrustIntent::default()
    }
}

/// The x distance a body at `(at, 0, at)` covers asking for `speed` on x for 600 ticks.
fn distance_at(at: f32, speed: f32, plane: bool) -> f32 {
    let mut scene = Scene::new();
    let body = scene.thrust_body([at, 0.0, at], sphere(), tracking(plane), [0.0; 3]);
    scene.step();
    let start = scene.at(body)[0];
    for _ in 0..600 {
        scene.begin();
        scene.drive(body, velocity_intent([speed, 0.0, 0.0]));
        scene.step();
    }
    scene.at(body)[0] - start
}

#[test]
fn thrust_slow_motion_keeps_its_speed_at_50_km() {
    for plane in [false, true] {
        for at in [50_000.0, -50_000.0] {
            for speed in [0.05, 0.12, 1.0] {
                let asked = speed * 600.0 * dt();
                let moved = distance_at(at, speed, plane);
                println!(
                    "50km at {at} plane {plane}: {speed} m/s over 10 s: asked {asked}, moved {moved}"
                );
                let allowed = (asked * 0.01).max(0.004);
                assert!(
                    (moved - asked).abs() <= allowed,
                    "at {at}, plane {plane}, {speed} m/s: asked {asked}, moved {moved}"
                );
            }
        }
    }
}

#[test]
fn thrust_the_origin_distance_is_unchanged_by_the_remainder() {
    for plane in [false, true] {
        let moved = distance_at(0.0, 1.0, plane);
        let asked = 600.0 * dt();
        assert!((moved - asked).abs() < 1e-4, "{moved} vs {asked}");
    }
}

fn pressed_scene(at: f32, plane: bool) -> (Scene, EntityId, f32) {
    let mut scene = Scene::new();
    let face = at - 5.0;
    scene.solid(
        [at, 0.0, face - 1.0],
        Shape::Box {
            half_extents: [400.0, 50.0, 1.0],
        },
        Body::new_static(),
    );
    let motor = ThrustMotor {
        max_speed: 20.0,
        acceleration: 40.0,
        strafe_acceleration: 40.0,
        plane: plane.then_some(ThrustPlane {
            axes: Plane::Xz,
            at: 0.0,
            spring: None,
        }),
        ..ThrustMotor::default()
    };
    let body = scene.thrust_body([at, 0.0, at], sphere(), motor, [0.0; 3]);
    scene.step();
    (scene, body, face)
}

#[test]
fn thrust_pressed_on_a_wall_at_50_km_keeps_its_gap_and_settles() {
    for plane in [false, true] {
        for at in [50_000.0, -50_000.0] {
            let (mut scene, body, face) = pressed_scene(at, plane);
            let mut poses = Vec::new();
            let (mut least, mut most) = (f32::INFINITY, f32::NEG_INFINITY);
            for tick in 0..600 {
                scene.begin();
                let report = scene.drive(
                    body,
                    ThrustIntent {
                        linear: ThrustLinear::Axes {
                            forward: 1.0,
                            right: 0.0,
                            up: 0.0,
                        },
                        ..ThrustIntent::default()
                    },
                );
                scene.step();
                if tick >= 300 {
                    let gap = scene.at(body)[2] - 0.5 - face;
                    least = least.min(gap);
                    most = most.max(gap);
                    poses.push(bits(scene.at(body)));
                    assert!(
                        report.velocity[2] >= -1e-6,
                        "velocity into the wall: {:?}",
                        report.velocity
                    );
                }
            }
            println!("pressed at {at} plane {plane}: smallest gap {least}, largest gap {most}");
            assert!(
                least >= SKIN / 2.0 && most <= 2.0 * SKIN,
                "gap {least}..{most} at {at}, plane {plane}"
            );
            assert!(
                poses.windows(2).all(|w| w[0] == w[1]),
                "the pose settles at {at}, plane {plane}"
            );
        }
    }
}

#[test]
fn thrust_sliding_along_a_wall_at_50_km_neither_enters_nor_stops() {
    for plane in [false, true] {
        for at in [50_000.0, -50_000.0] {
            let (mut scene, body, face) = pressed_scene(at, plane);
            let start = scene.at(body)[0];
            let mut least = f32::INFINITY;
            for _ in 0..300 {
                scene.begin();
                scene.drive(body, velocity_intent([5.0, 0.0, -1.0]));
                scene.step();
                least = least.min(scene.at(body)[2] - 0.5 - face);
            }
            let moved = scene.at(body)[0] - start;
            assert!(least >= SKIN / 2.0, "gap {least} at {at}, plane {plane}");
            assert!(
                (moved - 25.0).abs() < 2.0,
                "slid {moved} of 25 m at {at}, plane {plane}"
            );
        }
    }
}

#[test]
fn thrust_a_slow_desired_velocity_works_at_50_km_against_a_wall() {
    for at in [50_000.0, -50_000.0] {
        let (mut scene, body, face) = pressed_scene(at, false);
        let start = scene.at(body)[0];
        for _ in 0..600 {
            scene.begin();
            scene.drive(body, velocity_intent([0.05, 0.0, -0.05]));
            scene.step();
        }
        let moved = scene.at(body)[0] - start;
        let gap = scene.at(body)[2] - 0.5 - face;
        assert!(
            (moved - 0.5).abs() <= 0.005 + 0.004,
            "slid {moved} of 0.5 m at {at}"
        );
        assert!(gap >= SKIN / 2.0, "gap {gap} at {at}");
    }
}
