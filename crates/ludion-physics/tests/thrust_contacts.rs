//! `move_thrust` against the physics world: the sweep, depenetration, the slide, stop and bounce
//! responses, corners, shapes, planes, moving obstacles and the report. Each test calls the verb
//! between ticks of a world that has `install`'s systems.

#[allow(dead_code)]
mod common;

use common::TestPose;
use ludion_core::ids::EntityId;
use ludion_core::math::{cos, euler_xyz_degrees_to_quat, exp, sin};
use ludion_core::time::{FrameIndex, GameClock, TickRate};
use ludion_ecs::{Schedule, SystemCtx, SystemPanic, World};
use ludion_physics::{
    CollisionLayers, IgnoreCollisions, NoParent, PhysicsSettings, PhysicsSpace, SurfaceId,
    SurfaceTable, SurfaceTag, ThrustCollision, ThrustIntent, ThrustLinear, ThrustMotor,
    ThrustPlane, ThrustReport, ThrustTurn, install, move_thrust,
};
use ludion_spatial::{Body, Collider, CompoundPart, Plane, RigidBody, Shape, Velocity};

const SKIN: f32 = 0.01;

fn dt() -> f32 {
    #[allow(clippy::cast_possible_truncation)]
    let dt = TickRate::DEFAULT.seconds_per_tick() as f32;
    dt
}

struct Rig {
    world: World,
    schedule: Schedule,
    frame: u64,
    body: EntityId,
}

fn sphere(radius: f32) -> Shape {
    Shape::Sphere { radius }
}

fn cuboid(half: [f32; 3]) -> Shape {
    Shape::Box { half_extents: half }
}

/// A body that coasts: no drag, no grip, so a velocity the test writes is the velocity it keeps.
fn coasting() -> ThrustMotor {
    ThrustMotor {
        drag: 0.0,
        grip: 0.0,
        max_speed: 400.0,
        ..ThrustMotor::default()
    }
}

fn rig(shape: Shape, motor: ThrustMotor, pose: TestPose) -> Rig {
    rig_with(shape, motor, pose, free_space())
}

fn free_space() -> PhysicsSettings {
    PhysicsSettings {
        gravity: [0.0; 3],
        ..PhysicsSettings::new(PhysicsSpace::Free)
    }
}

fn rig_with(shape: Shape, motor: ThrustMotor, pose: TestPose, settings: PhysicsSettings) -> Rig {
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
    install::<TestPose, NoParent>(&mut schedule, settings);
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

    /// One tick of `entity` with `intent`: the move, then the step.
    fn drive(&mut self, intent: ThrustIntent) -> ThrustReport {
        self.world.resource_mut::<GameClock>().unwrap().advance();
        let report = move_thrust::<TestPose>(&mut self.world, self.body, intent).expect("moves");
        self.run();
        report
    }

    fn drive_n(&mut self, ticks: usize, intent: ThrustIntent) -> ThrustReport {
        let mut last = ThrustReport::default();
        for _ in 0..ticks {
            last = self.drive(intent);
        }
        last
    }

    /// Spawns a collider and steps once so the solver has it.
    fn collider(&mut self, pose: TestPose, collider: Collider) -> EntityId {
        let entity = self.world.spawn();
        self.world.insert(entity, pose).unwrap();
        self.world.insert(entity, collider).unwrap();
        self.tick();
        entity
    }

    fn wall(&mut self, at: [f32; 3], half: [f32; 3]) -> EntityId {
        self.collider(
            TestPose::at(at),
            Collider {
                shape: cuboid(half),
                body: Body::new_static(),
                layer: None,
                sensor: false,
            },
        )
    }

    fn pose(&self) -> TestPose {
        *self.world.get::<TestPose>(self.body).unwrap().unwrap()
    }

    fn at(&self) -> [f32; 3] {
        self.pose().translation
    }

    fn velocity(&self) -> [f32; 3] {
        self.world
            .get::<Velocity>(self.body)
            .unwrap()
            .map_or([0.0; 3], |v| v.linear)
    }

    fn set_velocity(&mut self, linear: [f32; 3]) {
        let velocity = Velocity {
            linear,
            angular: [0.0; 3],
        };
        self.world.insert(self.body, velocity).unwrap();
    }
}

