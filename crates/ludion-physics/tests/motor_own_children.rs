//! A `CharacterMotor` looks through every collider below it in the `Parent` hierarchy, at any
//! depth: a child never changes a move, a probe, a resize, a resume or a teleport. Each case runs
//! the same script with and without the child. A body held by a `Joint` is not below the motor.

#[allow(dead_code)]
mod common;

use common::TestPose;
use ludion_core::ids::EntityId;
use ludion_core::math::{cos, sin, sqrt};
use ludion_core::time::{FrameIndex, TickRate};
use ludion_ecs::{Parent, Schedule, SystemCtx, SystemPanic, World};
use ludion_physics::{
    CharacterMotor, CharacterMotorState, CollisionLayers, IgnoreCollisions, MotorError, MoveReport,
    NoParent, ParentPose, PhysicsSettings, PhysicsSpace, PhysicsWorld, Posture, PostureShape,
    character_fit, fits_character, install, move_character, move_characters,
    probe_character_ground, push_character, resize_character, resume_character,
    set_character_posture, suspend_character, teleport_character, turn_character,
};
use ludion_spatial::{Body, Collider, CompoundPart, Joint, JointKind, RigidBody, Shape, Velocity};

const RADIUS: f32 = 0.28;
const HEIGHT: f32 = 0.9;
const DT: f32 = 1.0 / 60.0;
const TICKS: usize = 180;
const GRAVITY: f32 = -9.81;

fn motor(layer: Option<&str>) -> CharacterMotor {
    let mut motor = CharacterMotor {
        radius: RADIUS,
        height: HEIGHT,
        slope_limit_deg: 45.0,
        step_height: 0.25,
        skin_width: 0.01,
        layer: layer.map(str::to_string),
        ..CharacterMotor::default()
    };
    motor.postures.insert(
        "low".to_string(),
        Posture {
            shape: PostureShape::Lying {
                length: 0.9,
                radius: 0.2,
                offset: 0.0,
            },
            step_height: None,
            snap_distance: None,
            slope_limit_deg: None,
        },
    );
    motor
}

// ---- the resolver `thrust_subtree.rs` uses: a child follows its parent ----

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

struct Follow;

