//! `move_thrust` under review: the speed contacts may add, the depth a push reaches, obstacle speeds
//! under scaled time, a half turn on a plane and moves too slow to cast. Every check states its
//! bound; the energy test scripts its own obstacles and never reads a speed the motor reports.

#[allow(dead_code)]
mod common;

use common::TestPose;
use ludion_core::ids::EntityId;
use ludion_core::math::{cos, quat_rotate, sin};
use ludion_core::time::{FrameIndex, GameClock, TickRate};
use ludion_ecs::{Schedule, SystemCtx, SystemPanic, World};
use ludion_physics::{
    NoParent, ParentPose, PhysicsPose, PhysicsSettings, PhysicsSpace, PhysicsWorld,
    ThrustCollision, ThrustContact, ThrustIntent, ThrustLinear, ThrustMotor, ThrustMotorState,
    ThrustPlane, ThrustReport, ThrustSpring, ThrustTurn, install, move_thrust,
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

fn gravityless() -> PhysicsSettings {
    PhysicsSettings {
        gravity: [0.0; 3],
        ..PhysicsSettings::new(PhysicsSpace::Free)
    }
}

impl Scene {
    fn new() -> Scene {
        let mut world = World::new();
        world.insert_resource(GameClock::default());
        let mut schedule = Schedule::new();
        install::<TestPose, NoParent>(&mut schedule, gravityless());
        let mut scene = Scene {
            world,
            schedule,
            frame: 0,
        };
        scene.step();
        scene
    }

    /// A scene whose poses compose up the `Parent` chain.
    fn tree() -> Scene {
        let mut scene = Scene::new();
        let mut schedule = Schedule::new();
        install::<TestPose, Tree>(&mut schedule, gravityless());
        scene.schedule = schedule;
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

    /// Scales the clock for the tick `begin` opens; returns the gameplay seconds the tick lasts.
    fn begin_scaled(&mut self, scale: f32) -> f32 {
        let clock = self.world.resource_mut::<GameClock>().unwrap();
        clock.scale(scale);
        clock.advance();
        dt() * clock.applied_scale()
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

    fn put(&mut self, entity: EntityId, at: [f32; 3]) {
        self.world.insert(entity, TestPose::at(at)).unwrap();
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

    fn physics(&mut self) -> &mut PhysicsWorld {
        self.world.resource_mut::<PhysicsWorld>().unwrap()
    }
}

/// Poses compose by adding a child's translation to its parent's.
struct Tree;

impl ParentPose for Tree {
    fn world_pose(world: &World, entity: EntityId) -> Option<([f32; 3], [f32; 4])> {
        let parent = world.get::<ludion_ecs::Parent>(entity).ok()??.0;
        let above = world.get::<TestPose>(parent).ok()??;
        let own = world.get::<TestPose>(entity).ok()??;
        Some((
            std::array::from_fn(|i| above.translation[i] + own.translation[i]),
            own.rotation,
        ))
    }
}

fn sphere() -> Shape {
    Shape::Sphere { radius: 0.5 }
}

fn wall(half: [f32; 3]) -> Shape {
    Shape::Box { half_extents: half }
}

fn coasting() -> ThrustMotor {
    ThrustMotor {
        drag: 0.0,
        grip: 0.0,
        max_speed: 400.0,
        ..ThrustMotor::default()
    }
}

fn on_plane(motor: ThrustMotor) -> ThrustMotor {
    ThrustMotor {
        plane: Some(ThrustPlane {
            axes: Plane::Xz,
            at: 0.0,
            spring: None,
        }),
        ..motor
    }
}

fn coast() -> ThrustIntent {
    ThrustIntent::default()
}

fn len(v: [f32; 3]) -> f32 {
    (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn yaw(angle: f32) -> [f32; 4] {
    [0.0, sin(angle / 2.0), 0.0, cos(angle / 2.0)]
}

fn rnd(state: &mut u64) -> f32 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    #[allow(clippy::cast_precision_loss)]
    let unit = (*state >> 40) as f32 / (1u64 << 24) as f32;
    unit
}

/// A motor with a speed limit of zero and no thrust: its limit never loosens the speed rule, so
/// the rule alone bounds what contacts do.
fn passive() -> ThrustMotor {
    ThrustMotor {
        max_speed: 0.0,
        acceleration: 0.0,
        ..coasting()
    }
}

/// The speed a tick may end at: the larger of the speed it began at, the motor's limit and the
/// fastest surface velocity of an obstacle it met.
fn speed_bound(previous: f32, max_speed: f32, fastest: f32) -> f32 {
    previous.max(max_speed).max(fastest)
}

// ---------------------------------------------------------------------------------------------
// 1. Contact speed: a wedge that closes cannot build speed.

fn wedge(deg: f32, collision: ThrustCollision, motor: ThrustMotor) -> (f32, f32) {
    let mut scene = Scene::new();
    let max_speed = motor.max_speed;
    let motor = on_plane(ThrustMotor { collision, ..motor });
    let body = scene.thrust_body([0.0; 3], sphere(), motor, [0.0; 3]);
    let still = Shape::Box {
        half_extents: [20.0, 2.0, 0.5],
    };
    scene.solid([0.0, 0.0, -1.02], still.clone(), Body::new_static());
    let closing = scene.solid([0.0, 0.0, 1.3], still, Body::new_kinematic());
    let rotation = yaw(deg.to_radians());
    let mut z = 1.3;
    let place = |scene: &mut Scene, z: f32| {
        let pose = TestPose {
            translation: [0.0, 0.0, z],
            rotation,
        };
        scene.world.insert(closing, pose).unwrap();
    };
    place(&mut scene, z);
    scene.step();
    let (mut previous, mut top, mut excess) = (0.0_f32, 0.0_f32, f32::NEG_INFINITY);
    for _ in 0..90 {
        scene.begin();
        z -= dt();
        place(&mut scene, z);
        let report = scene.drive(body, coast());
        scene.step();
        // A coasting body never gains speed before contact, so `previous` bounds the tick's entry.
        excess = excess.max(report.speed - speed_bound(previous, max_speed, 1.0));
        top = top.max(report.speed);
        previous = report.speed;
    }
    (excess, top)
}

#[test]
fn thrust_a_closing_wedge_adds_at_most_the_wall_speed_per_tick() {
    for deg in [0.5, 1.0, 3.0, 8.0, 12.0, 20.0, 45.0] {
        for (name, collision) in [
            ("slide", ThrustCollision::Slide),
            ("bounce 1", ThrustCollision::Bounce { restitution: 1.0 }),
        ] {
            // The default motor, limit 20 m/s: no tick passes the rule, and the top speed also
            // stays under 8 times the wall's.
            let (excess, top) = wedge(deg, collision, ThrustMotor::default());
            assert!(
                excess <= 1e-3 && top <= 8.0 + 1e-3,
                "{name} at {deg} deg: a tick passed its bound by {excess} m/s (top speed {top})"
            );
            // A speed limit of zero: no tick passes the speed it began at or the wall's.
            let (excess, top) = wedge(deg, collision, passive());
            assert!(
                excess <= 1e-3,
                "{name} at {deg} deg, limit 0: a tick passed its bound by {excess} m/s (top {top})"
            );
        }
    }
}

// ---------------------------------------------------------------------------------------------
// 2. Push depth: a wall that moves less than the body's half extent in one tick never passes it.

fn passes_through(shape: &Shape, half: [f32; 3], axis: usize, flat: bool, phase: f32) -> bool {
    let mut scene = Scene::new();
    let mut motor = coasting();
    if flat {
        motor = on_plane(motor);
    }
    let body = scene.thrust_body([0.0; 3], shape.clone(), motor, [0.0; 3]);
    let step = 0.8 * half[axis];
    let mut thick = [8.0; 3];
    thick[axis] = 0.5;
    let mut centre = -(half[axis] + 0.5 + 1.0) - phase * step;
    let place = |scene: &mut Scene, wall: EntityId, centre: f32| {
        let mut at = [0.0; 3];
        at[axis] = centre;
        scene.put(wall, at);
    };
    let mover = {
        let mut at = [0.0; 3];
        at[axis] = centre;
        scene.solid(at, wall(thick), Body::new_kinematic())
    };
    scene.step();
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let ticks = ((1.0 + step) / step).ceil() as usize + 30;
    for _ in 0..ticks {
        scene.begin();
        centre += step;
        place(&mut scene, mover, centre);
        scene.drive(body, coast());
        scene.step();
    }
    scene.at(body)[axis] < centre
}

#[test]
fn thrust_a_wall_under_half_the_extent_per_tick_never_passes_a_body_at_rest() {
    let shapes = [
        ("10 x 0.2 x 4 box", wall([5.0, 0.1, 2.0]), [5.0, 0.1, 2.0]),
        ("0.5 m sphere", sphere(), [0.5; 3]),
    ];
    for (name, shape, half) in shapes {
        for axis in 0..3 {
            for flat in [false, true] {
                if flat && axis == 1 {
                    continue;
                }
                let missed = (0..40)
                    .filter(|k| passes_through(&shape, half, axis, flat, *k as f32 / 40.0))
                    .count();
                assert_eq!(
                    missed, 0,
                    "{name}, axis {axis}, plane {flat}: passed through in {missed}/40 phases"
                );
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// 3. Obstacle speed in gameplay time, whatever the physics step's scale.

struct TimeCase {
    name: &'static str,
    /// The physics step's scale for the tick.
    physics: fn(usize) -> f32,
    /// The game clock's scale for the tick.
    clock: fn(usize) -> f32,
    /// The ticks whose physics step is skipped.
    frozen: std::ops::Range<usize>,
}

fn one(_: usize) -> f32 {
    1.0
}

fn time_cases(freeze_at: usize) -> Vec<TimeCase> {
    vec![
        TimeCase {
            name: "physics 0.5",
            physics: |_| 0.5,
            clock: one,
            frozen: 0..0,
        },
        TimeCase {
            name: "physics 0.1",
            physics: |_| 0.1,
            clock: one,
            frozen: 0..0,
        },
        TimeCase {
            name: "clock 0.5",
            physics: one,
            clock: |_| 0.5,
            frozen: 0..0,
        },
        TimeCase {
            name: "clock 0.1",
            physics: one,
            clock: |_| 0.1,
            frozen: 0..0,
        },
        TimeCase {
            name: "physics 0.5 and clock 0.5",
            physics: |_| 0.5,
            clock: |_| 0.5,
            frozen: 0..0,
        },
        TimeCase {
            name: "physics switching every 7 ticks",
            physics: |n| if (n / 7) % 2 == 0 { 1.0 } else { 0.2 },
            clock: one,
            frozen: 0..0,
        },
        TimeCase {
            name: "clock switching every 7 ticks",
            physics: one,
            clock: |n| if (n / 7) % 2 == 0 { 1.0 } else { 0.5 },
            frozen: 0..0,
        },
        TimeCase {
            name: "both switching",
            physics: |n| if (n / 7) % 2 == 0 { 1.0 } else { 0.25 },
            clock: |n| if (n / 5) % 2 == 0 { 1.0 } else { 0.5 },
            frozen: 0..0,
        },
        TimeCase {
            name: "frozen for 5 ticks",
            physics: one,
            clock: one,
            frozen: freeze_at..freeze_at + 5,
        },
    ]
}

fn baseline() -> TimeCase {
    TimeCase {
        name: "scale 1",
        physics: one,
        clock: one,
        frozen: 0..0,
    }
}

/// Ends a tick: the physics step runs at the case's scale, or is skipped.
fn end_tick(scene: &mut Scene, case: &TimeCase, n: usize) {
    if case.frozen.contains(&n) {
        scene.physics().freeze();
    } else {
        scene.physics().scale_time((case.physics)(n)).unwrap();
    }
    scene.step();
}

/// A wall at 5 m/s of gameplay time pushes a sphere at rest: its first `impact_speed` and the
/// velocity it is carried at.
fn carried(case: &TimeCase) -> (f32, f32) {
    let mut scene = Scene::new();
    let body = scene.thrust_body([0.0; 3], sphere(), coasting(), [0.0; 3]);
    let mut x = -1.6;
    let wall_id = scene.solid([x, 0.0, 0.0], wall([0.5, 5.0, 5.0]), Body::new_kinematic());
    scene.step();
    let (mut impact, mut carried, mut elapsed, mut n) = (None, 0.0, 0.0, 0);
    while elapsed < 1.5 && n < 20_000 {
        let g = scene.begin_scaled((case.clock)(n));
        elapsed += g;
        x += 5.0 * g;
        scene.put(wall_id, [x, 0.0, 0.0]);
        let report = scene.drive(body, coast());
        if impact.is_none() {
            impact = report
                .contacts
                .iter()
                .map(|c| c.impact_speed)
                .reduce(f32::max);
        }
        carried = report.velocity[0];
        end_tick(&mut scene, case, n);
        n += 1;
    }
    (impact.expect("the wall reached the body"), carried)
}

/// A body at 5 m/s meets a wall coming at 5 m/s of gameplay time. Returns `(moved, gap, travel)` of
/// the tick of the first contact: the gap the solver showed, and the body's reach in the tick.
fn first_gap(case: &TimeCase) -> (f32, f32, f32) {
    let mut scene = Scene::new();
    let motor = ThrustMotor {
        skin_width: 0.001,
        ..coasting()
    };
    let body = scene.thrust_body([0.0; 3], sphere(), motor, [5.0, 0.0, 0.0]);
    let mut x = 7.0;
    let wall_id = scene.solid([x, 0.0, 0.0], wall([0.5, 5.0, 5.0]), Body::new_kinematic());
    scene.step();
    for n in 0..20_000 {
        let g = scene.begin_scaled((case.clock)(n));
        let gap = (x - 0.5) - (scene.at(body)[0] + 0.5);
        x -= 5.0 * g;
        scene.put(wall_id, [x, 0.0, 0.0]);
        let report = scene.drive(body, coast());
        end_tick(&mut scene, case, n);
        if !report.contacts.is_empty() {
            return (report.moved[0], gap, 5.0 * g);
        }
    }
    panic!("the body never met the wall");
}

fn within_2_percent(what: &str, case: &str, got: f32, want: f32) {
    assert!(
        (got - want).abs() <= 0.02 * want.abs(),
        "{what} under {case}: {got}, against {want} at scale 1"
    );
}

#[test]
fn thrust_obstacle_speed_is_in_gameplay_time_under_scaled_time() {
    let (impact, speed) = carried(&baseline());
    for case in time_cases(30) {
        let (got_impact, got_speed) = carried(&case);
        within_2_percent("first impact_speed", case.name, got_impact, impact);
        within_2_percent("carried velocity", case.name, got_speed, speed);
    }
    for case in std::iter::once(baseline()).chain(time_cases(3)) {
        let (moved, gap, travel) = first_gap(&case);
        // The body takes half the gap less the skin before the wall, because each closes at 5 m/s;
        // the rest of the tick it is carried back at the wall's speed. The solver leaves a
        // fraction of a millimetre either way.
        let advance = (0.5 * (gap - 0.001)).min(travel);
        let wanted = 2.0 * advance - travel;
        assert!(
            (moved - wanted).abs() <= 0.02 * travel + 0.001,
            "head-on gap share under {}: moved {moved} of a gap of {gap}, wanted {wanted}",
            case.name
        );
    }
}

// ---------------------------------------------------------------------------------------------
// 5. A half turn on a plane goes left, through an Euler pose.

#[derive(
    serde::Serialize, serde::Deserialize, schemars::JsonSchema, Clone, Copy, Debug, PartialEq,
)]
struct EulerPose {
    t: [f32; 3],
    e: [f32; 3],
}

impl PhysicsPose for EulerPose {
    fn translation(&self) -> [f32; 3] {
        self.t
    }
    fn set_translation(&mut self, t: [f32; 3]) {
        self.t = t;
    }
    fn rotation_quat(&self) -> [f32; 4] {
        ludion_core::math::euler_xyz_degrees_to_quat(self.e)
    }
    fn set_rotation_quat(&mut self, q: [f32; 4]) {
        self.e = ludion_core::math::quat_to_euler_xyz_degrees(q);
    }
}

#[test]
fn thrust_a_half_turn_on_a_plane_goes_left_and_arrives() {
    for acceleration in [None, Some(1.0_f32), Some(10.0), Some(90.0)] {
        let (mut wrong_way, mut flipped, mut never) = (0, 0, 0);
        for k in 0..72 {
            let heading = k as f32 * 5.0 - 180.0 + 0.3;
            let mut world = World::new();
            world.insert_resource(GameClock::default());
            let mut schedule = Schedule::new();
            install::<EulerPose, NoParent>(&mut schedule, gravityless());
            let body = world.spawn();
            let pose = EulerPose {
                t: [0.0; 3],
                e: [0.0, heading, 0.0],
            };
            world.insert(body, pose).unwrap();
            let collider = Collider {
                shape: sphere(),
                body: Body::new_kinematic(),
                layer: None,
                sensor: false,
            };
            world.insert(body, collider).unwrap();
            let motor = on_plane(ThrustMotor {
                turn_rate_deg: 60.0,
                turn_acceleration_deg: acceleration,
                ..ThrustMotor::default()
            });
            world.insert(body, motor).unwrap();
            let a = heading.to_radians();
            let behind = [sin(a), 0.0, cos(a)];
            let (mut arrived, mut last) = (false, 0.0_f32);
            for frame in 0..3000u64 {
                world.resource_mut::<GameClock>().unwrap().advance();
                if frame > 0 {
                    let intent = ThrustIntent {
                        turn: ThrustTurn::Face {
                            direction: behind,
                            up: None,
                        },
                        ..ThrustIntent::default()
                    };
                    let report = move_thrust::<EulerPose>(&mut world, body, intent).unwrap();
                    let spin = report.angular_velocity[1];
                    wrong_way += usize::from(frame == 1 && spin < 0.0);
                    flipped += usize::from(spin * last < 0.0);
                    if spin != 0.0 {
                        last = spin;
                    }
                    let q = world
                        .get::<EulerPose>(body)
                        .unwrap()
                        .unwrap()
                        .rotation_quat();
                    let nose = ludion_core::math::quat_rotate(q, [0.0, 0.0, -1.0]);
                    arrived |= dot(nose, behind) > 0.9999;
                }
                let clock = *world.resource::<GameClock>().unwrap();
                let ctx = SystemCtx::new(FrameIndex::new(frame), TickRate::DEFAULT)
                    .with_clock(&clock, true);
                schedule.run(&mut world, &ctx);
                if arrived {
                    break;
                }
            }
            never += usize::from(!arrived);
        }
        assert_eq!(
            (wrong_way, flipped, never),
            (0, 0, 0),
            "turn acceleration {acceleration:?}: first tick right {wrong_way}/72, side flipped \
             {flipped}, never arrived {never}/72"
        );
    }
}

// ---------------------------------------------------------------------------------------------
// 6. A slow move is cast like any other.

#[test]
fn thrust_half_a_millimetre_per_second_moves_five_millimetres_in_ten_seconds() {
    let mut scene = Scene::new();
    let body = scene.thrust_body([0.0; 3], sphere(), coasting(), [0.0005, 0.0, 0.0]);
    scene.step();
    for _ in 0..600 {
        scene.begin();
        scene.drive(body, coast());
        scene.step();
    }
    let x = scene.at(body)[0];
    assert!((x - 0.005).abs() <= 0.0001, "moved {x} m, wanted 0.005");
}

#[test]
fn thrust_six_centimetres_per_second_covers_its_distance_at_clock_scale_one_hundredth() {
    let mut scene = Scene::new();
    let body = scene.thrust_body([0.0; 3], sphere(), coasting(), [0.06, 0.0, 0.0]);
    scene.step();
    for _ in 0..6000 {
        scene.begin_scaled(0.01);
        scene.drive(body, coast());
        scene.step();
    }
    let x = scene.at(body)[0];
    assert!((x - 0.06).abs() <= 0.0006, "moved {x} m, wanted 0.06");
}

#[test]
fn thrust_half_a_millimetre_per_second_along_a_wall_it_presses_on_also_moves() {
    let mut scene = Scene::new();
    scene.solid([0.0, 0.0, -2.0], wall([5.0, 5.0, 0.5]), Body::new_static());
    let motor = ThrustMotor {
        drag: 0.0,
        grip: 0.0,
        ..ThrustMotor::default()
    };
    let body = scene.thrust_body([0.0, 0.0, -0.9], sphere(), motor, [0.0005, 0.0, 0.0]);
    scene.step();
    let press = ThrustIntent {
        linear: ThrustLinear::Axes {
            forward: 1.0,
            right: 0.0,
            up: 0.0,
        },
        ..ThrustIntent::default()
    };
    for _ in 0..600 {
        scene.begin();
        scene.drive(body, press);
        scene.step();
    }
    let at = scene.at(body);
    assert!(
        (at[0] - 0.005).abs() <= 0.0001,
        "moved {} m along the wall, wanted 0.005",
        at[0]
    );
    assert!(
        at[2] < -1.0 + SKIN * 2.0 && at[2] > -1.0 - SKIN,
        "z {}",
        at[2]
    );
}

// ---------------------------------------------------------------------------------------------
// The energy bound over seeded rooms with scripted obstacles.

/// A kinematic obstacle that slides along a sine and spins about `+Y`, with the velocity it
/// had on its last write in gameplay seconds, computed here from its own poses.
struct Script {
    entity: EntityId,
    centre: [f32; 3],
    amplitude: [f32; 3],
    frequency: f32,
    spin: f32,
    position: [f32; 3],
    angle: f32,
    linear: [f32; 3],
    angular: f32,
}

impl Script {
    fn new(
        scene: &mut Scene,
        shape: Shape,
        centre: [f32; 3],
        amplitude: [f32; 3],
        frequency: f32,
        spin: f32,
    ) -> Script {
        let entity = scene.solid(centre, shape, Body::new_kinematic());
        Script {
            entity,
            centre,
            amplitude,
            frequency,
            spin,
            position: centre,
            angle: 0.0,
            linear: [0.0; 3],
            angular: 0.0,
        }
    }

    /// The velocity of the surface at `point` after the last write.
    fn velocity_at(&self, point: [f32; 3]) -> [f32; 3] {
        let arm = [point[0] - self.position[0], point[2] - self.position[2]];
        [
            self.linear[0] + self.angular * arm[1],
            self.linear[1],
            self.linear[2] - self.angular * arm[0],
        ]
    }

    /// Writes the pose at game time `time`, lasting `g` seconds since the last.
    fn advance(&mut self, scene: &mut Scene, time: f32, g: f32) {
        let phase = sin(self.frequency * time);
        let position: [f32; 3] =
            std::array::from_fn(|i| self.centre[i] + self.amplitude[i] * phase);
        let angle = self.spin * time;
        self.linear = std::array::from_fn(|i| (position[i] - self.position[i]) / g);
        self.angular = (angle - self.angle) / g;
        self.position = position;
        self.angle = angle;
        let pose = TestPose {
            translation: position,
            rotation: yaw(angle),
        };
        scene.world.insert(self.entity, pose).unwrap();
    }
}

/// The largest speed of any surface the body touched, from the scripts alone and the contacts'
/// points. A body's hits within one tick land on different points of a spinning obstacle, up to a
/// body's width apart, and the report keeps one of them: a spinning obstacle's speed gets the spin
/// times 0.3 m.
fn scripted_speed(scripts: &[Script], contacts: &[ThrustContact]) -> f32 {
    contacts
        .iter()
        .filter_map(|contact| {
            let script = scripts
                .iter()
                .find(|script| script.entity == contact.entity)?;
            Some(len(script.velocity_at(contact.point)) + script.angular.abs() * 0.3)
        })
        .fold(0.0, f32::max)
}

fn room(scene: &mut Scene, r: f32) {
    for (axis, sign) in [
        (0, 1.0),
        (0, -1.0),
        (1, 1.0),
        (1, -1.0),
        (2, 1.0),
        (2, -1.0_f32),
    ] {
        let mut at = [0.0; 3];
        at[axis] = sign * (r + 0.5);
        let mut half = [r + 1.0; 3];
        half[axis] = 0.5;
        scene.solid(at, wall(half), Body::new_static());
    }
}

fn fill_room(scene: &mut Scene, rng: &mut u64, flat: bool) {
    for _ in 0..8 {
        let at = [
            rnd(rng) * 10.0 - 5.0,
            if flat { 0.0 } else { rnd(rng) * 10.0 - 5.0 },
            rnd(rng) * 10.0 - 5.0,
        ];
        if len(at) < 2.5 {
            continue;
        }
        let shape = if rnd(rng) < 0.5 {
            Shape::Sphere { radius: 1.0 }
        } else {
            wall([1.0, 1.0, 0.3])
        };
        let solid = scene.solid(at, shape, Body::new_static());
        let pose = TestPose {
            translation: at,
            rotation: yaw(rnd(rng) * 3.0),
        };
        scene.world.insert(solid, pose).unwrap();
    }
}

struct Timing {
    name: &'static str,
    physics: fn(usize) -> f32,
    clock: fn(usize) -> f32,
}

const TIMINGS: [Timing; 4] = [
    Timing {
        name: "scale 1",
        physics: one,
        clock: one,
    },
    Timing {
        name: "physics 0.1",
        physics: |_| 0.1,
        clock: one,
    },
    Timing {
        name: "clock 0.5",
        physics: one,
        clock: |_| 0.5,
    },
    Timing {
        name: "switching",
        physics: |n| if (n / 7) % 2 == 0 { 1.0 } else { 0.2 },
        clock: |n| if (n / 5) % 2 == 0 { 1.0 } else { 0.5 },
    },
];

const MODES: [(&str, ThrustCollision); 4] = [
    ("slide", ThrustCollision::Slide),
    ("stop", ThrustCollision::Stop),
    ("bounce 0.9", ThrustCollision::Bounce { restitution: 0.9 }),
    ("bounce 1", ThrustCollision::Bounce { restitution: 1.0 }),
];

/// What holds the body in an energy room.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Space {
    Free,
    Locked,
    Sprung,
}

const ENERGY_TICKS: usize = 60;
const ENERGY_SEEDS: u64 = 30;

/// The speed a sprung tick of `g` seconds begins with, for a motor with no drag or thrust: the
/// in-plane speed, and the normal speed the documented formula gives from the body as it is.
fn sprung_entry(scene: &Scene, body: EntityId, spring: ThrustSpring, at: f32, g: f32) -> f32 {
    let v = scene
        .world
        .get::<Velocity>(body)
        .unwrap()
        .map_or([0.0; 3], |v| v.linear);
    let owed = scene
        .world
        .get::<ThrustMotorState>(body)
        .unwrap()
        .map_or(0.0, |s| s.remainder[1]);
    let x = ((scene.at(body)[1] - at) + owed).clamp(-spring.max_offset, spring.max_offset);
    let h = spring.response * g;
    let next = (v[1] / (1.0 + h) - spring.response * h * x / (1.0 + h)) / (1.0 + h);
    len([v[0], next, v[2]])
}

/// Runs one room and returns the largest amount by which a tick came over its bound (negative:
/// the least margin under it).
fn energy_room(
    seed: u64,
    collision: ThrustCollision,
    space: Space,
    timing: Option<&Timing>,
) -> f32 {
    let flat = space == Space::Locked;
    let mut rng = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    let mut scene = Scene::new();
    room(&mut scene, 6.0);
    fill_room(&mut scene, &mut rng, flat);
    let mut scripts = Vec::new();
    if timing.is_some() {
        let slider = wall([1.0, 1.0, 0.3]);
        scripts.push(Script::new(
            &mut scene,
            slider,
            [-3.5, 0.0, 3.0],
            [0.0, 0.0, 1.5],
            1.7,
            0.0,
        ));
        let bar = wall([2.0, 1.0, 0.3]);
        scripts.push(Script::new(
            &mut scene,
            bar,
            [3.0, 0.0, 3.0],
            [0.0; 3],
            0.0,
            2.5,
        ));
    }
    let mut motor = ThrustMotor {
        collision,
        turn_rate_deg: 180.0,
        ..passive()
    };
    if flat {
        motor = on_plane(motor);
    }
    let v = [
        rnd(&mut rng) * 80.0 - 40.0,
        if flat {
            0.0
        } else {
            rnd(&mut rng) * 80.0 - 40.0
        },
        rnd(&mut rng) * 80.0 - 40.0,
    ];
    let spring = (space == Space::Sprung).then(|| ThrustSpring {
        response: 0.5 + rnd(&mut rng) * 19.5,
        max_offset: 0.2 + rnd(&mut rng) * 2.8,
    });
    if let Some(spring) = spring {
        motor.plane = Some(ThrustPlane {
            axes: Plane::Xz,
            at: 0.0,
            spring: Some(spring),
        });
    }
    let shape = wall([0.6, 0.2, 0.9]);
    let body = scene.thrust_body([0.0; 3], shape, motor, v);
    scene.step();
    let intent = ThrustIntent {
        turn: ThrustTurn::Rates {
            pitch: 0.3,
            yaw: 0.8,
            roll: 0.2,
        },
        ..ThrustIntent::default()
    };
    let (mut previous, mut worst, mut time) = (len(v), f32::NEG_INFINITY, 0.0);
    let mut at = 0.0;
    for n in 0..ENERGY_TICKS {
        let (physics, clock) = timing.map_or((1.0, 1.0), |t| ((t.physics)(n), (t.clock)(n)));
        let g = scene.begin_scaled(clock);
        // In a moving room a sprung body's `at` swings a metre either side.
        if let (Some(spring), true) = (spring, timing.is_some()) {
            at = sin(2.0 * time);
            let mut motor = scene
                .world
                .get::<ThrustMotor>(body)
                .unwrap()
                .unwrap()
                .clone();
            motor.plane = Some(ThrustPlane {
                axes: Plane::Xz,
                at,
                spring: Some(spring),
            });
            scene.world.insert(body, motor).unwrap();
        }
        let entry = spring.map_or(previous, |spring| sprung_entry(&scene, body, spring, at, g));
        let report = scene.drive(body, intent);
        let fastest = scripted_speed(&scripts, &report.contacts);
        let bound = speed_bound(entry, 0.0, fastest) + 1e-2 + 1e-5 * previous;
        // With `at` still, contacts never add to what the spring stored at the start.
        if let (Some(spring), true) = (spring, timing.is_none()) {
            let stored = spring.response * spring.max_offset;
            assert!(
                report.speed * report.speed <= len(v) * len(v) + stored * stored + 1e-2,
                "seed {seed} tick {n}: {} m/s from {} with {stored} stored",
                report.speed,
                len(v)
            );
        }
        assert!(
            report.velocity.iter().all(|c| c.is_finite()),
            "seed {seed} tick {n}: velocity {:?}",
            report.velocity
        );
        assert!(
            scene.at(body).iter().all(|c| c.abs() <= 6.0),
            "seed {seed} tick {n}: left the room at {:?}",
            scene.at(body)
        );
        worst = worst.max(report.speed - bound);
        previous = report.speed;
        time += g;
        for script in &mut scripts {
            script.advance(&mut scene, time, g);
        }
        scene.physics().scale_time(physics).unwrap();
        scene.step();
    }
    worst
}

fn energy_arm(timing: Option<&Timing>) -> f32 {
    let mut worst = f32::NEG_INFINITY;
    for (name, collision) in MODES {
        for space in [Space::Free, Space::Locked, Space::Sprung] {
            for seed in 1..=ENERGY_SEEDS {
                let over = energy_room(seed, collision, space, timing);
                assert!(
                    over <= 0.0,
                    "{name}, {space:?}, seed {seed}, {}: a tick passed its bound by {over} m/s",
                    timing.map_or("static only", |t| t.name)
                );
                worst = worst.max(over);
            }
        }
    }

    worst
}

#[test]
fn thrust_static_rooms_never_add_speed() {
    energy_arm(None);
}

#[test]
fn thrust_moving_obstacles_add_at_most_their_surface_speed() {
    for timing in &TIMINGS {
        energy_arm(Some(timing));
    }
}

// ---------------------------------------------------------------------------------------------
// The family of scenes the review measured -389 m/s in, and the squeezes.

struct Watch {
    /// The fastest surface velocity of any obstacle the body can meet.
    fastest: f32,
    previous: f32,
    top: f32,
}

impl Watch {
    fn new(fastest: f32, previous: f32) -> Watch {
        Watch {
            fastest,
            previous,
            top: 0.0,
        }
    }

    fn tick(&mut self, what: &str, report: &ThrustReport) {
        let bound = speed_bound(self.previous, 0.0, self.fastest) + 1e-2;
        assert!(
            report.speed <= bound,
            "{what}: speed {} over its bound {bound}",
            report.speed
        );
        self.previous = report.speed;
        self.top = self.top.max(report.speed);
    }
}

fn child(scene: &mut Scene, of: EntityId, at: [f32; 3], shape: Shape) -> EntityId {
    let entity = scene.solid(at, shape, Body::new_kinematic());
    scene.world.insert(entity, ludion_ecs::Parent(of)).unwrap();
    entity
}

#[test]
fn thrust_a_motor_and_its_child_never_give_what_they_meet_more_speed() {
    let small = Shape::Sphere { radius: 0.2 };
    for with_child in [false, true] {
        let mut scene = Scene::tree();
        let a = scene.thrust_body([0.0; 3], sphere(), passive(), [0.0; 3]);
        let b = scene.thrust_body([4.0, 0.0, 0.0], sphere(), passive(), [-3.0, 0.0, 0.0]);
        if with_child {
            child(&mut scene, b, [-0.9, 0.0, 0.0], small.clone());
        }
        scene.step();
        let mut watch = Watch::new(0.0, 0.0);
        for _ in 0..180 {
            scene.begin();
            let report = scene.drive(a, coast());
            watch.tick("a resting motor beside another's hull", &report);
            if with_child {
                let mut at = scene.at(b);
                at[0] -= 3.0 * dt();
                scene.put(b, at);
            } else {
                scene.drive(b, coast());
            }
            scene.step();
        }
    }
    for velocity in [[0.0, 2.0, 0.0], [0.0, -2.0, 0.0], [2.0, 0.0, 0.0]] {
        let mut scene = Scene::tree();
        let a = scene.thrust_body([0.0, 0.51, 0.0], sphere(), passive(), [0.0; 3]);
        let floor = scene.solid(
            [0.0, -0.5, 0.0],
            wall([4.0, 0.5, 4.0]),
            Body::new_kinematic(),
        );
        scene.step();
        let mut at = [0.0, -0.5, 0.0];
        let mut watch = Watch::new(2.0, 0.0);
        for _ in 0..60 {
            scene.begin();
            for (c, v) in at.iter_mut().zip(velocity) {
                *c += v * dt();
            }
            scene.put(floor, at);
            let report = scene.drive(a, coast());
            watch.tick(&format!("a platform at {velocity:?}"), &report);
            scene.step();
        }
    }
    for with_child in [false, true] {
        let mut scene = Scene::tree();
        let a = scene.thrust_body([0.0; 3], sphere(), passive(), [2.0, 0.0, 0.0]);
        scene.solid(
            [0.8, 0.0, 0.0],
            small.clone(),
            Body::Rigid(Default::default()),
        );
        if with_child {
            child(&mut scene, a, [1.25, 0.0, 0.0], small.clone());
        }
        scene.step();
        let mut watch = Watch::new(0.0, 2.0);
        for _ in 0..60 {
            scene.begin();
            let report = scene.drive(a, coast());
            watch.tick("a motor with its own child beyond a free prop", &report);
            scene.step();
        }
    }
    let mut scene = Scene::tree();
    let a = scene.thrust_body([0.0; 3], sphere(), passive(), [2.0, 0.0, 0.0]);
    child(&mut scene, a, [0.6, 0.0, 0.0], small);
    scene.step();
    let mut watch = Watch::new(0.0, 2.0);
    for _ in 0..60 {
        scene.begin();
        let report = scene.drive(a, coast());
        watch.tick("a motor overlapping its own child", &report);
        scene.step();
    }
}

#[test]
fn thrust_three_walls_closing_at_once_add_at_most_the_fastest_walls_speed() {
    for (name, collision) in MODES {
        for flat in [false, true] {
            let mut motor = ThrustMotor {
                collision,
                ..passive()
            };
            if flat {
                motor = on_plane(motor);
            }
            let mut scene = Scene::new();
            let body = scene.thrust_body([0.0; 3], sphere(), motor, [0.0; 3]);
            let mut centres = Vec::new();
            for k in 0..3 {
                let theta = k as f32 * 2.0 * std::f32::consts::FRAC_PI_3;
                let outward = [cos(theta), 0.0, sin(theta)];
                let entity = scene.solid(
                    [2.0 * outward[0], 0.0, 2.0 * outward[2]],
                    wall([0.5, 5.0, 5.0]),
                    Body::new_kinematic(),
                );
                centres.push((entity, outward, theta));
            }
            scene.step();
            let mut watch = Watch::new(1.0, 0.0);
            for n in 0..70 {
                scene.begin();
                let reach = 2.0 - dt() * (n + 1) as f32;
                for (entity, outward, theta) in &centres {
                    let pose = TestPose {
                        translation: [reach * outward[0], 0.0, reach * outward[2]],
                        rotation: yaw(-theta),
                    };
                    scene.world.insert(*entity, pose).unwrap();
                }
                let report = scene.drive(body, coast());
                watch.tick(&format!("{name}, plane {flat}"), &report);
                scene.step();
            }
        }
    }
}

#[test]
fn thrust_a_wall_and_a_spinning_bar_together_add_at_most_their_surface_speeds() {
    for (name, collision) in MODES {
        let mut scene = Scene::new();
        room(&mut scene, 6.0);
        let motor = ThrustMotor {
            collision,
            ..passive()
        };
        let body = scene.thrust_body([0.0; 3], wall([0.6, 0.2, 0.9]), motor, [0.5, 0.0, 0.3]);
        let slider = wall([0.5, 5.0, 5.0]);
        let bar = wall([2.4, 1.0, 0.3]);
        let mut scripts = vec![
            Script::new(
                &mut scene,
                slider,
                [-3.0, 0.0, 0.0],
                [2.0, 0.0, 0.0],
                1.5,
                0.0,
            ),
            Script::new(&mut scene, bar, [3.0, 0.0, 0.0], [0.0; 3], 0.0, 2.0),
        ];
        scene.step();
        let (mut previous, mut time) = (len([0.5, 0.0, 0.3]), 0.0);
        for n in 0..300 {
            scene.begin();
            let report = scene.drive(body, coast());
            let bound =
                speed_bound(previous, 0.0, scripted_speed(&scripts, &report.contacts)) + 1e-2;
            assert!(
                report.speed <= bound,
                "{name} tick {n}: speed {} over its bound {bound}",
                report.speed
            );
            previous = report.speed;
            time += dt();
            for script in &mut scripts {
                script.advance(&mut scene, time, dt());
            }
            scene.step();
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Second review: a squeeze keeps the speed along the crease, a body beside a retreating wall
// follows it, a skipped call does not misread the clock, and one speed rule bounds every response.

fn kinematic_wall(scene: &mut Scene, at: [f32; 3], half: [f32; 3]) -> EntityId {
    scene.solid(at, wall(half), Body::new_kinematic())
}

/// Places `entity` at `at`, turned about `+Y` so that a wall on `+X` leans away from a body at the
/// origin ahead of it (toward `-Z`) for a positive `degrees` and toward it for a negative one.
fn put_turned(scene: &mut Scene, entity: EntityId, at: [f32; 3], degrees: f32) {
    let rotation = yaw((-degrees).to_radians());
    scene
        .world
        .insert(
            entity,
            TestPose {
                translation: at,
                rotation,
            },
        )
        .unwrap();
}

const SLIDE_AND_BOUNCE: [(&str, ThrustCollision); 2] = [
    ("slide", ThrustCollision::Slide),
    ("bounce 1", ThrustCollision::Bounce { restitution: 1.0 }),
];

/// Coasts at 10 m/s along `-Z` between a static wall and a parallel one, tilted by `tilt` degrees
/// (positive opens ahead), that closes at `closing` m/s. Returns the speed along and the distance.
fn press(flat: bool, collision: ThrustCollision, closing: f32, tilt: f32) -> (f32, f32, bool) {
    let mut scene = Scene::new();
    let mut motor = ThrustMotor {
        collision,
        ..coasting()
    };
    if flat {
        motor = on_plane(motor);
    }
    let body = scene.thrust_body([0.0; 3], sphere(), motor, [0.0, 0.0, -10.0]);
    let half = [0.5, 2.0, 40.0];
    scene.solid([-1.02, 0.0, 0.0], wall(half), Body::new_static());
    let mut x = 1.03;
    let moving = kinematic_wall(&mut scene, [x, 0.0, 0.0], half);
    put_turned(&mut scene, moving, [x, 0.0, 0.0], tilt);
    scene.step();
    let mut stuck = false;
    let mut velocity = [0.0; 3];
    for _ in 0..40 {
        scene.begin();
        x -= closing * dt();
        put_turned(&mut scene, moving, [x, 0.0, 0.0], tilt);
        let report = scene.drive(body, coast());
        stuck |= report.stuck;
        velocity = report.velocity;
        scene.step();
    }
    (-velocity[2], -scene.at(body)[2], stuck)
}

#[test]
fn thrust_a_body_coasting_between_walls_one_of_which_closes_keeps_its_speed_along() {
    for flat in [false, true] {
        for (name, collision) in SLIDE_AND_BOUNCE {
            for closing in [0.2, 1.0] {
                for tilt in [0.0, 3.0] {
                    let (speed, distance, _) = press(flat, collision, closing, tilt);
                    assert!(
                        speed >= 9.9 && distance >= 6.5,
                        "{name}, plane {flat}, wall closing {closing} m/s, opening by {tilt} deg: \
                         speed along {speed}, distance {distance}"
                    );
                }
            }
        }
    }
}

#[test]
fn thrust_a_body_pressed_by_walls_that_narrow_ahead_still_stops() {
    for flat in [false, true] {
        for (name, collision) in SLIDE_AND_BOUNCE {
            let (speed, distance, _) = press(flat, collision, 0.2, -1.0);
            assert!(
                speed < 1.0 && distance < 5.0,
                "{name}, plane {flat}: a wedge narrowing by 1 deg let the body through at \
                 {speed} m/s over {distance} m"
            );
        }
    }
}

/// A body coasting or thrusting down a tunnel whose two walls translate sideways together:
/// `clearance` per side, `lateral` m/s. Returns the distance, whether it was ever `stuck` and
/// the largest lag behind the tunnel's centre.
fn tunnel(
    collision: ThrustCollision,
    thrusting: bool,
    clearance: f32,
    lateral: f32,
) -> (f32, bool, f32) {
    let mut scene = Scene::new();
    let motor = on_plane(ThrustMotor {
        collision,
        ..if thrusting {
            ThrustMotor::default()
        } else {
            coasting()
        }
    });
    let start = if thrusting { 0.0 } else { -10.0 };
    let body = scene.thrust_body([0.0; 3], sphere(), motor, [0.0, 0.0, start]);
    let reach = 1.0 + clearance;
    let half = [0.5, 2.0, 90.0];
    let left = kinematic_wall(&mut scene, [-reach, 0.0, 0.0], half);
    let right = kinematic_wall(&mut scene, [reach, 0.0, 0.0], half);
    scene.step();
    let intent = ThrustIntent {
        linear: ThrustLinear::Axes {
            forward: if thrusting { 1.0 } else { 0.0 },
            right: 0.0,
            up: 0.0,
        },
        ..coast()
    };
    let (mut x, mut stuck, mut lag) = (0.0, false, 0.0_f32);
    for _ in 0..120 {
        scene.begin();
        x += lateral * dt();
        scene.put(left, [x - reach, 0.0, 0.0]);
        scene.put(right, [x + reach, 0.0, 0.0]);
        stuck |= scene.drive(body, intent).stuck;
        scene.step();
        lag = lag.max((scene.at(body)[0] - x).abs());
    }
    (-scene.at(body)[2], stuck, lag)
}

#[test]
fn thrust_a_tunnel_that_moves_sideways_costs_the_body_no_distance() {
    for (name, collision) in SLIDE_AND_BOUNCE {
        for thrusting in [false, true] {
            for clearance in [0.012, 0.02, 0.05] {
                let (still, ..) = tunnel(collision, thrusting, clearance, 0.0);
                for lateral in [0.5, 3.0, 6.0] {
                    let (distance, stuck, lag) = tunnel(collision, thrusting, clearance, lateral);
                    let case = format!(
                        "{name}, thrusting {thrusting}, clearance {clearance}, lateral {lateral}"
                    );
                    assert!(
                        distance >= 0.95 * still,
                        "{case}: {distance} m against {still} m in a still tunnel"
                    );
                    assert!(!stuck, "{case}: stuck");
                    assert!(
                        lag <= clearance + lateral * dt() + 1e-3,
                        "{case}: trailed the centre by {lag}"
                    );
                }
            }
        }
    }
}

#[test]
fn thrust_the_wall_a_body_keeps_pace_with_stops_dead() {
    for (half, speed) in [(0.5, 5.0), (0.1, 5.0), (0.05, 60.0), (0.5, 60.0)] {
        for (name, collision) in SLIDE_AND_BOUNCE {
            let mut scene = Scene::new();
            let motor = ThrustMotor {
                collision,
                ..coasting()
            };
            let body = scene.thrust_body([0.0; 3], sphere(), motor, [speed, 0.0, 0.0]);
            let mut x = 1.0 + SKIN;
            let slab = kinematic_wall(&mut scene, [x, 0.0, 0.0], [half, 5.0, 5.0]);
            scene.step();
            let mut deepest = f32::NEG_INFINITY;
            for tick in 0..90 {
                scene.begin();
                if tick < 30 {
                    x += speed * dt();
                }
                scene.put(slab, [x, 0.0, 0.0]);
                scene.drive(body, coast());
                scene.step();
                deepest = deepest.max(scene.at(body)[0] + 0.5 - (x - half));
            }
            assert!(
                deepest <= SKIN,
                "{name}, wall {half} thick at {speed} m/s: the body entered it by {deepest}"
            );
        }
    }
}

#[test]
fn thrust_a_body_at_rest_beside_a_wall_that_leaves_never_moves() {
    for speed in [1.0, 5.0] {
        for along in [0, 2] {
            let mut scene = Scene::new();
            let body = scene.thrust_body([0.0; 3], sphere(), coasting(), [0.0; 3]);
            let mut at = [1.0 + SKIN, 0.0, 0.0];
            let slab = kinematic_wall(&mut scene, at, [0.5, 5.0, 5.0]);
            scene.step();
            let start = scene.at(body).map(f32::to_bits);
            for tick in 0..60 {
                scene.begin();
                at[along] += speed * dt();
                scene.put(slab, at);
                let report = scene.drive(body, coast());
                scene.step();
                assert_eq!(report.velocity, [0.0; 3], "tick {tick}: velocity");
                assert_eq!(
                    scene.at(body).map(f32::to_bits),
                    start,
                    "tick {tick}: a wall at {speed} m/s along axis {along} moved the body"
                );
            }
        }
    }
}

#[test]
fn thrust_a_skipped_call_after_slow_motion_reads_the_wall_at_its_true_speed() {
    for skip in [0_usize, 1, 11, 12, 13, 14] {
        let mut scene = Scene::new();
        let body = scene.thrust_body([0.0; 3], sphere(), coasting(), [0.0; 3]);
        let mut x = -1.2;
        let slab = kinematic_wall(&mut scene, [x, 0.0, 0.0], [0.5, 5.0, 5.0]);
        scene.step();
        let mut top = 0.0_f32;
        let mut go = |scene: &mut Scene, clock: f32, call: bool| {
            let g = scene.begin_scaled(clock);
            x += 1.0 * g;
            scene.put(slab, [x, 0.0, 0.0]);
            if call {
                top = top.max(scene.drive(body, coast()).speed);
            }
            scene.step();
        };
        for _ in 0..5 {
            go(&mut scene, 0.1, true);
        }
        for _ in 0..skip {
            go(&mut scene, 1.0, false);
        }
        for _ in 0..40 {
            go(&mut scene, 1.0, true);
        }
        assert!(
            top <= 1.02,
            "{skip} ticks without a call after slow motion: the wall at 1 m/s moved the body at {top}"
        );
    }
}

#[test]
fn thrust_a_bounce_between_closing_walls_never_passes_the_larger_of_its_limit_and_the_start() {
    for restitution in [1.0, 0.95, 0.9] {
        for (closing, clearance) in [(1.0_f32, 0.05_f32), (2.0, 0.05), (2.0, 0.3)] {
            for drag in [0.0, 0.5] {
                let mut scene = Scene::new();
                let motor = on_plane(ThrustMotor {
                    collision: ThrustCollision::Bounce { restitution },
                    drag,
                    grip: drag,
                    ..ThrustMotor::default()
                });
                let body = scene.thrust_body([0.0; 3], sphere(), motor, [8.0, 0.0, 0.0]);
                let half = [0.5, 2.0, 20.0];
                let (mut l, mut r) = (-2.5_f32, 2.5_f32);
                let left = kinematic_wall(&mut scene, [l, 0.0, 0.0], half);
                let right = kinematic_wall(&mut scene, [r, 0.0, 0.0], half);
                scene.step();
                let limit = ThrustMotor::default().max_speed.max(8.0);
                let mut top = 0.0_f32;
                for _ in 0..120 {
                    scene.begin();
                    if r - l > 2.0 + clearance {
                        l += closing * dt();
                        r -= closing * dt();
                    }
                    scene.put(left, [l, 0.0, 0.0]);
                    scene.put(right, [r, 0.0, 0.0]);
                    top = top.max(scene.drive(body, coast()).speed);
                    scene.step();
                }
                assert!(
                    top <= limit + 1e-3,
                    "drag {drag}, bounce {restitution}, walls {closing} m/s to {clearance} m: \
                     top speed {top} over {limit}"
                );
            }
        }
    }
}

#[test]
fn thrust_a_motor_with_a_speed_limit_of_zero_between_oscillating_walls_never_passes_the_start_or_walls()
 {
    let motor = on_plane(ThrustMotor {
        collision: ThrustCollision::Bounce { restitution: 1.0 },
        max_speed: 0.0,
        acceleration: 0.0,
        ..coasting()
    });
    let mut scene = Scene::new();
    let body = scene.thrust_body([0.0; 3], sphere(), motor, [0.5, 0.0, 0.0]);
    let half = [0.5, 2.0, 20.0];
    let left = kinematic_wall(&mut scene, [-2.5, 0.0, 0.0], half);
    let right = kinematic_wall(&mut scene, [2.5, 0.0, 0.0], half);
    scene.step();
    // Each wall travels 1.49 m in and back at 1 m/s, leaving the body 0.02 m of room at the closest.
    let (mut reach, mut direction, mut top) = (0.0_f32, 1.0_f32, 0.0_f32);
    for _ in 0..3000 {
        scene.begin();
        reach += direction * dt();
        if reach >= 1.49 || reach <= 0.0 {
            direction = -direction;
        }
        scene.put(left, [-2.5 + reach, 0.0, 0.0]);
        scene.put(right, [2.5 - reach, 0.0, 0.0]);
        top = top.max(scene.drive(body, coast()).speed);
        scene.step();
    }
    assert!(
        top <= 1.0 + 1e-3,
        "top speed {top} over max(start 0.5, wall 1)"
    );
}

#[test]
fn thrust_a_body_carried_by_a_closing_wall_at_its_limit_is_not_launched() {
    let mut scene = Scene::new();
    let motor = on_plane(ThrustMotor {
        collision: ThrustCollision::Bounce { restitution: 1.0 },
        max_speed: 20.0,
        ..coasting()
    });
    let body = scene.thrust_body([0.0; 3], sphere(), motor, [0.0, 0.0, -20.0]);
    let slab = kinematic_wall(&mut scene, [1.03, 0.0, 0.0], [0.5, 2.0, 40.0]);
    scene.step();
    let mut x = 1.03;
    let (mut top, mut sideways) = (0.0_f32, 0.0_f32);
    let mut last = [0.0; 3];
    for _ in 0..40 {
        scene.begin();
        x -= 3.0 * dt();
        scene.put(slab, [x, 0.0, 0.0]);
        let report = scene.drive(body, coast());
        top = top.max(report.speed);
        sideways = report.velocity[0];
        last = report.velocity;
        scene.step();
    }
    assert!(top <= 20.0 + 1e-3, "top speed {top} over the limit of 20");
    assert!(
        (sideways + 3.0).abs() < 0.2,
        "the wall carries the body at {sideways}, not -3 m/s"
    );
    assert!(last[2] < -19.0, "the body stopped moving along: {last:?}");
}

#[test]
fn thrust_a_resting_body_is_pushed_by_another_motors_child_at_velocity_zero() {
    let mut scene = Scene::tree();
    let a = scene.thrust_body([0.0; 3], sphere(), coasting(), [0.0; 3]);
    let b = scene.thrust_body([4.0, 0.0, 0.0], sphere(), coasting(), [-3.0, 0.0, 0.0]);
    child(
        &mut scene,
        b,
        [-0.9, 0.0, 0.0],
        Shape::Sphere { radius: 0.2 },
    );
    scene.step();
    let start = scene.at(a);
    for tick in 0..180 {
        scene.begin();
        let report = scene.drive(a, coast());
        assert_eq!(
            report.velocity, [0.0; 3],
            "tick {tick}: the resting body gained speed"
        );
        scene.drive(b, coast());
        scene.step();
    }
    assert_ne!(scene.at(a), start, "the child's overlap pushed the body");
}

// ---------------------------------------------------------------------------------------------
// Third review: obstacle speeds read from positions far from the origin, and a wall faster than
// the body's own limit.

/// A square duct of four kinematic walls that move as one across its axis, and a body coasting down
/// it at 10 m/s.
#[derive(Clone, Copy)]
struct Duct {
    /// Where the body starts.
    base: [f32; 3],
    rotation: [f32; 4],
    /// The walls' speed on the two cross axes.
    drift: [f32; 2],
    /// Free space per side.
    clearance: f32,
    /// How far along the duct the walls' centres are from the body; they still reach behind it.
    offset: f32,
}

/// Coasts down `duct` for `ticks` ticks. Returns the distance along it and whether the body was
/// ever `stuck`.
fn coast_down(collision: ThrustCollision, duct: &Duct, ticks: usize) -> (f32, bool) {
    let &Duct {
        base,
        rotation,
        drift,
        clearance,
        offset,
    } = duct;
    let mut scene = Scene::new();
    let motor = ThrustMotor {
        collision,
        ..coasting()
    };
    let world = |p: [f32; 3]| {
        let p = quat_rotate(rotation, p);
        std::array::from_fn(|i| base[i] + p[i])
    };
    let axis = quat_rotate(rotation, [0.0, 0.0, -1.0]);
    let body = scene.thrust_body(base, sphere(), motor, axis.map(|c| c * 10.0));
    let reach = 1.0 + clearance;
    let thin = [0.5, 3.0, 40.0 + offset];
    let flat = [3.0, 0.5, 40.0 + offset];
    let defs = [
        ([-reach, 0.0, offset], thin),
        ([reach, 0.0, offset], thin),
        ([0.0, -reach, offset], flat),
        ([0.0, reach, offset], flat),
    ];
    let place = |scene: &mut Scene, wall: EntityId, at: [f32; 3]| {
        let pose = TestPose {
            translation: at,
            rotation,
        };
        scene.world.insert(wall, pose).unwrap();
    };
    let walls: Vec<EntityId> = defs
        .iter()
        .map(|(p, half)| {
            let wall = kinematic_wall(&mut scene, world(*p), *half);
            place(&mut scene, wall, world(*p));
            wall
        })
        .collect();
    scene.step();
    let mut stuck = false;
    let mut shift = [0.0; 2];
    for _ in 0..ticks {
        scene.begin();
        shift = [shift[0] + drift[0] * dt(), shift[1] + drift[1] * dt()];
        for (wall, (p, _)) in walls.iter().zip(&defs) {
            let at = world([p[0] + shift[0], p[1] + shift[1], p[2]]);
            place(&mut scene, *wall, at);
        }
        stuck |= scene.drive(body, coast()).stuck;
        scene.step();
    }
    let at = scene.at(body);
    (dot(std::array::from_fn(|i| at[i] - base[i]), axis), stuck)
}

/// The same duct standing still and moving: `None` when the moving one costs the body no distance.
fn lost(collision: ThrustCollision, duct: &Duct, ticks: usize) -> Option<String> {
    let still = Duct {
        drift: [0.0; 2],
        ..*duct
    };
    let (expected, _) = coast_down(collision, &still, ticks);
    let (distance, stuck) = coast_down(collision, duct, ticks);
    (distance < 0.95 * expected || stuck)
        .then(|| format!("{distance} m against {expected} m, stuck {stuck}"))
}

#[test]
fn thrust_a_duct_that_moves_on_both_cross_axes_costs_the_body_no_distance() {
    // 30 degrees about the duct's moving diagonal puts every wall normal off the world axes.
    let half = 15.0_f32.to_radians();
    let turned = [
        sin(half) * std::f32::consts::FRAC_1_SQRT_2,
        sin(half) * std::f32::consts::FRAC_1_SQRT_2,
        0.0,
        cos(half),
    ];
    let mut failures = Vec::new();
    for (name, collision) in SLIDE_AND_BOUNCE {
        for (turn, rotation) in [("straight", [0.0, 0.0, 0.0, 1.0]), ("turned", turned)] {
            for far in [0.0, 1000.0, 50_000.0] {
                let duct = Duct {
                    base: [far; 3],
                    rotation,
                    drift: [3.0; 2],
                    clearance: 0.02,
                    offset: 0.0,
                };
                if let Some(how) = lost(collision, &duct, 120) {
                    failures.push(format!("{name}, {turn}, at {far} m: {how}"));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

const FAR: f32 = 50_000.0;

/// A body driven for 120 ticks into the static corner of `planes` walls, on `+X`, `-Z` and `+Y`,
/// [`FAR`] from the origin on every axis. Returns, per tick, the smallest clearance it has from
/// any of them and its speed.
fn corner_far(collision: ThrustCollision, planes: usize) -> Vec<(f32, f32)> {
    let mut scene = Scene::new();
    let motor = ThrustMotor {
        collision,
        strafe_acceleration: 20.0,
        lift_acceleration: 20.0,
        ..ThrustMotor::default()
    };
    let base = [FAR; 3];
    let body = scene.thrust_body(base, sphere(), motor, [0.0; 3]);
    let sides = [(0, 1.0), (2, -1.0), (1, 1.0_f32)];
    let faces: Vec<(usize, f32, f32)> = sides[..planes]
        .iter()
        .map(|&(axis, side)| {
            let mut centre = base;
            centre[axis] += side * 2.0;
            let mut half = [6.0; 3];
            half[axis] = 0.5;
            scene.solid(centre, wall(half), Body::new_static());
            (axis, side, centre[axis] - side * 0.5)
        })
        .collect();
    scene.step();
    let intent = ThrustIntent {
        linear: ThrustLinear::Axes {
            forward: 1.0,
            right: 1.0,
            up: if planes > 2 { 1.0 } else { 0.0 },
        },
        ..coast()
    };
    (0..120)
        .map(|_| {
            scene.begin();
            let speed = scene.drive(body, intent).speed;
            scene.step();
            let at = scene.at(body);
            let clearance = faces
                .iter()
                .map(|&(axis, side, face)| side * (face - at[axis]) - 0.5)
                .fold(f32::INFINITY, f32::min);
            (clearance, speed)
        })
        .collect()
}

/// A position rounds to 3.9 mm steps out there, so a tick may end one step from a face while the
/// body settles (three planes, sliding, does once) before depenetration restores the skin. A
/// thrusting body with restitution 1 rebounds for as long as it is driven, so only a sliding one
/// is asked to come to rest.
#[test]
fn thrust_a_body_driven_into_a_corner_far_from_the_origin_stays_out() {
    let motor = ThrustMotor::default();
    let skin = motor.skin_width;
    let position_step = FAR.next_up() - FAR;
    for (name, collision) in SLIDE_AND_BOUNCE {
        for planes in [2, 3] {
            let ticks = corner_far(collision, planes);
            for (tick, &(clearance, speed)) in ticks.iter().enumerate() {
                let case = format!("{name}, {planes} planes, tick {tick}");
                assert!(
                    clearance >= position_step,
                    "{case}: clearance {clearance}, speed {speed}"
                );
                assert!(
                    speed <= motor.max_speed + 1e-3,
                    "{case}: speed {speed} over the limit"
                );
                if tick >= 60 && collision == ThrustCollision::Slide {
                    assert!(
                        clearance >= skin / 2.0 && speed < 1e-3,
                        "{case}: not at rest, clearance {clearance}, speed {speed}"
                    );
                }
            }
        }
    }
}

#[test]
fn thrust_a_wall_faster_than_the_limit_carries_the_body_at_its_speed() {
    for (name, collision) in SLIDE_AND_BOUNCE {
        let mut scene = Scene::new();
        let motor = ThrustMotor {
            collision,
            max_speed: 5.0,
            ..coasting()
        };
        let body = scene.thrust_body([0.0; 3], sphere(), motor, [0.0; 3]);
        let mut x = -1.2;
        let slab = kinematic_wall(&mut scene, [x, 0.0, 0.0], [0.5, 5.0, 5.0]);
        scene.step();
        let (mut top, mut last) = (0.0_f32, 0.0);
        for _ in 0..60 {
            scene.begin();
            x += 12.0 * dt();
            scene.put(slab, [x, 0.0, 0.0]);
            let report = scene.drive(body, coast());
            top = top.max(report.speed);
            last = report.velocity[0];
            scene.step();
        }
        assert!(
            (last - 12.0).abs() <= 0.24 && top <= 12.0 + 1e-2,
            "{name}: a wall at 12 m/s left the body at {last} m/s, top {top}"
        );
    }
}

// ---------------------------------------------------------------------------------------------
// Fourth review: walls that move as one at any angle and distance, and a corner far from the origin.

/// A duct turned, drifting and placed at random, with a component of its position `far` metres
/// from the origin.
fn random_duct(seed: u64, far: f32) -> Duct {
    let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    for _ in 0..5 {
        rnd(&mut state);
    }
    let raw: [f32; 4] = std::array::from_fn(|_| rnd(&mut state) - 0.5);
    let norm = raw.iter().map(|c| c * c).sum::<f32>().sqrt();
    let mut signed = || rnd(&mut state).mul_add(2.0, -1.0);
    let (x, y, z) = (signed(), signed(), signed().signum());
    let drift = [signed(), signed()].map(|c| c.signum() * (1.0 + 5.0 * c.abs()));
    Duct {
        base: [far * x, far * y, far * z],
        rotation: raw.map(|c| c / norm),
        drift,
        clearance: 0.02 + 0.02 * rnd(&mut state),
        offset: 0.0,
    }
}

const DUCTS: u64 = 60;
const DUCT_TICKS: usize = 60;

#[test]
fn thrust_random_ducts_that_move_as_one_cost_the_body_no_distance_at_any_distance() {
    let mut failures = Vec::new();
    for far in [100.0, 1000.0, 10_000.0, 50_000.0] {
        let lost: Vec<u64> = (1..=DUCTS)
            .filter(|&seed| {
                lost(ThrustCollision::Slide, &random_duct(seed, far), DUCT_TICKS).is_some()
            })
            .collect();
        if !lost.is_empty() {
            failures.push(format!(
                "at {far} m: {} of {DUCTS}, seeds {lost:?}",
                lost.len()
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The walls' own positions round, not only the body's: here the body is at the origin and the
/// walls' centres are 300 m away.
#[test]
fn thrust_a_duct_with_far_centred_walls_costs_the_body_no_distance() {
    let duct = Duct {
        offset: 300.0,
        ..random_duct(FAR_CENTRED_SEED, 0.0)
    };
    assert_eq!(lost(ThrustCollision::Slide, &duct, 120), None);
}

const FAR_CENTRED_SEED: u64 = 3;

/// The greatest depth past either face of a body driven for `WEDGE_TICKS` ticks into a 30 degree
/// corner [`FAR`] from the origin, whose two kinematic walls close 0.2 m along their normals and
/// open again every two seconds or so.
fn wedge_depth_far(collision: ThrustCollision) -> f32 {
    let mut scene = Scene::new();
    let motor = ThrustMotor {
        collision,
        strafe_acceleration: 20.0,
        lift_acceleration: 20.0,
        ..ThrustMotor::default()
    };
    let base = [FAR; 3];
    let body = scene.thrust_body(base, sphere(), motor, [3.0, 0.0, -10.0]);
    let half = 15.0_f32.to_radians();
    let walls: Vec<_> = [1.0_f32, -1.0]
        .iter()
        .map(|&side| {
            let inward = [-side * cos(half), 0.0, sin(half)];
            // The offset from `base` stays separate, so each pose rounds once, at its distance.
            let rest = inward.map(|c| -1.5 * c);
            let at = std::array::from_fn(|i| base[i] + rest[i]);
            let rotation = yaw(side * half);
            let slab = kinematic_wall(&mut scene, at, [0.5, 30.0, 60.0]);
            let pose = TestPose {
                translation: at,
                rotation,
            };
            scene.world.insert(slab, pose).unwrap();
            (slab, inward, rest, rotation)
        })
        .collect();
    scene.step();
    let intent = ThrustIntent {
        linear: ThrustLinear::Axes {
            forward: 1.0,
            right: 0.3,
            up: 0.0,
        },
        ..coast()
    };
    let (mut time, mut depth) = (0.0, 0.0_f32);
    for _ in 0..WEDGE_TICKS {
        scene.begin();
        time += dt();
        let closed = 0.1 * (1.0 - cos(3.0 * time));
        for &(slab, inward, rest, rotation) in &walls {
            let pose = TestPose {
                translation: std::array::from_fn(|i| base[i] + (rest[i] + inward[i] * closed)),
                rotation,
            };
            scene.world.insert(slab, pose).unwrap();
        }
        scene.drive(body, intent);
        scene.step();
        let at = scene.at(body);
        for &(slab, inward, ..) in &walls {
            let centre = scene.at(slab);
            let clearance = dot(std::array::from_fn(|i| at[i] - centre[i]), inward) - 1.0;
            depth = depth.max(-clearance);
        }
    }
    depth
}

const WEDGE_TICKS: usize = 600;

/// A body stops a skin short of a face and a position rounds to one step, so a tick can end at
/// most one step past it, however fast the walls close. A wall's speed is what keeps it there: a
/// solve that takes a broken plane for rounding lets the body through.
#[test]
fn thrust_a_body_driven_into_a_sharp_corner_far_from_the_origin_stays_at_the_faces() {
    let limit = FAR.next_up() - FAR;
    for (name, collision) in SLIDE_AND_BOUNCE {
        let depth = wedge_depth_far(collision);
        assert!(
            depth <= limit,
            "{name}: {depth} m past a face, limit {limit} m"
        );
    }
}