fn coast() -> ThrustIntent {
    ThrustIntent::default()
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

fn yaw(rate: f32) -> ThrustIntent {
    ThrustIntent {
        turn: ThrustTurn::Rates {
            pitch: 0.0,
            yaw: rate,
            roll: 0.0,
        },
        ..ThrustIntent::default()
    }
}

fn bits(v: [f32; 3]) -> [u32; 3] {
    v.map(f32::to_bits)
}

fn length(v: [f32; 3]) -> f32 {
    (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// A wall across the way: its face at `z = -5`, facing the body that starts at the origin.
fn front_wall(rig: &mut Rig) -> EntityId {
    rig.wall([0.0, 0.0, -6.0], [50.0, 50.0, 1.0])
}

const FACE_Z: f32 = -5.0;

#[test]
fn thrust_head_on_into_a_wall_stops_a_skin_short_and_keeps_no_speed() {
    let motor = ThrustMotor {
        max_speed: 20.0,
        ..ThrustMotor::default()
    };
    let mut rig = rig(sphere(0.5), motor.clone(), TestPose::default());
    let wall = front_wall(&mut rig);
    let mut before = 0.0;
    let mut hit = None;
    for _ in 0..600 {
        let report = rig.drive(thrust(1.0));
        if let Some(contact) = report.contacts.first() {
            hit = Some((before, *contact));
            break;
        }
        before = report.speed;
    }
    let (before, contact) = hit.expect("the body reaches the wall");
    let k = motor.drag;
    let decay = exp(-k * dt());
    let expected = (before * decay + motor.acceleration * (1.0 - decay) / k).min(motor.max_speed);
    assert!(
        (contact.impact_speed - expected).abs() < 1e-3,
        "{} vs {expected}",
        contact.impact_speed
    );
    assert_eq!(contact.entity, wall);
    assert!(dot(contact.normal, [0.0, 0.0, 1.0]) > 0.999, "{contact:?}");
    for _ in 0..10 {
        let report = rig.drive(thrust(1.0));
        assert_eq!(report.velocity, [0.0; 3], "no speed is kept into the wall");
        assert!(!report.contacts.is_empty(), "a pressed wall is reported");
    }
    let gap = rig.at()[2] - 0.5 - FACE_Z;
    assert!((SKIN..=2.0 * SKIN).contains(&gap), "gap {gap}");
    assert_eq!(rig.velocity(), [0.0; 3]);
}

#[test]
fn thrust_a_slide_keeps_the_speed_along_the_wall() {
    let mut rig = rig(sphere(0.5), coasting(), TestPose::default());
    front_wall(&mut rig);
    rig.set_velocity([4.0, 0.0, -4.0]);
    let report = rig.drive_n(120, coast());
    assert!((report.velocity[0] - 4.0).abs() < 1e-3, "{report:?}");
    assert!(report.velocity[2].abs() < 1e-4, "{report:?}");
    assert!(rig.at()[0] > 6.0, "it kept sliding: {:?}", rig.at());
    assert!(rig.at()[2] - 0.5 - FACE_Z >= SKIN * 0.99);
}

/// Two wall faces meeting at `interior_deg` around the corner point `(5, 0, -5)`: the first is the
/// plane `z = -5`; the second is rotated so the free wedge between them is `interior_deg` wide.
fn corner(rig: &mut Rig, interior_deg: f32) {
    front_wall(rig);
    let between = 180.0 - interior_deg;
    let turn = -between;
    let rotation = euler_xyz_degrees_to_quat([0.0, turn, 0.0]);
    let normal = [sin(turn.to_radians()), 0.0, cos(turn.to_radians())];
    let centre = [5.0 - normal[0] * 2.0, 0.0, -5.0 - normal[2] * 2.0];
    rig.collider(
        TestPose {
            translation: centre,
            rotation,
        },
        Collider {
            shape: cuboid([50.0, 50.0, 2.0]),
            body: Body::new_static(),
            layer: None,
            sensor: false,
        },
    );
}

fn settles_in_a_corner(interior_deg: f32) {
    let mut rig = rig(sphere(0.5), coasting(), TestPose::default());
    corner(&mut rig, interior_deg);
    rig.set_velocity([4.0, 0.0, -4.0]);
    rig.drive_n(120, coast());
    let mut poses = Vec::new();
    for _ in 0..20 {
        let report = rig.drive(coast());
        assert!(length(report.velocity) < 1e-3, "{report:?}");
        poses.push(bits(rig.at()));
    }
    assert!(poses.windows(2).all(|w| w[0] == w[1]), "the pose jitters");
}

#[test]
fn thrust_a_right_angle_corner_stops_the_body_without_jitter() {
    settles_in_a_corner(90.0);
}

#[test]
fn thrust_a_sixty_degree_corner_stops_the_body_without_jitter() {
    settles_in_a_corner(60.0);
}

#[test]
fn thrust_stop_loses_all_motion_at_the_first_contact() {
    let motor = ThrustMotor {
        collision: ThrustCollision::Stop,
        ..coasting()
    };
    let mut rig = rig(sphere(0.5), motor, TestPose::default());
    front_wall(&mut rig);
    rig.set_velocity([4.0, 0.0, -4.0]);
    let report = rig.drive_n(120, coast());
    assert_eq!(report.velocity, [0.0; 3]);
    assert!(rig.at()[0] < 5.0, "no slide along the wall: {:?}", rig.at());
}

#[test]
fn thrust_bounce_returns_the_restitution_share_of_the_speed() {
    for restitution in [0.0_f32, 0.5, 1.0] {
        let motor = ThrustMotor {
            collision: ThrustCollision::Bounce { restitution },
            ..coasting()
        };
        let mut rig = rig(sphere(0.5), motor, TestPose::default());
        front_wall(&mut rig);
        rig.set_velocity([0.0, 0.0, -10.0]);
        let mut bounced = None;
        for _ in 0..60 {
            let report = rig.drive(coast());
            if !report.contacts.is_empty() {
                bounced = Some(report);
                break;
            }
        }
        let report = bounced.expect("the body reaches the wall");
        let out = report.velocity[2];
        assert!(
            (out - restitution * 10.0).abs() < 1e-3,
            "e {restitution}: {out}"
        );
        assert!((report.contacts[0].impact_speed - 10.0).abs() < 1e-3);
    }
}

#[test]
fn thrust_pressing_on_a_wall_with_a_bounce_does_not_chatter() {
    let motor = ThrustMotor {
        collision: ThrustCollision::Bounce { restitution: 0.8 },
        ..ThrustMotor::default()
    };
    let mut rig = rig(sphere(0.5), motor, TestPose::default());
    front_wall(&mut rig);
    rig.drive_n(300, thrust(1.0));
    let mut lowest = f32::MAX;
    let mut highest = f32::MIN;
    for _ in 0..120 {
        rig.drive(thrust(1.0));
        let z = rig.at()[2];
        lowest = lowest.min(z);
        highest = highest.max(z);
        assert!(rig.velocity()[2].abs() < 1.0, "{:?}", rig.velocity());
    }
    assert!(highest - lowest < SKIN, "chatter {}", highest - lowest);
}

fn passes_a_thin_wall(shape: Shape) {
    let mut rig = rig(shape, coasting(), TestPose::default());
    rig.wall([0.0, 0.0, -10.0], [20.0, 20.0, 0.05]);
    rig.set_velocity([0.0, 0.0, -200.0]);
    rig.drive_n(6, coast());
    assert!(rig.at()[2] > -9.9, "tunnelled: {:?}", rig.at());
}

#[test]
fn thrust_no_shape_tunnels_through_a_thin_wall_at_two_hundred_metres_a_second() {
    let hull = Shape::Convex {
        points: vec![
            [0.5, 0.0, 0.0],
            [-0.5, 0.0, 0.0],
            [0.0, 0.5, 0.0],
            [0.0, -0.5, 0.0],
            [0.0, 0.0, 0.5],
            [0.0, 0.0, -0.5],
        ],
    };
    for shape in [
        sphere(0.5),
        cuboid([0.5, 0.5, 0.5]),
        Shape::Capsule {
            half_height: 0.4,
            radius: 0.3,
        },
        Shape::Cylinder {
            half_height: 0.5,
            radius: 0.4,
        },
        hull,
    ] {
        passes_a_thin_wall(shape);
    }
}

#[test]
fn thrust_a_compound_stops_at_the_part_that_hits_first() {
    let part = |z: f32| CompoundPart {
        shape: sphere(0.4),
        translation: [0.0, 0.0, z],
        rotation: [0.0; 3],
    };
    let shape = Shape::Compound {
        parts: vec![part(2.0), part(-2.0)],
    };
    let mut rig = rig(shape, coasting(), TestPose::default());
    front_wall(&mut rig);
    rig.set_velocity([0.0, 0.0, -10.0]);
    let report = rig.drive_n(60, coast());
    assert_eq!(report.velocity, [0.0; 3]);
    let gap = rig.at()[2] - 2.0 - 0.4 - FACE_Z;
    assert!((SKIN * 0.99..=2.0 * SKIN).contains(&gap), "gap {gap}");
}

/// A long box (nose along `-Z`) beside the wall faces at `x = ±(0.25 + gap)`.
fn long_box_rig(walls: &[f32]) -> (Rig, Vec<EntityId>) {
    let motor = ThrustMotor {
        turn_rate_deg: 120.0,
        ..coasting()
    };
    let mut rig = rig(cuboid([0.25, 0.25, 2.0]), motor, TestPose::default());
    let ids = walls
        .iter()
        .map(|side| rig.wall([side * (0.25 + 0.012 + 5.0), 0.0, 0.0], [5.0, 5.0, 5.0]))
        .collect();
    (rig, ids)
}

#[test]
fn thrust_turning_a_long_box_beside_a_wall_pushes_it_off() {
    let (mut rig, _) = long_box_rig(&[1.0]);
    let report = rig.drive(yaw(1.0));
    assert!(!report.turn_blocked && !report.stuck, "{report:?}");
    assert_ne!(rig.pose().rotation, TestPose::default().rotation);
    assert!(rig.at()[0] < -1e-3, "pushed away: {:?}", rig.at());
    assert!(!report.contacts.is_empty());
}

#[test]
fn thrust_turning_in_a_slot_too_narrow_keeps_the_rotation() {
    let (mut rig, walls) = long_box_rig(&[1.0, -1.0]);
    let report = rig.drive(yaw(1.0));
    assert!(report.turn_blocked && !report.stuck, "{report:?}");
    assert!(
        report.contacts.iter().any(|c| walls.contains(&c.entity)),
        "the report names a wall: {report:?}"
    );
    assert_eq!(rig.pose().rotation, TestPose::default().rotation);
    assert_eq!(report.angular_velocity, [0.0; 3]);
}

#[test]
fn thrust_starting_inside_a_large_box_is_stuck_and_can_thrust_out() {
    let start = TestPose::at([0.0, 0.0, 4.2]);
    let mut rig = rig(sphere(0.5), ThrustMotor::default(), start);
    let big = rig.wall([0.0, 0.0, 0.0], [5.0, 5.0, 5.0]);
    let report = rig.drive(coast());
    assert!(report.stuck, "{report:?}");
    assert!(
        report.contacts.iter().any(|c| c.entity == big),
        "{report:?}"
    );
    assert_eq!(bits(rig.at()), bits(start.translation));
    let mut out = false;
    for _ in 0..240 {
        let report = rig.drive(thrust(-1.0));
        if !report.stuck {
            out = true;
            break;
        }
    }
    assert!(
        out,
        "thrusting toward the near face gets out: {:?}",
        rig.at()
    );
    assert!(rig.at()[2] > 5.4);
}

#[test]
fn thrust_starting_inside_a_large_box_cannot_thrust_deeper() {
    let start = TestPose::at([0.0, 0.0, 4.2]);
    let mut rig = rig(sphere(0.5), ThrustMotor::default(), start);
    rig.wall([0.0, 0.0, 0.0], [5.0, 5.0, 5.0]);
    rig.drive_n(60, thrust(1.0));
    assert_eq!(bits(rig.at()), bits(start.translation), "{:?}", rig.at());
}

fn plane_motor() -> ThrustMotor {
    ThrustMotor {
        plane: Some(ThrustPlane {
            axes: Plane::Xz,
            at: 0.0,
            spring: None,
        }),
        ..coasting()
    }
}

#[test]
fn thrust_a_slanted_wall_never_moves_a_plane_body_off_its_plane() {
    let mut rig = rig(sphere(0.5), plane_motor(), TestPose::default());
    rig.collider(
        TestPose {
            translation: [0.0, 0.0, -7.0],
            rotation: euler_xyz_degrees_to_quat([30.0, 0.0, 0.0]),
        },
        Collider {
            shape: cuboid([50.0, 50.0, 2.0]),
            body: Body::new_static(),
            layer: None,
            sensor: false,
        },
    );
    rig.set_velocity([2.0, 0.0, -6.0]);
    for _ in 0..90 {
        rig.drive(coast());
        assert_eq!(rig.at()[1].to_bits(), 0.0_f32.to_bits(), "{:?}", rig.at());
        assert_eq!(rig.velocity()[1], 0.0);
    }
    assert!(rig.at()[0] > 2.9, "it slid: {:?}", rig.at());
}

#[test]
fn thrust_a_wall_between_the_body_and_its_plane_stops_the_snap() {
    let start = TestPose::at([0.0, 2.0, 0.0]);
    let mut rig = rig(sphere(0.5), plane_motor(), start);
    rig.wall([0.0, 0.0, 0.0], [5.0, 1.0, 5.0]);
    let mut contacts = 0;
    for _ in 0..5 {
        let report = rig.drive(coast());
        contacts += report.contacts.len();
        let gap = rig.at()[1] - 0.5 - 1.0;
        assert!((SKIN * 0.99..=2.0 * SKIN).contains(&gap), "gap {gap}");
    }
    assert!(contacts > 0);
}

#[test]
fn thrust_a_floor_touching_a_plane_body_from_below_does_not_block() {
    let mut rig = rig(sphere(0.5), plane_motor(), TestPose::default());
    rig.wall([0.0, -5.5, 0.0], [50.0, 5.0, 50.0]);
    rig.set_velocity([3.0, 0.0, 0.0]);
    let report = rig.drive_n(30, coast());
    assert!((report.velocity[0] - 3.0).abs() < 1e-4, "{report:?}");
    assert!(rig.at()[0] > 1.4, "{:?}", rig.at());
}

#[test]
fn thrust_a_kinematic_wall_driven_into_a_resting_body_carries_it() {
    let mut rig = rig(sphere(0.5), coasting(), TestPose::default());
    let wall = rig.collider(
        TestPose::at([0.0, 0.0, -1.6]),
        Collider {
            shape: cuboid([5.0, 5.0, 1.0]),
            body: Body::new_kinematic(),
            layer: None,
            sensor: false,
        },
    );
    let speed = 1.0;
    let mut z = -1.6;
    for _ in 0..90 {
        z += speed * dt();
        rig.world.insert(wall, TestPose::at([0.0, 0.0, z])).unwrap();
        rig.drive(coast());
    }
    assert!(
        (rig.velocity()[2] - speed).abs() < 0.05,
        "{:?}",
        rig.velocity()
    );
    assert!(rig.at()[2] > 1.0, "carried: {:?}", rig.at());
    for _ in 0..60 {
        rig.drive(coast());
    }
    assert!(rig.velocity()[2] <= speed * 1.0001);
    let held = rig.velocity()[2];
    rig.drive_n(60, coast());
    assert!(
        rig.velocity()[2] <= held,
        "the stopped wall adds nothing: {held} then {:?}",
        rig.velocity()
    );
    rig.drive_n(300, thrust(1.0));
    let mut poses = Vec::new();
    for _ in 0..20 {
        let report = rig.drive(thrust(1.0));
        assert_eq!(report.velocity, [0.0; 3], "pressed on the stopped wall");
        poses.push(bits(rig.at()));
    }
    assert!(poses.windows(2).all(|w| w[0] == w[1]), "the pose is steady");
}

fn table() -> CollisionLayers {
    let names = vec!["default".to_string(), "ghost".to_string()];
    CollisionLayers::new(names, vec![0b10, 0b01])
}

fn crossing(setup: impl FnOnce(&mut Rig, EntityId)) -> f32 {
    let settings = PhysicsSettings {
        layers: Some(table()),
        ..free_space()
    };
    let mut rig = rig_with(sphere(0.5), coasting(), TestPose::default(), settings);
    let body = rig.body;
    let wall = rig.wall([0.0, 0.0, -6.0], [50.0, 50.0, 1.0]);
    setup(&mut rig, wall);
    let _ = body;
    rig.set_velocity([0.0, 0.0, -10.0]);
    rig.drive_n(120, coast());
    rig.at()[2]
}

#[test]
fn thrust_a_layer_a_sensor_and_ignore_collisions_are_passed_through() {
    assert!(crossing(|_, _| {}) > -5.6, "the plain wall blocks");
    let through_layer = crossing(|rig, _| {
        let mut collider = rig
            .world
            .get::<Collider>(rig.body)
            .unwrap()
            .unwrap()
            .clone();
        collider.layer = Some("ghost".to_string());
        rig.world.insert(rig.body, collider).unwrap();
        rig.tick();
    });
    assert!(through_layer < -19.0, "{through_layer}");
    let through_sensor = crossing(|rig, wall| {
        let mut collider = rig.world.get::<Collider>(wall).unwrap().unwrap().clone();
        collider.sensor = true;
        rig.world.insert(wall, collider).unwrap();
        rig.tick();
    });
    assert!(through_sensor < -19.0, "{through_sensor}");
    let through_partner = crossing(|rig, wall| {
        rig.world
            .insert(rig.body, IgnoreCollisions { with: vec![wall] })
            .unwrap();
    });
    assert!(through_partner < -19.0, "{through_partner}");
}

fn prop(rig: &mut Rig, at: [f32; 3]) -> EntityId {
    rig.collider(
        TestPose::at(at),
        Collider {
            shape: cuboid([0.5, 0.5, 0.5]),
            body: Body::Rigid(RigidBody::default()),
            layer: None,
            sensor: false,
        },
    )
}

#[test]
fn thrust_a_free_prop_is_pushed_and_a_pinned_one_blocks() {
    let mut rig = rig(sphere(0.5), coasting(), TestPose::default());
    let free = prop(&mut rig, [0.0, 0.0, -3.0]);
    rig.set_velocity([0.0, 0.0, -5.0]);
    let report = rig.drive_n(60, coast());
    assert!(report.velocity[2] < -4.9, "not blocked: {report:?}");
    assert!(rig.at()[2] < -4.0, "{:?}", rig.at());
    assert!(pose_z(&rig, free) < -4.0, "pushed ahead of the body");

    let mut rig = self::rig(sphere(0.5), coasting(), TestPose::default());
    rig.wall([0.0, 0.0, -5.5], [50.0, 50.0, 0.5]);
    prop(&mut rig, [0.0, 0.0, -4.5]);
    rig.set_velocity([0.0, 0.0, -5.0]);
    let report = rig.drive_n(60, coast());
    assert_eq!(report.velocity, [0.0; 3], "a pinned prop blocks");
    assert!(rig.at()[2] > -3.6, "{:?}", rig.at());
}

fn pose_z(rig: &Rig, entity: EntityId) -> f32 {
    rig.world
        .get::<TestPose>(entity)
        .unwrap()
        .unwrap()
        .translation[2]
}

fn tagged(settings: PhysicsSettings) -> (Option<SurfaceId>, ThrustReport) {
    let mut rig = rig_with(sphere(0.5), coasting(), TestPose::default(), settings);
    let wall = front_wall(&mut rig);
    rig.world
        .insert(
            wall,
            SurfaceTag {
                surface: "metal".to_string(),
                parts: vec![],
                cells: None,
            },
        )
        .unwrap();
    rig.tick();
    rig.set_velocity([0.0, 0.0, -10.0]);
    for _ in 0..60 {
        let report = rig.drive(coast());
        if let Some(contact) = report.contacts.first() {
            return (contact.surface, report);
        }
    }
    panic!("no contact");
}

#[test]
fn thrust_a_contact_reports_the_surface_tag_and_the_same_order_every_run() {
    let settings = || PhysicsSettings {
        surfaces: Some(SurfaceTable::new(
            vec!["stone".to_string(), "metal".to_string()],
            None,
        )),
        ..free_space()
    };
    let (surface, first) = tagged(settings());
    assert_eq!(surface, Some(SurfaceId(1)));
    let (_, second) = tagged(settings());
    assert_eq!(first, second);
}

#[test]
fn thrust_contact_order_is_the_same_over_two_runs() {
    let run = || {
        let mut rig = rig(sphere(0.5), coasting(), TestPose::default());
        corner(&mut rig, 90.0);
        rig.set_velocity([4.0, 0.0, -4.0]);
        (0..80).map(|_| rig.drive(coast())).collect::<Vec<_>>()
    };
    assert_eq!(run(), run());
}

#[test]
fn thrust_a_plane_body_dipping_into_the_floor_still_drives_and_turns() {
    let mut rig = rig(sphere(0.5), plane_motor(), TestPose::default());
    let floor = rig.wall([0.0, -5.47, 0.0], [50.0, 5.0, 50.0]);
    let first = rig.drive(yaw(1.0));
    assert!(first.stuck, "{first:?}");
    assert!(
        first.contacts.iter().any(|c| c.entity == floor),
        "{first:?}"
    );
    let turned = rig.pose().rotation;
    assert_ne!(turned, TestPose::default().rotation, "it turned");
    rig.drive_n(10, thrust(1.0));
    assert!(rig.at()[2] < -0.1, "it drove: {:?}", rig.at());
    assert_eq!(rig.at()[1].to_bits(), 0.0_f32.to_bits());
}

#[test]
fn thrust_a_stuck_body_keeps_no_spin() {
    let motor = ThrustMotor {
        turn_acceleration_deg: Some(90.0),
        ..ThrustMotor::default()
    };
    let start = TestPose::at([0.0, 0.0, 4.2]);
    let mut rig = rig(sphere(0.5), motor, start);
    rig.wall([0.0, 0.0, 0.0], [5.0, 5.0, 5.0]);
    for _ in 0..30 {
        let report = rig.drive(yaw(1.0));
        assert!(report.stuck && report.turn_blocked, "{report:?}");
        assert_eq!(report.angular_velocity, [0.0; 3]);
        assert_eq!(rig.pose().rotation, start.rotation);
    }
    let spin = rig
        .world
        .get::<Velocity>(rig.body)
        .unwrap()
        .unwrap()
        .angular;
    assert_eq!(spin, [0.0; 3]);
}

#[test]
fn thrust_a_steep_wall_in_a_plane_keeps_the_real_gap_and_settles() {
    let mut rig = rig(sphere(0.5), plane_motor(), TestPose::default());
    let angle = 72.5_f32;
    let normal = [0.0, -sin(angle.to_radians()), cos(angle.to_radians())];
    let centre = [0.0, -2.0 * normal[1], -6.0 - 2.0 * normal[2]];
    rig.collider(
        TestPose {
            translation: centre,
            rotation: euler_xyz_degrees_to_quat([angle, 0.0, 0.0]),
        },
        Collider {
            shape: cuboid([50.0, 50.0, 2.0]),
            body: Body::new_static(),
            layer: None,
            sensor: false,
        },
    );
    rig.drive_n(240, thrust(1.0));
    let mut poses = Vec::new();
    for _ in 0..20 {
        rig.drive(thrust(1.0));
        poses.push(bits(rig.at()));
    }
    assert!(poses.windows(2).all(|w| w[0] == w[1]), "the pose jitters");
    let gap = (rig.at()[2] + 6.0) * normal[2] - 0.5;
    assert!(gap >= SKIN / 2.0, "real gap {gap}");
}

/// Two static walls at `x = ±0.53` leaning 2 degrees into each other toward `-Z`: near-opposite
/// planes that close the gap ahead of a body at the origin.
fn squeeze_ahead(rig: &mut Rig) {
    for side in [-1.0_f32, 1.0] {
        rig.collider(
            TestPose {
                translation: [side * 1.53, 0.0, 0.0],
                rotation: euler_xyz_degrees_to_quat([0.0, side * 2.0, 0.0]),
            },
            Collider {
                shape: cuboid([1.0, 50.0, 50.0]),
                body: Body::new_static(),
                layer: None,
                sensor: false,
            },
        );
    }
}

#[test]
fn thrust_a_huge_velocity_writes_no_non_finite_pose() {
    // Name, walls, heading, start: the last two start overlapping both planes, so the push out
    // answers them with the velocity still whole.
    type Room = (&'static str, fn(&mut Rig), [f32; 3], [f32; 3]);
    let rooms: [Room; 5] = [
        (
            "a wall",
            |rig| {
                front_wall(rig);
            },
            [0.0, 0.0, -1.0],
            [0.0; 3],
        ),
        (
            "a corner",
            |rig| corner(rig, 90.0),
            [0.7, 0.0, -0.7],
            [0.0; 3],
        ),
        (
            "near-opposite walls",
            squeeze_ahead,
            [0.0, 0.0, -1.0],
            [0.0; 3],
        ),
        (
            "overlapping a corner",
            |rig| corner(rig, 90.0),
            [0.7, 0.0, -0.7],
            [4.7, 0.0, -4.7],
        ),
        (
            "overlapping near-opposite walls",
            squeeze_ahead,
            [0.7, 0.0, -0.7],
            [0.0, 0.0, -2.0],
        ),
    ];
    for (name, room, heading, start) in rooms {
        for collision in [
            ThrustCollision::Slide,
            ThrustCollision::Bounce { restitution: 1.0 },
        ] {
            for speed in [1e15_f32, 1e30] {
                let motor = ThrustMotor {
                    collision,
                    ..coasting()
                };
                let mut rig = rig(sphere(0.5), motor, TestPose::at(start));
                room(&mut rig);
                rig.set_velocity(heading.map(|c| c * speed));
                for _ in 0..3 {
                    rig.drive(coast());
                    let pose = rig.pose();
                    let velocity = rig.velocity();
                    assert!(
                        pose.translation
                            .iter()
                            .chain(&pose.rotation)
                            .chain(&velocity)
                            .all(|c| c.is_finite()),
                        "{name}, {collision:?} at {speed}: {pose:?}, velocity {velocity:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn thrust_a_free_prop_is_not_reported_before_the_body_is_within_reach() {
    let mut rig = rig(sphere(0.5), coasting(), TestPose::default());
    prop(&mut rig, [0.0, 0.0, -1.7]);
    rig.set_velocity([0.0, 0.0, -0.5]);
    let reach = 0.5 * dt() + SKIN;
    let mut reported = false;
    for _ in 0..120 {
        let gap = rig.at()[2] - 0.5 + 1.2;
        let report = rig.drive(coast());
        if !report.contacts.is_empty() {
            assert!(gap <= reach + 1e-4, "reported at gap {gap}");
            reported = true;
            break;
        }
    }
    assert!(reported, "the prop is met");
}

#[test]
fn thrust_sliding_into_a_wall_at_a_shallow_angle_keeps_half_a_skin_from_both() {
    let mut rig = rig(sphere(0.5), coasting(), TestPose::default());
    corner(&mut rig, 170.0);
    rig.set_velocity([4.0, 0.0, -4.0]);
    let normal = [
        sin((-10.0_f32).to_radians()),
        0.0,
        cos((-10.0_f32).to_radians()),
    ];
    let mut poses = Vec::new();
    for tick in 0..200 {
        rig.drive(coast());
        let at = rig.at();
        let to_a = at[2] + 5.0 - 0.5;
        let to_b = (at[0] - 5.0) * normal[0] + (at[2] + 5.0) * normal[2] - 0.5;
        assert!(to_a >= SKIN / 2.0 * 0.99, "tick {tick}: wall A gap {to_a}");
        assert!(to_b >= SKIN / 2.0 * 0.99, "tick {tick}: wall B gap {to_b}");
        poses.push(bits(at));
    }
    let tail = &poses[180..];
    let settled = tail.windows(2).all(|w| w[0] == w[1]);
    let sliding = tail
        .windows(2)
        .all(|w| f32::from_bits(w[1][0]) > f32::from_bits(w[0][0]));
    assert!(settled || sliding, "a cycle: {:?}", &tail[..4]);
}
