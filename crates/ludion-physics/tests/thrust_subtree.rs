//! A thrust motor looks through every collider below it in the hierarchy, and a collider below
//! another motor stops the body and gives it no velocity (an overlap still pushes it out). The scenes install with a resolver that
//! composes poses up the `Parent` chain, so a child follows the body carrying it.

#[allow(dead_code)]
mod common;

use common::TestPose;
use ludion_core::ids::EntityId;
use ludion_core::time::{FrameIndex, GameClock, TickRate};
use ludion_ecs::{Parent, Schedule, SystemCtx, SystemPanic, World};
use ludion_physics::{
    CharacterMotor, IgnoreCollisions, ParentPose, PhysicsSettings, PhysicsSpace, ThrustIntent,
    ThrustLinear, ThrustMotor, ThrustReport, ThrustTurn, install, move_character, move_thrust,
};
use ludion_spatial::{Body, Collider, Shape, Velocity};

fn dt() -> f32 {
    #[allow(clippy::cast_possible_truncation)]
    let dt = TickRate::DEFAULT.seconds_per_tick() as f32;
    dt
}

fn rotate(q: [f32; 4], v: [f32; 3]) -> [f32; 3] {
    let u = [q[0], q[1], q[2]];
    let t = [
        2.0 * (u[1] * v[2] - u[2] * v[1]),
        2.0 * (u[2] * v[0] - u[0] * v[2]),
        2.0 * (u[0] * v[1] - u[1] * v[0]),
    ];
    let c = [
        u[1] * t[2] - u[2] * t[1],
        u[2] * t[0] - u[0] * t[2],
        u[0] * t[1] - u[1] * t[0],
    ];
    [
        v[0] + q[3] * t[0] + c[0],
        v[1] + q[3] * t[1] + c[1],
        v[2] + q[3] * t[2] + c[2],
    ]
}

fn multiply(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [
        a[3] * b[0] + a[0] * b[3] + a[1] * b[2] - a[2] * b[1],
        a[3] * b[1] - a[0] * b[2] + a[1] * b[3] + a[2] * b[0],
        a[3] * b[2] + a[0] * b[1] - a[1] * b[0] + a[2] * b[3],
        a[3] * b[3] - a[0] * b[0] - a[1] * b[1] - a[2] * b[2],
    ]
}

/// The most links `Follow` walks; a longer chain is a cycle and reads as a root.
const DEPTH: usize = 64;

/// Poses compose up the `Parent` chain; a root's stored pose is its world pose.
struct Follow;

impl Follow {
    fn compose(world: &World, entity: EntityId, depth: usize) -> Option<([f32; 3], [f32; 4])> {
        if depth > DEPTH {
            return None;
        }
        let parent = world.get::<Parent>(entity).ok().flatten()?.0;
        let local = *world.get::<TestPose>(entity).ok().flatten()?;
        let above = match Follow::compose(world, parent, depth + 1) {
            Some(pose) => pose,
            None => {
                let stored = world.get::<TestPose>(parent).ok().flatten()?;
                (stored.translation, stored.rotation)
            }
        };
        let moved = rotate(above.1, local.translation);
        Some((
            [
                above.0[0] + moved[0],
                above.0[1] + moved[1],
                above.0[2] + moved[2],
            ],
            multiply(above.1, local.rotation),
        ))
    }
}

impl ParentPose for Follow {
    fn world_pose(world: &World, entity: EntityId) -> Option<([f32; 3], [f32; 4])> {
        let mut up = entity;
        for _ in 0..=DEPTH {
            let Some(parent) = world.get::<Parent>(up).ok().flatten() else {
                return Follow::compose(world, entity, 0);
            };
            up = parent.0;
        }
        None
    }
}

fn free_space() -> PhysicsSettings {
    PhysicsSettings {
        gravity: [0.0; 3],
        ..PhysicsSettings::new(PhysicsSpace::Free)
    }
}

fn coasting() -> ThrustMotor {
    ThrustMotor {
        drag: 0.0,
        grip: 0.0,
        max_speed: 400.0,
        ..ThrustMotor::default()
    }
}

fn sphere(radius: f32) -> Shape {
    Shape::Sphere { radius }
}

fn cuboid(half: [f32; 3]) -> Shape {
    Shape::Box { half_extents: half }
}

fn kinematic(shape: Shape) -> Collider {
    Collider {
        shape,
        body: Body::new_kinematic(),
        layer: None,
        sensor: false,
    }
}

struct Rig {
    world: World,
    schedule: Schedule,
    frame: u64,
    body: EntityId,
}