impl ParentPose for Follow {
    fn world_pose(world: &World, entity: EntityId) -> Option<([f32; 3], [f32; 4])> {
        let parent = world.get::<Parent>(entity).ok().flatten()?.0;
        let local = *world.get::<TestPose>(entity).ok().flatten()?;
        let above = Follow::world_pose(world, parent).or_else(|| {
            let p = world.get::<TestPose>(parent).ok().flatten()?;
            Some((p.translation, p.rotation))
        })?;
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

// ---- children ----

#[derive(Clone, Copy, PartialEq)]
enum Held {
    /// A `Parent` child with a kinematic collider.
    Child,
    /// The same under an empty child.
    Grandchild,
    /// A rigid body welded to the motor by a `Joint` (no `Parent`).
    Joint,
}

#[derive(Clone)]
struct Kid {
    local: [f32; 3],
    shape: Shape,
    layer: Option<&'static str>,
    sensor: bool,
    held: Held,
}

fn sphere(local: [f32; 3], radius: f32) -> Kid {
    Kid {
        local,
        shape: Shape::Sphere { radius },
        layer: None,
        sensor: false,
        held: Held::Child,
    }
}

fn cuboid(local: [f32; 3], half: [f32; 3]) -> Kid {
    Kid {
        shape: Shape::Box { half_extents: half },
        ..sphere(local, 0.1)
    }
}

fn capsule(local: [f32; 3], half_height: f32, radius: f32) -> Kid {
    Kid {
        shape: Shape::Capsule {
            half_height,
            radius,
        },
        ..sphere(local, 0.1)
    }
}

/// Two spheres `spread` apart along X.
fn compound(local: [f32; 3], radius: f32, spread: f32) -> Kid {
    let part = |x| CompoundPart {
        shape: Shape::Sphere { radius },
        translation: [x, 0.0, 0.0],
        rotation: [0.0; 3],
    };
    Kid {
        shape: Shape::Compound {
            parts: vec![part(-spread / 2.0), part(spread / 2.0)],
        },
        ..sphere(local, 0.1)
    }
}

/// A shield whose near face is `gap` metres ahead of the capsule's skin surface.
fn shield(gap: f32) -> Kid {
    cuboid([0.0, 0.5, -(RADIUS + gap + 0.05)], [0.3, 0.3, 0.05])
}

fn named_kids() -> Vec<(&'static str, Kid)> {
    vec![
        ("hurtbox r0.3 centred", sphere([0.0, 0.45, 0.0], 0.3)),
        (
            "hurtbox r0.2 centred (inside)",
            sphere([0.0, 0.45, 0.0], 0.2),
        ),
        ("hurtbox r0.45 centred", sphere([0.0, 0.45, 0.0], 0.45)),
        ("shield 0.01 ahead", shield(0.01)),
        ("shield 0.1 ahead", shield(0.1)),
        ("shield 0.3 ahead", shield(0.3)),
        ("shield 0.5 ahead", shield(0.5)),
        ("prop kinematic at hand", sphere([0.35, 0.5, -0.25], 0.1)),
        ("prop kinematic out front", sphere([0.0, 0.5, -0.6], 0.1)),
        ("box under feet", cuboid([0.0, -0.1, 0.0], [0.2, 0.05, 0.2])),
        ("foot sphere at feet", sphere([0.0, 0.0, 0.0], 0.1)),
        ("box over head", cuboid([0.0, 1.1, 0.0], [0.2, 0.05, 0.2])),
        ("capsule ahead", capsule([0.0, 0.45, -0.4], 0.2, 0.1)),
        (
            "compound either side",
            compound([0.0, 0.45, 0.0], 0.15, 0.6),
        ),
        (
            "grandchild shield 0.1 ahead",
            Kid {
                held: Held::Grandchild,
                ..shield(0.1)
            },
        ),
        (
            "grandchild hurtbox r0.3",
            Kid {
                held: Held::Grandchild,
                ..sphere([0.0, 0.45, 0.0], 0.3)
            },
        ),
    ]
}

fn control_kids() -> Vec<(&'static str, Kid)> {
    let mut out = Vec::new();
    for (name, kid) in [
        ("hurtbox r0.3", sphere([0.0, 0.45, 0.0], 0.3)),
        ("shield 0.1", shield(0.1)),
        ("box under feet", cuboid([0.0, -0.1, 0.0], [0.2, 0.05, 0.2])),
    ] {
        out.push((
            Box::leak(format!("CONTROL sensor {name}").into_boxed_str()) as &str,
            Kid {
                sensor: true,
                ..kid.clone()
            },
        ));
        out.push((
            Box::leak(format!("CONTROL ignored layer {name}").into_boxed_str()) as &str,
            Kid {
                layer: Some("ghost"),
                ..kid
            },
        ));
    }
    out
}

// ---- scenes and scripts ----

#[derive(Clone, Copy, PartialEq, Debug)]
enum State {
    Stand,
    TurnInPlace,
    Walk,
    Back,
    Circle,
    Slope,
    SlopeDown,
    Step,
    Jump,
    Crouch,
    LowCeiling,
    Posture,
    Push,
    Platform,
}

const STATES: [State; 14] = [
    State::Stand,
    State::TurnInPlace,
    State::Walk,
    State::Back,
    State::Circle,
    State::Slope,
    State::SlopeDown,
    State::Step,
    State::Jump,
    State::Crouch,
    State::LowCeiling,
    State::Posture,
    State::Push,
    State::Platform,
];

struct Rig {
    world: World,
    schedule: Schedule,
    frame: u64,
    hero: EntityId,
    kid: Option<EntityId>,
    platform: Option<EntityId>,
}

fn static_box(world: &mut World, at: [f32; 3], half: [f32; 3], rotation: [f32; 4]) -> EntityId {
    let e = world.spawn();
    world
        .insert(
            e,
            TestPose {
                translation: at,
                rotation,
            },
        )
        .unwrap();
    world
        .insert(
            e,
            Collider {
                shape: Shape::Box { half_extents: half },
                body: Body::new_static(),
                layer: None,
                sensor: false,
            },
        )
        .unwrap();
    e
}

fn settings() -> PhysicsSettings {
    PhysicsSettings {
        layers: Some(CollisionLayers::new(
            vec!["default".into(), "ghost".into(), "walker".into()],
            vec![0, 0, 0b010],
        )),
        ..PhysicsSettings::new(PhysicsSpace::Free)
    }
}

fn add_kid(world: &mut World, hero: EntityId, at: [f32; 3], kid: &Kid) -> EntityId {
    let entity = world.spawn();
    let body = match kid.held {
        Held::Joint => Body::Rigid(RigidBody {
            mass: 1.0,
            sleep_after_ticks: Some(1_000_000),
            ..RigidBody::default()
        }),
        _ => Body::new_kinematic(),
    };
    let collider = Collider {
        shape: kid.shape.clone(),
        body,
        layer: kid.layer.map(str::to_string),
        sensor: kid.sensor,
    };
    match kid.held {
        Held::Child => {
            world.insert(entity, TestPose::at(kid.local)).unwrap();
            world.insert(entity, Parent(hero)).unwrap();
        }
        Held::Grandchild => {
            let mid = world.spawn();
            world.insert(mid, TestPose::at([0.0; 3])).unwrap();
            world.insert(mid, Parent(hero)).unwrap();
            world.insert(entity, TestPose::at(kid.local)).unwrap();
            world.insert(entity, Parent(mid)).unwrap();
        }
        Held::Joint => {
            let l = kid.local;
            world
                .insert(
                    entity,
                    TestPose::at([at[0] + l[0], at[1] + l[1], at[2] + l[2]]),
                )
                .unwrap();
            world.insert(entity, Velocity::default()).unwrap();
        }
    }
    world.insert(entity, collider).unwrap();
    if kid.held == Held::Joint {
        let joint = world.spawn();
        world
            .insert(
                joint,
                Joint {
                    a: hero,
                    b: entity,
                    kind: JointKind::Fixed {},
                    anchor: [kid.local[0], kid.local[1] - HEIGHT / 2.0, kid.local[2]],
                    break_impulse: None,
                    collide: false,
                    zero: None,
                },
            )
            .unwrap();
    }
    entity
}

impl Rig {
    fn new(state: State, kid: Option<&Kid>, yaw0: f32) -> Rig {
        let mut world = World::new();
        let id = [0.0, 0.0, 0.0, 1.0];
        let mut platform = None;
        let mut feet = [0.0, 0.01, 0.0];
        match state {
            State::Slope | State::SlopeDown => {
                // A 20 degree ramp rising toward -Z.
                let a = 20.0f32.to_radians();
                let q = [sin(a / 2.0), 0.0, 0.0, cos(a / 2.0)];
                static_box(&mut world, [0.0, -0.5 / cos(a), 0.0], [5.0, 0.5, 20.0], q);
                if state == State::SlopeDown {
                    feet = [0.0, 1.95, -5.0];
                }
            }
            State::Platform => {
                let p = static_box(&mut world, [0.0, -0.5, 0.0], [3.0, 0.5, 3.0], id);
                world.get_mut::<Collider>(p).unwrap().unwrap().body = Body::new_kinematic();
                platform = Some(p);
            }
            _ => {
                static_box(&mut world, [0.0, -0.5, 0.0], [30.0, 0.5, 30.0], id);
            }
        }
        if state == State::Step {
            static_box(&mut world, [0.0, 0.1, -3.0], [3.0, 0.1, 1.0], id);
        }
        if state == State::LowCeiling {
            // Underside at 0.8: the standing capsule (0.9) does not fit, the crouched one does.
            static_box(&mut world, [0.0, 1.05, -4.0], [3.0, 0.25, 1.0], id);
        }
        let hero = world.spawn();
        world.insert(hero, TestPose::at(feet)).unwrap();
        world.insert(hero, motor(Some("walker"))).unwrap();
        world.insert(hero, CharacterMotorState::default()).unwrap();
        if let Some(q) = world.get_mut::<TestPose>(hero).unwrap() {
            q.rotation = [0.0, sin(yaw0 / 2.0), 0.0, cos(yaw0 / 2.0)];
        }
        let kid = kid.map(|k| add_kid(&mut world, hero, feet, k));
        let mut schedule = Schedule::new();
        install::<TestPose, Follow>(&mut schedule, settings());
        let mut rig = Rig {
            world,
            schedule,
            frame: 0,
            hero,
            kid,
            platform,
        };
        rig.step();
        rig
    }

    fn step(&mut self) {
        self.schedule.run(
            &mut self.world,
            &SystemCtx::new(FrameIndex::new(self.frame), TickRate::DEFAULT),
        );
        if let Some(p) = self.world.resource::<SystemPanic>() {
            panic!("{} panicked: {}", p.system, p.message);
        }
        self.frame += 1;
    }

    fn feet(&self) -> [f32; 3] {
        self.world
            .get::<TestPose>(self.hero)
            .unwrap()
            .unwrap()
            .translation
    }

    fn set_yaw(&mut self, yaw: f32) {
        self.world
            .get_mut::<TestPose>(self.hero)
            .unwrap()
            .unwrap()
            .rotation = [0.0, sin(yaw / 2.0), 0.0, cos(yaw / 2.0)];
    }
}

#[derive(Clone, Default)]
struct Sample {
    feet: [f32; 3],
    grounded: bool,
    stuck: bool,
    wall_kid: bool,
    ground_kid: bool,
    ceil_kid: bool,
    refused_by_kid: bool,
    refused: bool,
}

struct Run {
    samples: Vec<Sample>,
    /// Queries asked beside the moves, as `(name, answer)`.
    queries: Vec<(&'static str, String)>,
    error: Option<String>,
}

fn run(state: State, kid: Option<&Kid>, yaw0: f32) -> Run {
    let mut rig = Rig::new(state, kid, yaw0);
    let hero = rig.hero;
    let mut samples = Vec::new();
    let mut queries = Vec::new();
    let mut vy = 0.0f32;
    let mut yaw = yaw0;
    let mut grounded = false;
    let speed = 3.0;
    let error = None;
    for t in 0..TICKS {
        let mut s = Sample::default();
        let forward = [-sin(yaw), 0.0, -cos(yaw)];
        let mut horizontal = [0.0f32; 3];
        match state {
            State::Walk | State::Slope | State::Step | State::LowCeiling => {
                horizontal = [forward[0] * speed * DT, 0.0, forward[2] * speed * DT];
            }
            State::Back => {
                horizontal = [-forward[0] * speed * DT, 0.0, -forward[2] * speed * DT];
            }
            State::SlopeDown => {
                horizontal = [0.0, 0.0, speed * DT];
            }
            State::Circle => {
                yaw += 2.0 * DT;
                rig.set_yaw(yaw);
                horizontal = [-sin(yaw) * speed * DT, 0.0, -cos(yaw) * speed * DT];
            }
            State::TurnInPlace => {
                yaw += 3.0 * DT;
                rig.set_yaw(yaw);
            }
            State::Jump => {
                if t % 60 == 20 && grounded {
                    vy = 4.0;
                }
                if t >= 90 {
                    horizontal = [forward[0] * speed * DT, 0.0, forward[2] * speed * DT];
                }
            }
            State::Crouch => {
                horizontal = [forward[0] * DT, 0.0, forward[2] * DT];
            }
            State::Posture | State::Push | State::Platform | State::Stand => {}
        }
        // The low ceiling: crouch on the way in, try to stand every tick after.
        if state == State::LowCeiling && t == 30 {
            resize_character::<TestPose>(&mut rig.world, hero, 0.6).unwrap();
        }
        if (state == State::LowCeiling && t > 100) || (state == State::Crouch && t > 60) {
            let r = resize_character::<TestPose>(&mut rig.world, hero, HEIGHT).unwrap();
            if let Some(b) = r.blocked_by {
                s.refused = true;
                s.refused_by_kid = Some(b) == rig.kid;
            }
        }
        if state == State::Crouch && t == 30 {
            resize_character::<TestPose>(&mut rig.world, hero, 0.6).unwrap();
        }
        if state == State::Posture {
            let want = match t {
                30 => Some(Some("low")),
                90..=179 => Some(None),
                _ => None,
            };
            if let Some(want) = want {
                match set_character_posture::<TestPose>(&mut rig.world, hero, want) {
                    Ok(r) => {
                        if let Some(b) = r.blocked_by {
                            s.refused = true;
                            s.refused_by_kid = Some(b) == rig.kid;
                        }
                    }
                    Err(e) => queries.push(("posture error", e.to_string())),
                }
            }
            if t > 40 && t < 80 {
                horizontal = [forward[0] * DT, 0.0, forward[2] * DT];
                let r = turn_character::<TestPose>(&mut rig.world, hero, yaw + 2.0 * DT).unwrap();
                yaw += 2.0 * DT;
                if let Some(b) = r.blocked_by {
                    s.refused = true;
                    s.refused_by_kid = Some(b) == rig.kid;
                    yaw -= 2.0 * DT;
                }
            }
        }
        if state == State::Push && (t == 20 || t == 90) {
            push_character(
                &mut rig.world,
                hero,
                if t == 20 {
                    [0.0, 3.0, -6.0]
                } else {
                    [5.0, 0.0, 0.0]
                },
            )
            .unwrap();
        }
        if state == State::Platform
            && let Some(p) = rig.platform
        {
            let pose = rig.world.get_mut::<TestPose>(p).unwrap().unwrap();
            pose.translation[0] += 1.0 * DT;
        }
        vy += GRAVITY * DT;
        let d = [horizontal[0], vy * DT, horizontal[2]];
        match move_character::<TestPose, Follow>(&mut rig.world, hero, d) {
            Ok(r) => {
                grounded = r.grounded;
                if r.grounded || r.ceiling.is_some() {
                    vy = 0.0;
                }
                s.grounded = r.grounded;
                s.stuck = r.stuck;
                s.wall_kid = r.walls.iter().any(|w| Some(w.entity) == rig.kid);
                s.ground_kid = r.ground.is_some_and(|g| Some(g.entity) == rig.kid);
                s.ceil_kid = r.ceiling.is_some_and(|c| Some(c.entity) == rig.kid);
            }
            Err(MotorError::Suspended(_)) => {}
            Err(e) => panic!("{e}"),
        }
        rig.step();
        s.feet = rig.feet();
        samples.push(s);
    }
    Run {
        samples,
        queries,
        error,
    }
}

// ---- measuring ----

#[derive(Default, Debug)]
struct Diff {
    identical: bool,
    max_pos: f32,
    end_pos: f32,
    /// Path length walked, with and without.
    path: f32,
    path_bare: f32,
    grounded_ticks: i64,
    stuck: usize,
    wall_kid: usize,
    ground_kid: usize,
    ceil_kid: usize,
    refused: i64,
    refused_by_kid: usize,
    /// Ticks whose step reverses against the previous one, over the bare run's count.
    jitter: i64,
}

fn dist(a: [f32; 3], b: [f32; 3]) -> f32 {
    sqrt((0..3).map(|i| (a[i] - b[i]) * (a[i] - b[i])).sum())
}

fn reversals(s: &[Sample]) -> usize {
    let mut n = 0;
    for w in s.windows(3) {
        let a: Vec<f32> = (0..3).map(|i| w[1].feet[i] - w[0].feet[i]).collect();
        let b: Vec<f32> = (0..3).map(|i| w[2].feet[i] - w[1].feet[i]).collect();
        let d: f32 = (0..3).map(|i| a[i] * b[i]).sum();
        let big =
            dist([a[0], a[1], a[2]], [0.0; 3]) > 1e-3 && dist([b[0], b[1], b[2]], [0.0; 3]) > 1e-3;
        if big && d < 0.0 {
            n += 1;
        }
    }
    n
}

fn path(s: &[Sample]) -> f32 {
    s.windows(2).map(|w| dist(w[0].feet, w[1].feet)).sum()
}

fn diff(bare: &Run, with: &Run) -> Diff {
    let mut out = Diff {
        identical: true,
        path: path(&with.samples),
        path_bare: path(&bare.samples),
        jitter: reversals(&with.samples) as i64 - reversals(&bare.samples) as i64,
        ..Diff::default()
    };
    for (a, b) in bare.samples.iter().zip(&with.samples) {
        out.max_pos = out.max_pos.max(dist(a.feet, b.feet));
        out.identical &= a.feet.map(f32::to_bits) == b.feet.map(f32::to_bits)
            && a.grounded == b.grounded
            && a.stuck == b.stuck
            && a.refused == b.refused
            && !b.wall_kid
            && !b.ground_kid
            && !b.ceil_kid;
        out.grounded_ticks += i64::from(b.grounded) - i64::from(a.grounded);
        out.stuck += usize::from(b.stuck && !a.stuck);
        out.wall_kid += usize::from(b.wall_kid);
        out.ground_kid += usize::from(b.ground_kid);
        out.ceil_kid += usize::from(b.ceil_kid);
        out.refused += i64::from(b.refused) - i64::from(a.refused);
        out.refused_by_kid += usize::from(b.refused_by_kid);
    }
    out.end_pos = dist(
        bare.samples.last().unwrap().feet,
        with.samples.last().unwrap().feet,
    );
    out.identical &= bare.queries == with.queries && bare.error == with.error;
    out
}

fn row(name: &str, state: State, d: &Diff) -> String {
    if d.identical {
        return format!("{name:36} {state:12?} identical");
    }
    format!(
        "{name:36} {state:12?} max {:8.3} end {:8.3} path {:7.2}/{:7.2} grounded {:+4} stuck {:3} \
         wall {:3} ground {:3} ceil {:3} refused {:+4}({}) jitter {:+}",
        d.max_pos,
        d.end_pos,
        d.path,
        d.path_bare,
        d.grounded_ticks,
        d.stuck,
        d.wall_kid,
        d.ground_kid,
        d.ceil_kid,
        d.refused,
        d.refused_by_kid,
        d.jitter,
    )
}

#[test]
fn controls_change_nothing() {
    let mut failures = Vec::new();
    for state in STATES {
        let bare = run(state, None, 0.0);
        for (name, kid) in control_kids() {
            let d = diff(&bare, &run(state, Some(&kid), 0.0));
            if !d.identical {
                failures.push(row(name, state, &d));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn own_children_never_change_the_motion() {
    let mut failures = Vec::new();
    for state in STATES {
        let bare = run(state, None, 0.0);
        for (name, kid) in named_kids() {
            let d = diff(&bare, &run(state, Some(&kid), 0.0));
            if !d.identical {
                failures.push(row(name, state, &d));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} cases differ:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

struct Lcg(u64);

impl Lcg {
    fn range(&mut self, lo: f32, hi: f32) -> f32 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        lo + (hi - lo) * (self.0 >> 40) as f32 / (1u64 << 24) as f32
    }
}

#[test]
fn seeded_children_never_change_the_motion() {
    let mut rng = Lcg(2026);
    let states = [
        State::Stand,
        State::Walk,
        State::Back,
        State::Circle,
        State::Jump,
    ];
    let mut failures = Vec::new();
    for seed in 0..500 {
        let local = [
            rng.range(-0.8, 0.8),
            rng.range(-0.2, 1.3),
            rng.range(-0.8, 0.8),
        ];
        let size = rng.range(0.05, 0.25);
        let yaw = rng.range(0.0, std::f32::consts::TAU);
        let kid = match seed % 5 {
            0 => sphere(local, size),
            1 => cuboid(local, [size, rng.range(0.05, 0.3), rng.range(0.02, 0.2)]),
            2 => capsule(local, rng.range(0.05, 0.3), size),
            3 => compound(local, size, rng.range(0.1, 0.4)),
            _ => Kid {
                held: Held::Grandchild,
                ..sphere(local, size)
            },
        };
        let state = states[seed / 5 % states.len()];
        let d = diff(&run(state, None, yaw), &run(state, Some(&kid), yaw));
        if !d.identical {
            failures.push(row(&format!("seed {seed}"), state, &d));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The queries beside the moves: stand-up test, ground probe, resume and teleport.
#[test]
fn own_children_never_change_a_query() {
    for (name, kid) in named_kids().into_iter().chain(control_kids()) {
        let answers = |kid: Option<&Kid>| {
            let mut rig = Rig::new(State::Stand, kid, 0.0);
            let hero = rig.hero;
            for _ in 0..30 {
                let _ = move_character::<TestPose, Follow>(&mut rig.world, hero, [0.0, -0.05, 0.0]);
                rig.step();
            }
            let feet = rig.feet();
            let probe = probe_character_ground::<TestPose>(&rig.world, hero, feet)
                .unwrap()
                .map(|p| (Some(p.ground.entity) == rig.kid, p.rest_y));
            resize_character::<TestPose>(&mut rig.world, hero, 0.6).unwrap();
            rig.step();
            let fits = fits_character::<TestPose>(&rig.world, hero, HEIGHT).unwrap();
            let grown = resize_character::<TestPose>(&mut rig.world, hero, HEIGHT)
                .unwrap()
                .blocked_by
                .is_some();
            resize_character::<TestPose>(&mut rig.world, hero, 0.6).unwrap();
            rig.step();
            teleport_character::<TestPose>(&mut rig.world, hero, [4.0, 0.01, 4.0], 0.0).unwrap();
            let height_after = rig
                .world
                .get::<CharacterMotorState>(hero)
                .unwrap()
                .unwrap()
                .height;
            rig.step();
            suspend_character(&mut rig.world, hero).unwrap();
            rig.step();
            rig.step();
            let resume =
                resume_character::<TestPose>(&mut rig.world, hero, [4.0, 0.01, 4.0], 0.0, None);
            format!(
                "probe {probe:?} stand-up fits {fits} refused {grown}; teleport keeps crouch \
                 {height_after:?}; resume {resume:?}"
            )
        };
        assert_eq!(answers(Some(&kid)), answers(None), "{name}");
    }
}

/// `move_characters`: forty motors far apart, each with a child, against the same batch bare and
/// against one `move_character` call per motor.
#[test]
fn a_batch_with_children_equals_bare_and_serial() {
    let crowd = |kid: Option<&Kid>, batch: bool| {
        let mut world = World::new();
        static_box(
            &mut world,
            [0.0, -0.5, 0.0],
            [60.0, 0.5, 60.0],
            [0.0, 0.0, 0.0, 1.0],
        );
        let heroes: Vec<EntityId> = (0..40)
            .map(|i| {
                let hero = world.spawn();
                let feet = [
                    (i % 8) as f32 * 6.0 - 21.0,
                    0.01,
                    (i / 8) as f32 * 6.0 - 12.0,
                ];
                world.insert(hero, TestPose::at(feet)).unwrap();
                world.insert(hero, motor(Some("walker"))).unwrap();
                if let Some(kid) = kid {
                    add_kid(&mut world, hero, feet, kid);
                }
                hero
            })
            .collect();
        let mut schedule = Schedule::new();
        install::<TestPose, Follow>(&mut schedule, settings());
        let ctx = |f| SystemCtx::new(FrameIndex::new(f), TickRate::DEFAULT);
        schedule.run(&mut world, &ctx(0));
        let mut trace = Vec::new();
        for t in 0..TICKS as u64 {
            let moves: Vec<(EntityId, [f32; 3])> = heroes
                .iter()
                .map(|h| (*h, [0.0, -0.05, -3.0 * DT]))
                .collect();
            if batch {
                let mut out: Vec<Result<MoveReport, MotorError>> =
                    vec![Err(MotorError::NoPhysicsWorld); moves.len()];
                move_characters::<TestPose, Follow>(&mut world, &moves, &mut out);
            } else {
                for (hero, d) in moves {
                    move_character::<TestPose, Follow>(&mut world, hero, d).unwrap();
                }
            }
            schedule.run(&mut world, &ctx(t + 1));
            trace.extend(heroes.iter().map(|h| {
                world
                    .get::<TestPose>(*h)
                    .unwrap()
                    .unwrap()
                    .translation
                    .map(f32::to_bits)
            }));
        }
        trace
    };
    for (name, kid) in [
        ("hurtbox r0.3", sphere([0.0, 0.45, 0.0], 0.3)),
        ("shield 0.1", shield(0.1)),
    ] {
        let bare = crowd(None, true);
        let with = crowd(Some(&kid), true);
        let serial = crowd(Some(&kid), false);
        assert!(bare == with, "{name}: the child changes the batch");
        assert!(with == serial, "{name}: batch and serial differ");
    }
}

/// A body held by a `Joint` is not below the motor, so the motor names it in `IgnoreCollisions`.
/// Covers one position: a prop at the feet, under a motor walking forward.
#[test]
fn a_joint_held_prop_at_the_feet_changes_nothing_once_ignored() {
    let kid = Kid {
        held: Held::Joint,
        ..sphere([0.0, 0.05, 0.0], 0.1)
    };
    let mut travel = Vec::new();
    for (kid, ignore) in [(None, false), (Some(&kid), true)] {
        let mut rig = Rig::new(State::Stand, kid, 0.0);
        let hero = rig.hero;
        if ignore {
            let with = vec![rig.kid.unwrap()];
            rig.world.insert(hero, IgnoreCollisions { with }).unwrap();
        }
        for _ in 0..120 {
            move_character::<TestPose, Follow>(&mut rig.world, hero, [0.0, -0.05, -0.05]).unwrap();
            rig.step();
        }
        travel.push(rig.feet().map(f32::to_bits));
    }
    assert_eq!(travel[0], travel[1]);
}

// ---- one move at a time ----

/// A floor and a walking motor at the origin.
struct Yard {
    world: World,
    schedule: Schedule,
    frame: u64,
    hero: EntityId,
}

impl Yard {
    fn new<R: ParentPose>() -> Yard {
        let mut world = World::new();
        static_box(
            &mut world,
            [0.0, -0.5, 0.0],
            [30.0, 0.5, 30.0],
            [0.0, 0.0, 0.0, 1.0],
        );
        let mut schedule = Schedule::new();
        install::<TestPose, R>(&mut schedule, settings());
        let mut yard = Yard {
            world,
            schedule,
            frame: 0,
            hero: EntityId::new(0, 0),
        };
        yard.hero = yard.motor([0.0, 0.01, 0.0]);
        yard
    }

    fn motor(&mut self, feet: [f32; 3]) -> EntityId {
        let entity = self.world.spawn();
        self.world.insert(entity, TestPose::at(feet)).unwrap();
        self.world.insert(entity, motor(Some("walker"))).unwrap();
        self.world
            .insert(entity, CharacterMotorState::default())
            .unwrap();
        entity
    }

    fn body(
        &mut self,
        at: [f32; 3],
        shape: Shape,
        body: Body,
        parent: Option<EntityId>,
    ) -> EntityId {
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
        if let Some(parent) = parent {
            self.world.insert(entity, Parent(parent)).unwrap();
        }
        entity
    }

    /// A kinematic sphere of radius 0.15 at chest height.
    fn ball(&mut self, at: [f32; 3], parent: Option<EntityId>) -> EntityId {
        let shape = Shape::Sphere { radius: 0.15 };
        self.body(at, shape, Body::new_kinematic(), parent)
    }

    fn step(&mut self) {
        self.schedule.run(
            &mut self.world,
            &SystemCtx::new(FrameIndex::new(self.frame), TickRate::DEFAULT),
        );
        if let Some(p) = self.world.resource::<SystemPanic>() {
            panic!("{} panicked: {}", p.system, p.message);
        }
        self.frame += 1;
    }

    fn feet(&self, entity: EntityId) -> [f32; 3] {
        let pose = self.world.get::<TestPose>(entity).unwrap().unwrap();
        pose.translation
    }

    /// One call of `distance` along Z from where `entity` stands; the Z it ends at.
    fn z_after<R: ParentPose>(&mut self, entity: EntityId, distance: f32) -> f32 {
        move_character::<TestPose, R>(&mut self.world, entity, [0.0, -0.01, distance]).unwrap();
        self.feet(entity)[2]
    }

    /// [`move_character`] from inside a system, where a lookup across the phase boundary is
    /// recorded.
    fn move_in_system(&mut self, delta: [f32; 3]) {
        let hero = self.hero;
        let mut schedule = Schedule::new();
        schedule.add_system_shared(
            "mover",
            std::sync::Arc::new(move |world: &mut World, _: &SystemCtx| {
                move_character::<TestPose, NoParent>(world, hero, delta).unwrap();
            }),
        );
        let ctx = SystemCtx::new(FrameIndex::new(self.frame), TickRate::DEFAULT);
        schedule.run(&mut self.world, &ctx);
        if let Some(p) = self.world.resource::<SystemPanic>() {
            panic!("{} panicked: {}", p.system, p.message);
        }
    }

    fn has_body(&self, entity: EntityId) -> bool {
        self.world
            .resource::<PhysicsWorld>()
            .unwrap()
            .entities()
            .any(|e| e == entity)
    }
}

/// Where a 1 m move toward -Z ends with nothing in the way, and short of which it was blocked.
const THROUGH: f32 = -1.0;
const AHEAD: [f32; 3] = [0.0, 0.45, -0.6];
/// A move long enough to leave a body at [`AHEAD`] out of the capsule's reach.
const PAST: f32 = 1.5;

fn through(z: f32) -> bool {
    (z - THROUGH).abs() < 1e-4
}

fn static_or_rigid() -> [(&'static str, Body); 2] {
    let rigid = RigidBody {
        mass: 1.0,
        ..RigidBody::default()
    };
    [
        ("static", Body::new_static()),
        ("rigid", Body::Rigid(rigid)),
    ]
}

/// A resolver gives a parented body a world pose, and only a kinematic body may have one: the
/// static or rigid child has no body at all.
#[test]
fn a_static_or_rigid_child_under_a_resolver_has_no_body() {
    for (name, body) in static_or_rigid() {
        let mut yard = Yard::new::<Follow>();
        let hero = yard.hero;
        let shape = Shape::Sphere { radius: 0.15 };
        let child = yard.body(AHEAD, shape, body, Some(hero));
        yard.step();
        assert!(!yard.has_body(child), "{name}");
        let z = yard.z_after::<Follow>(hero, -1.0);
        assert!(through(z), "{name}: {z}");
    }
}

/// With `NoParent` the body stays, and the motor looks through it: it fits where the child is, a
/// move passes and the child is not pushed. The move ends well past it: the solver still parts a
/// rigid prop from a capsule that rests on it. A move alone would not tell for a rigid child, whose
/// wall-class hits never stop a slide.
#[test]
fn a_static_or_rigid_child_with_no_resolver_keeps_its_body_and_is_looked_through() {
    for (name, body) in static_or_rigid() {
        for parented in [true, false] {
            let mut yard = Yard::new::<NoParent>();
            let hero = yard.hero;
            let shape = Shape::Sphere { radius: 0.15 };
            let at = [0.0, 0.15, -0.6];
            let prop = yard.body(at, shape, body, parented.then_some(hero));
            yard.step();
            assert!(yard.has_body(prop), "{name}");
            let there = [0.0, 0.01, at[2]];
            let fit = character_fit::<TestPose>(&yard.world, hero, None, there, 0.0);
            let z = yard.z_after::<NoParent>(hero, -PAST);
            yard.step();
            yard.step();
            if parented {
                assert_eq!(fit, Ok(None), "{name}");
                assert!((z + PAST).abs() < 1e-4, "{name}: {z}");
                assert_eq!(yard.feet(prop)[2], at[2], "{name} was pushed");
            } else {
                assert_eq!(fit, Ok(Some(prop)), "{name}, the control");
                assert!(name == "rigid" || z > at[2], "the control must block: {z}");
            }
        }
    }
}

/// A despawned collider stays until the next write, and the record of the last write says whose it
/// was.
#[test]
fn a_child_despawned_this_tick_is_looked_through() {
    let mut yard = Yard::new::<Follow>();
    let hero = yard.hero;
    let child = yard.ball(AHEAD, Some(hero));
    yard.step();
    yard.world.despawn(child).unwrap();
    let z = yard.z_after::<Follow>(hero, -1.0);
    assert!(through(z), "{z}");
}

#[test]
fn the_owner_is_cleared_when_the_parent_goes() {
    // With another `Parent` left in the world, and with the child's the last one.
    for others in [true, false] {
        let mut yard = Yard::new::<Follow>();
        let hero = yard.hero;
        if others {
            let root = yard.ball([20.0, 2.0, 20.0], None);
            yard.ball([0.0; 3], Some(root));
        }
        let child = yard.ball(AHEAD, Some(hero));
        yard.step();
        yard.world.remove::<Parent>(child).unwrap();
        yard.step();
        yard.world.despawn(child).unwrap();
        let z = yard.z_after::<Follow>(hero, -1.0);
        assert!(z > -0.5, "others {others}: {z}");
    }
}

/// A `Parent` cycle ends the walk at the cap: the step returns, and a cycle with no motor in it
/// blocks.
#[test]
fn a_parent_cycle_ends() {
    let mut yard = Yard::new::<NoParent>();
    let hero = yard.hero;
    let near = yard.ball(AHEAD, None);
    let far = yard.ball([0.0, 0.45, 3.0], Some(near));
    yard.world.insert(near, Parent(far)).unwrap();
    yard.step();
    let z = yard.z_after::<NoParent>(hero, -1.0);
    assert!(z > -0.5, "{z}");
}

/// A `Parent` naming a presentation entity is not followed: the collider blocks as ground and as a
/// wall, and no walk reaches across the phase boundary.
#[test]
fn a_presentation_parent_is_never_looked_up() {
    let mut yard = Yard::new::<NoParent>();
    let hero = yard.hero;
    let shown = yard.world.spawn_presentation();
    let shape = Shape::Box {
        half_extents: [0.4, 0.2, 0.4],
    };
    let crate_ = yard.body([0.0, 0.2, 0.0], shape, Body::new_kinematic(), Some(shown));
    yard.ball([0.0, 0.85, -0.6], Some(shown));
    yard.world
        .get_mut::<TestPose>(hero)
        .unwrap()
        .unwrap()
        .translation = [0.0, 0.41, 0.0];
    yard.world.take_boundary_crossings();
    yard.step();
    for _ in 0..3 {
        yard.move_in_system([0.0, -0.05, 0.0]);
        yard.step();
    }
    let state = yard
        .world
        .get::<CharacterMotorState>(hero)
        .unwrap()
        .unwrap();
    assert_eq!(
        state.ground,
        Some(crate_),
        "the motor must stand on the crate"
    );
    yard.move_in_system([0.0, -0.01, -1.0]);
    let z = yard.feet(hero)[2];
    assert!(z > -0.5, "{z}");
    let crossed = yard.world.take_boundary_crossings();
    assert_eq!(crossed.len(), 0);
}

/// Of nested motors the outermost is recorded: it looks through a despawned grandchild, and the
/// inner motor, which could look through the live one, is blocked until the next write.
#[test]
fn nested_motors_record_the_outermost() {
    for (despawn, inner_passes) in [(false, true), (true, false)] {
        for outer_moves in [true, false] {
            let mut yard = Yard::new::<NoParent>();
            let outer = yard.hero;
            let inner = yard.motor([0.0, 0.01, 3.0]);
            yard.world.insert(inner, Parent(outer)).unwrap();
            let child = yard.ball([0.0, 0.45, 2.4], Some(inner));
            yard.step();
            if despawn {
                yard.world.despawn(child).unwrap();
            }
            if outer_moves {
                teleport_character::<TestPose>(&mut yard.world, outer, [0.0, 0.01, 1.8], 0.0)
                    .unwrap();
                let z = yard.z_after::<NoParent>(outer, 0.5);
                assert!((z - 2.3).abs() < 1e-4, "outer, despawn {despawn}: {z}");
            } else {
                let z = yard.z_after::<NoParent>(inner, -0.5);
                assert_eq!((z - 2.5).abs() < 1e-4, inner_passes, "inner: {z}");
            }
        }
    }
}

#[test]
fn another_characters_child_still_blocks() {
    for ignored in [false, true] {
        let mut yard = Yard::new::<Follow>();
        let hero = yard.hero;
        let other = yard.motor([0.0, 0.01, -3.0]);
        yard.ball([0.0, 0.45, 2.4], Some(other));
        if ignored {
            let with = vec![other];
            yard.world.insert(hero, IgnoreCollisions { with }).unwrap();
        }
        yard.step();
        let z = yard.z_after::<Follow>(hero, -1.0);
        assert!(z > -0.5, "ignored {ignored}: {z}");
    }
}

/// The hierarchy is read live: a child taken away blocks, and a prop picked up does not, in the
/// same tick.
#[test]
fn a_reparent_counts_at_once() {
    let mut yard = Yard::new::<Follow>();
    let hero = yard.hero;
    let child = yard.ball(AHEAD, Some(hero));
    yard.step();
    yard.world.remove::<Parent>(child).unwrap();
    let z = yard.z_after::<Follow>(hero, -1.0);
    assert!(z > -0.5, "taken away: {z}");

    let mut yard = Yard::new::<Follow>();
    let hero = yard.hero;
    let prop = yard.ball(AHEAD, None);
    yard.step();
    yard.world.insert(prop, Parent(hero)).unwrap();
    let z = yard.z_after::<Follow>(hero, -1.0);
    assert!(through(z), "picked up: {z}");
}

#[test]
fn a_ceiling_despawned_this_tick_still_blocks() {
    let mut yard = Yard::new::<Follow>();
    let hero = yard.hero;
    let shape = Shape::Box {
        half_extents: [1.0, 0.1, 1.0],
    };
    let ceiling = yard.body([0.0, 1.2, 0.0], shape, Body::new_static(), None);
    yard.step();
    yard.world.despawn(ceiling).unwrap();
    move_character::<TestPose, Follow>(&mut yard.world, hero, [0.0, 1.0, 0.0]).unwrap();
    assert!(yard.feet(hero)[1] < 0.3, "{:?}", yard.feet(hero));
}

#[test]
fn six_children_at_once_change_nothing() {
    let mut yard = Yard::new::<Follow>();
    let hero = yard.hero;
    for at in [
        [0.0, 0.45, -0.4],
        [0.0, 0.45, 0.0],
        [0.4, 0.45, 0.0],
        [-0.4, 0.45, 0.0],
        [0.0, 1.0, 0.0],
        [0.0, 0.05, 0.3],
    ] {
        yard.ball(at, Some(hero));
    }
    yard.step();
    let z = yard.z_after::<Follow>(hero, -1.0);
    assert!(through(z), "{z}");
    assert!(yard.feet(hero)[0].abs() < 1e-6);
}

/// The carry's sweep reaches far past what the move gathered, so it walks the BVH: the child, still
/// where the last write left it, is looked through there too.
#[test]
fn a_carry_that_leaves_the_gather_looks_through_the_child() {
    let ride = |child: bool| {
        let mut yard = Yard::new::<Follow>();
        let hero = yard.hero;
        let shape = Shape::Box {
            half_extents: [1.0, 0.1, 1.0],
        };
        let platform = yard.body([0.0, 0.9, 0.0], shape, Body::new_kinematic(), None);
        yard.world
            .get_mut::<TestPose>(hero)
            .unwrap()
            .unwrap()
            .translation = [0.0, 1.01, 0.0];
        if child {
            yard.ball([0.45, 0.45, 0.0], Some(hero));
        }
        yard.step();
        for _ in 0..5 {
            move_character::<TestPose, Follow>(&mut yard.world, hero, [0.0, -0.05, 0.0]).unwrap();
            yard.step();
        }
        yard.world
            .get_mut::<TestPose>(platform)
            .unwrap()
            .unwrap()
            .translation[0] = 8.0;
        move_character::<TestPose, Follow>(&mut yard.world, hero, [0.0, -0.01, 0.0]).unwrap();
        yard.feet(hero)
    };
    let (with, bare) = (ride(true), ride(false));
    assert!(bare[0] > 7.9, "the platform must carry: {bare:?}");
    assert_eq!(with, bare);
}

/// A probe gathers nothing, so its rays and casts walk the BVH.
#[test]
fn a_probe_looks_through_a_child_under_the_feet() {
    let probe = |child: bool| {
        let mut yard = Yard::new::<Follow>();
        let hero = yard.hero;
        if child {
            let shape = Shape::Box {
                half_extents: [0.4, 0.02, 0.4],
            };
            yard.body([0.0, -0.06, 0.0], shape, Body::new_kinematic(), Some(hero));
        }
        yard.world
            .get_mut::<TestPose>(hero)
            .unwrap()
            .unwrap()
            .translation = [0.0, 0.1, 0.0];
        yard.step();
        let probe = probe_character_ground::<TestPose>(&yard.world, hero, [0.0, 0.1, 0.0]);
        probe.unwrap().map(|p| (p.ground.entity, p.rest_y))
    };
    let bare = probe(false);
    assert!(bare.is_some(), "the floor must be in reach");
    assert_eq!(probe(true).map(|p| p.1), bare.map(|p| p.1));
}

/// The overlap queries: a child where the grown or resumed capsule would be is not in the way.
#[test]
fn a_child_overhead_never_refuses_a_fit() {
    for posted in [false, true] {
        let mut yard = Yard::new::<Follow>();
        let hero = yard.hero;
        if posted {
            yard.ball([0.0, 0.8, 0.0], Some(hero));
        }
        yard.step();
        resize_character::<TestPose>(&mut yard.world, hero, 0.6).unwrap();
        yard.step();
        let world = &yard.world;
        assert_eq!(fits_character::<TestPose>(world, hero, HEIGHT), Ok(true));
        let feet = yard.feet(hero);
        assert_eq!(
            character_fit::<TestPose>(&yard.world, hero, None, feet, 0.0),
            Ok(None),
            "child {posted}"
        );
        let grown = resize_character::<TestPose>(&mut yard.world, hero, HEIGHT).unwrap();
        assert_eq!(grown.blocked_by, None, "child {posted}");
        suspend_character(&mut yard.world, hero).unwrap();
        yard.step();
        let back = resume_character::<TestPose>(&mut yard.world, hero, feet, 0.0, None).unwrap();
        assert!(back.resumed, "child {posted}: {back:?}");
    }
}

#[test]
fn a_crate_picked_up_from_underfoot_does_not_carry_its_holder() {
    let mut yard = Yard::new::<Follow>();
    let hero = yard.hero;
    let shape = Shape::Box {
        half_extents: [0.4, 0.2, 0.4],
    };
    let crate_ = yard.body([0.0, 0.2, 0.0], shape, Body::new_kinematic(), None);
    yard.world
        .get_mut::<TestPose>(hero)
        .unwrap()
        .unwrap()
        .translation = [0.0, 0.41, 0.0];
    yard.step();
    for _ in 0..5 {
        move_character::<TestPose, Follow>(&mut yard.world, hero, [0.0, -0.05, 0.0]).unwrap();
        yard.step();
    }
    let state = yard
        .world
        .get::<CharacterMotorState>(hero)
        .unwrap()
        .unwrap();
    assert_eq!(
        state.ground,
        Some(crate_),
        "the motor must stand on the crate"
    );
    let before = yard.feet(hero);
    yard.world.insert(crate_, Parent(hero)).unwrap();
    yard.world
        .get_mut::<TestPose>(crate_)
        .unwrap()
        .unwrap()
        .translation = [0.5, 0.8, -0.5];
    yard.step();
    let report =
        move_character::<TestPose, Follow>(&mut yard.world, hero, [0.0, 0.0, 0.0]).unwrap();
    assert_eq!(report.platform, Default::default());
    let after = yard.feet(hero);
    assert_eq!((after[0], after[2]), (before[0], before[2]));
}

/// A crowd large enough to be split over threads, each motor with a child ahead. All move as one
/// and nothing stands in their way: a queue would close up onto the children of those behind, which
/// do block.
#[test]
fn a_crowd_with_children_is_equal_at_one_and_eight_threads() {
    let crowd = |child: bool| {
        let mut yard = Yard::new::<Follow>();
        let heroes: Vec<EntityId> = (0..400)
            .map(|i| {
                // Clear of the yard's own hero at the origin.
                let feet = [
                    (i % 20) as f32 * 0.9 + 1.5,
                    0.01,
                    (i / 20) as f32 * 0.9 + 2.0,
                ];
                let hero = yard.motor(feet);
                if child {
                    yard.ball([0.0, 0.45, -0.4], Some(hero));
                }
                hero
            })
            .collect();
        yard.step();
        let moves: Vec<(EntityId, [f32; 3])> = heroes
            .iter()
            .map(|h| (*h, [0.0, -0.05, -3.0 * DT]))
            .collect();
        let mut trace = Vec::new();
        for _ in 0..60 {
            let mut out: Vec<Result<MoveReport, MotorError>> =
                vec![Err(MotorError::NoPhysicsWorld); moves.len()];
            move_characters::<TestPose, Follow>(&mut yard.world, &moves, &mut out);
            yard.step();
            trace.extend(heroes.iter().map(|h| yard.feet(*h).map(f32::to_bits)));
        }
        trace
    };
    let at = |threads, child| ludion_core::par::with_threads(threads, || crowd(child));
    let one = at(1, true);
    assert!(one == at(8, true), "1 and 8 threads differ");
    assert!(one == at(1, false), "the children change the crowd");
}