impl Rig {
    fn new(shape: Shape, motor: ThrustMotor, pose: TestPose) -> Rig {
        let mut world = World::new();
        world.insert_resource(GameClock::default());
        let body = world.spawn();
        world.insert(body, pose).unwrap();
        world.insert(body, kinematic(shape)).unwrap();
        world.insert(body, motor).unwrap();
        let mut schedule = Schedule::new();
        install::<TestPose, Follow>(&mut schedule, free_space());
        let mut rig = Rig {
            world,
            schedule,
            frame: 0,
            body,
        };
        rig.tick();
        rig
    }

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

    fn drive(&mut self, intent: ThrustIntent) -> ThrustReport {
        self.world.resource_mut::<GameClock>().unwrap().advance();
        let report = move_thrust::<TestPose>(&mut self.world, self.body, intent).expect("moves");
        self.run();
        report
    }

    /// A child of `parent` at `local`, with `collider` when given; a step so the solver has it.
    fn child(&mut self, parent: EntityId, local: [f32; 3], collider: Option<Collider>) -> EntityId {
        let child = self.world.spawn();
        self.world.insert(child, TestPose::at(local)).unwrap();
        self.world.insert(child, Parent(parent)).unwrap();
        if let Some(collider) = collider {
            self.world.insert(child, collider).unwrap();
        }
        self.tick();
        child
    }

    fn pose(&self) -> TestPose {
        *self.world.get::<TestPose>(self.body).unwrap().unwrap()
    }

    fn velocity(&self) -> [f32; 3] {
        self.world
            .get::<Velocity>(self.body)
            .unwrap()
            .map_or([0.0; 3], |v| v.linear)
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

fn coast() -> ThrustIntent {
    ThrustIntent::default()
}

fn bits(v: [f32; 3]) -> [u32; 3] {
    v.map(f32::to_bits)
}

type Trace = Vec<([u32; 3], [u32; 4], [u32; 3])>;

fn snapshot(rig: &Rig) -> ([u32; 3], [u32; 4], [u32; 3]) {
    let pose = rig.pose();
    (
        bits(pose.translation),
        pose.rotation.map(f32::to_bits),
        bits(rig.velocity()),
    )
}

/// 60 ticks of full thrust forward with a child at `local` carrying `collider`; asserts that
/// nothing is ever reported and returns the trace of pose and velocity bits.
fn thrust_run(local: [f32; 3], collider: Option<Collider>) -> Trace {
    let mut rig = Rig::new(sphere(0.5), coasting(), TestPose::default());
    let body = rig.body;
    rig.child(body, local, collider);
    let mut trace = Vec::new();
    for tick in 0..60 {
        let report = rig.drive(thrust(1.0));
        assert!(
            report.contacts.is_empty() && !report.stuck,
            "tick {tick}: {report:?}"
        );
        trace.push(snapshot(&rig));
    }
    trace
}

#[test]
fn thrust_a_child_collider_never_changes_the_motion() {
    let cases = [
        ("overlapping", [0.0, 0.0, 0.0], cuboid([0.3, 0.3, 0.3])),
        ("0.05 m ahead", [0.0, 0.0, -0.8], cuboid([0.25, 0.25, 0.25])),
    ];
    let failures: Vec<String> = cases
        .into_iter()
        .filter_map(|(name, local, shape)| {
            let run = std::panic::catch_unwind(|| {
                let bare = thrust_run(local, None);
                let with = thrust_run(local, Some(kinematic(shape)));
                assert_eq!(bare, with);
            });
            run.err().map(|_| name.to_string())
        })
        .collect();
    assert!(
        failures.is_empty(),
        "cases that moved the body: {failures:?}"
    );
}

type Setup = fn(&mut World, EntityId);

/// Two motors: `rig`'s body rests at x = 3; a second body, set up by `setup`, carries a kinematic
/// child collider toward it along `-Z`, each tick driven by `drive`. Only the child reaches the
/// resting body, whose velocity stays 0 (its position may still change: an overlap is pushed out).
fn carried_into_rest(setup: fn(&mut World, EntityId), drive: fn(&mut World, EntityId)) {
    let mut rig = Rig::new(sphere(0.5), coasting(), TestPose::at([3.0, 0.4, 0.0]));
    let other = rig.world.spawn();
    rig.world
        .insert(other, TestPose::at([0.0, 0.0, 3.0]))
        .unwrap();
    setup(&mut rig.world, other);
    rig.child(other, [3.0, 0.4, 0.0], Some(kinematic(cuboid([0.5; 3]))));
    let mut met = false;
    for tick in 0..90 {
        rig.world.resource_mut::<GameClock>().unwrap().advance();
        drive(&mut rig.world, other);
        let report = move_thrust::<TestPose>(&mut rig.world, rig.body, coast()).expect("moves");
        rig.run();
        if let (false, Some(contact)) = (met, report.contacts.first()) {
            assert!(contact.impact_speed > 0.0, "tick {tick}: {report:?}");
            met = true;
        }
        if met {
            assert_eq!(rig.velocity(), [0.0; 3], "gained velocity at tick {tick}");
        }
    }
    assert!(met, "the child never reached the resting body");
}

fn thrust_other(world: &mut World, other: EntityId) {
    world.insert(other, kinematic(sphere(0.3))).unwrap();
    world.insert(other, coasting()).unwrap();
    let velocity = Velocity {
        linear: [0.0, 0.0, -5.0],
        angular: [0.0; 3],
    };
    world.insert(other, velocity).unwrap();
}

fn drive_thrust(world: &mut World, other: EntityId) {
    move_thrust::<TestPose>(world, other, coast()).expect("moves");
}

fn character_other(world: &mut World, other: EntityId) {
    world.insert(other, CharacterMotor::default()).unwrap();
}

fn drive_character(world: &mut World, other: EntityId) {
    move_character::<TestPose, Follow>(world, other, [0.0, 0.0, -5.0 * dt()]).expect("moves");
}

#[test]
fn thrust_a_child_of_another_motor_stops_but_never_gives_the_body_velocity() {
    let cases: [(&str, Setup, Setup); 2] = [
        ("thrust", thrust_other, drive_thrust),
        ("character", character_other, drive_character),
    ];
    let failures: Vec<&str> = cases
        .into_iter()
        .filter(|(_, setup, drive)| {
            std::panic::catch_unwind(|| carried_into_rest(*setup, *drive)).is_err()
        })
        .map(|(name, _, _)| name)
        .collect();
    assert!(
        failures.is_empty(),
        "cases that gave velocity: {failures:?}"
    );
}

/// A kinematic collider under an entity with no motor is a plain moving obstacle.
#[test]
fn thrust_a_kinematic_child_with_no_motor_above_still_pushes() {
    let mut rig = Rig::new(sphere(0.5), coasting(), TestPose::default());
    let carrier = rig.world.spawn();
    rig.world
        .insert(carrier, TestPose::at([0.0, 0.0, 0.0]))
        .unwrap();
    rig.child(
        carrier,
        [0.0, 0.0, -1.6],
        Some(kinematic(cuboid([5.0, 5.0, 1.0]))),
    );
    let speed = 1.0;
    let mut z = 0.0;
    for _ in 0..90 {
        z += speed * dt();
        rig.world
            .insert(carrier, TestPose::at([0.0, 0.0, z]))
            .unwrap();
        rig.drive(coast());
    }
    assert!(
        (rig.velocity()[2] - speed).abs() < 0.05,
        "{:?}",
        rig.velocity()
    );
}

fn yaw(rate: f32) -> ThrustIntent {
    ThrustIntent {
        linear: ThrustLinear::Axes {
            forward: 1.0,
            right: 0.0,
            up: 0.0,
        },
        turn: ThrustTurn::Rates {
            pitch: 0.0,
            yaw: rate,
            roll: 0.0,
        },
    }
}

/// Runs `ticks` of `intent` on a body of `shape` after `setup` built the scene around it; every
/// report is handed to `check`. Returns the trace of pose and velocity bits.
fn run(
    shape: Shape,
    ticks: usize,
    intent: ThrustIntent,
    setup: impl FnOnce(&mut Rig),
    mut check: impl FnMut(usize, &ThrustReport),
) -> Trace {
    let mut rig = Rig::new(shape, coasting(), TestPose::default());
    setup(&mut rig);
    (0..ticks)
        .map(|tick| {
            let report = rig.drive(intent);
            check(tick, &report);
            snapshot(&rig)
        })
        .collect()
}

fn untouched(tick: usize, report: &ThrustReport) {
    assert!(
        report.contacts.is_empty() && !report.stuck && !report.turn_blocked,
        "tick {tick}: {report:?}"
    );
}

#[test]
fn thrust_a_grandchild_and_six_children_never_change_the_motion() {
    let bare = run(sphere(0.5), 60, thrust(1.0), |_| {}, untouched);
    let crowded = run(
        sphere(0.5),
        60,
        thrust(1.0),
        |rig| {
            let body = rig.body;
            let mut parent = body;
            for depth in 0..3 {
                let at = [0.0, 0.0, -0.1 * depth as f32];
                parent = rig.child(parent, at, Some(kinematic(cuboid([0.3; 3]))));
            }
            for lane in 0..6 {
                let at = [0.1 * lane as f32 - 0.25, 0.0, 0.0];
                rig.child(body, at, Some(kinematic(cuboid([0.2; 3]))));
            }
        },
        untouched,
    );
    assert_eq!(bare, crowded);
}

#[test]
fn thrust_a_motors_ignore_collisions_are_still_honoured_beside_its_children() {
    let through = |with_children: bool| {
        let mut rig = Rig::new(sphere(0.5), coasting(), TestPose::default());
        let wall = rig.world.spawn();
        rig.world
            .insert(wall, TestPose::at([0.0, 0.0, -6.0]))
            .unwrap();
        let slab = Collider {
            shape: cuboid([50.0, 50.0, 1.0]),
            body: Body::new_static(),
            layer: None,
            sensor: false,
        };
        rig.world.insert(wall, slab).unwrap();
        let body = rig.body;
        rig.world
            .insert(body, IgnoreCollisions { with: vec![wall] })
            .unwrap();
        if with_children {
            for lane in 0..6 {
                let at = [0.1 * lane as f32 - 0.25, 0.0, 0.0];
                rig.child(body, at, Some(kinematic(cuboid([0.2; 3]))));
            }
        }
        rig.tick();
        for _ in 0..180 {
            rig.drive(thrust(1.0));
        }
        snapshot(&rig)
    };
    let bare = through(false);
    assert!(f32::from_bits(bare.0[2]) < -8.0, "it passed the wall");
    assert_eq!(bare, through(true));
}

#[test]
fn thrust_a_child_inside_a_compound_part_turns_with_the_body_unblocked() {
    let part = |z: f32| ludion_spatial::CompoundPart {
        shape: sphere(0.4),
        translation: [0.0, 0.0, z],
        rotation: [0.0; 3],
    };
    let shape = || Shape::Compound {
        parts: vec![part(2.0), part(-2.0)],
    };
    let bare = run(shape(), 90, yaw(0.5), |_| {}, untouched);
    let with = run(
        shape(),
        90,
        yaw(0.5),
        |rig| {
            let body = rig.body;
            rig.child(body, [0.0, 0.0, 2.0], Some(kinematic(cuboid([0.3; 3]))));
        },
        untouched,
    );
    assert_eq!(bare, with);
    assert_ne!(bare[89].1, bare[0].1, "the body yawed");
}

#[test]
fn thrust_a_wall_stops_the_body_at_the_same_bits_with_and_without_a_child() {
    let wall = |rig: &mut Rig| {
        let wall = rig.world.spawn();
        rig.world
            .insert(wall, TestPose::at([0.0, 0.0, -6.0]))
            .unwrap();
        let slab = Collider {
            shape: cuboid([50.0, 50.0, 1.0]),
            body: Body::new_static(),
            layer: None,
            sensor: false,
        };
        rig.world.insert(wall, slab).unwrap();
        rig.tick();
    };
    let bare = run(sphere(0.5), 180, thrust(1.0), wall, |_, _| {});
    let with = run(
        sphere(0.5),
        180,
        thrust(1.0),
        |rig| {
            wall(rig);
            let body = rig.body;
            rig.child(body, [0.0; 3], Some(kinematic(cuboid([0.3; 3]))));
        },
        |_, _| {},
    );
    assert_eq!(bare, with);
    assert_eq!(f32::from_bits(bare[179].2[2]), 0.0, "the wall stopped it");
}

#[test]
fn thrust_a_child_of_another_motor_blocks_this_one_and_is_named() {
    let mut rig = Rig::new(sphere(0.5), coasting(), TestPose::default());
    let other = rig.world.spawn();
    rig.world
        .insert(other, TestPose::at([0.0, 0.0, -10.0]))
        .unwrap();
    rig.world.insert(other, coasting()).unwrap();
    let child = rig.child(other, [0.0, 0.0, 3.0], Some(kinematic(cuboid([0.5; 3]))));
    let mut named = false;
    for _ in 0..300 {
        let report = rig.drive(thrust(1.0));
        named |= report.contacts.iter().any(|c| c.entity == child);
    }
    assert!(named, "the child is in the report");
    assert!(rig.pose().translation[2] > -6.2, "{:?}", rig.pose());
}

/// A child under the body at `-0.8` m ahead blocks once `detach` takes it from the body.
fn detached_child_blocks(detach: fn(&mut Rig, EntityId)) {
    let mut rig = Rig::new(sphere(0.5), coasting(), TestPose::default());
    let body = rig.body;
    let child = rig.child(body, [0.0, 0.0, -0.8], Some(kinematic(cuboid([0.25; 3]))));
    let report = rig.drive(coast());
    assert!(report.contacts.is_empty() && !report.stuck, "{report:?}");
    detach(&mut rig, child);
    let mut named = false;
    for _ in 0..30 {
        let report = rig.drive(thrust(1.0));
        named |= report.contacts.iter().any(|c| c.entity == child);
    }
    assert!(named, "the child blocks from the next call");
    assert!(rig.pose().translation[2] > -0.1, "{:?}", rig.pose());
}

#[test]
fn thrust_a_child_reparented_away_blocks_on_the_next_call() {
    detached_child_blocks(|rig, child| {
        let elsewhere = rig.world.spawn();
        rig.world.insert(elsewhere, TestPose::default()).unwrap();
        rig.world.insert(child, Parent(elsewhere)).unwrap();
    });
}

#[test]
fn thrust_a_child_whose_parent_is_removed_blocks_on_the_next_call() {
    detached_child_blocks(|rig, child| {
        rig.world.remove::<Parent>(child).unwrap();
    });
}

#[test]
fn thrust_a_child_despawned_this_tick_does_not_move_the_body() {
    let mut rig = Rig::new(sphere(0.5), coasting(), TestPose::default());
    let body = rig.body;
    let child = rig.child(body, [0.0; 3], Some(kinematic(cuboid([0.3; 3]))));
    rig.world.despawn(child).unwrap();
    let mut trace = Vec::new();
    for tick in 0..30 {
        untouched(tick, &rig.drive(thrust(1.0)));
        trace.push(snapshot(&rig));
    }
    assert_eq!(trace, run(sphere(0.5), 30, thrust(1.0), |_| {}, untouched));
}

#[test]
fn thrust_a_free_prop_before_the_bodys_own_child_is_pushed_not_pinned() {
    let mut rig = Rig::new(sphere(0.5), coasting(), TestPose::default());
    let body = rig.body;
    rig.child(body, [0.0, 0.0, -1.25], Some(kinematic(sphere(0.2))));
    let prop = rig.world.spawn();
    rig.world
        .insert(prop, TestPose::at([0.0, 0.0, -0.8]))
        .unwrap();
    let rigid = Collider {
        shape: sphere(0.2),
        body: Body::Rigid(ludion_spatial::RigidBody::default()),
        layer: None,
        sensor: false,
    };
    rig.world.insert(prop, rigid).unwrap();
    rig.tick();
    let velocity = Velocity {
        linear: [0.0, 0.0, -2.0],
        angular: [0.0; 3],
    };
    rig.world.insert(body, velocity).unwrap();
    for tick in 0..60 {
        let report = rig.drive(coast());
        assert!((report.speed - 2.0).abs() < 1e-2, "tick {tick}: {report:?}");
    }
}

#[test]
fn thrust_a_parent_cycle_among_other_entities_terminates_and_blocks() {
    let run = || {
        let mut rig = Rig::new(sphere(0.5), coasting(), TestPose::default());
        let a = rig.world.spawn();
        let b = rig.world.spawn();
        rig.world.insert(a, TestPose::at([0.0, 0.0, -6.0])).unwrap();
        rig.world.insert(b, TestPose::default()).unwrap();
        rig.world.insert(a, Parent(b)).unwrap();
        rig.world.insert(b, Parent(a)).unwrap();
        rig.world
            .insert(a, kinematic(cuboid([50.0, 50.0, 1.0])))
            .unwrap();
        rig.tick();
        let mut named = false;
        let mut trace = Vec::new();
        for _ in 0..180 {
            let report = rig.drive(thrust(1.0));
            named |= report.contacts.iter().any(|c| c.entity == a);
            trace.push(snapshot(&rig));
        }
        assert!(named, "the cycle's collider blocks");
        trace
    };
    assert_eq!(run(), run());
}

#[test]
fn thrust_a_slow_body_with_a_child_sticking_out_of_its_hull_keeps_its_speed() {
    let mut rig = Rig::new(sphere(0.5), coasting(), TestPose::default());
    let body = rig.body;
    rig.child(body, [0.0, 0.0, -0.6], Some(kinematic(sphere(0.2))));
    let velocity = Velocity {
        linear: [0.0, 0.0, -2.0],
        angular: [0.0; 3],
    };
    rig.world.insert(body, velocity).unwrap();
    for tick in 0..60 {
        let report = rig.drive(coast());
        assert!((report.speed - 2.0).abs() < 1e-2, "tick {tick}: {report:?}");
    }
}
