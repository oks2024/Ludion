//! Rapier bodies, joints and queries at ±50 km: every case is compared with the same setup at the
//! origin, positions taken relative to the place in f64. `f32` spacing at 50 km is 3.9 mm per axis,
//! so the bounds are a few spacings, not zero.

mod common;

use common::{TestPose, pose_of, tick};
use ludion_core::ids::EntityId;
use ludion_ecs::{Schedule, World};
use ludion_physics::{NoParent, PhysicsSettings, PhysicsSpace, PhysicsWorld, QueryFilter, install};
use ludion_spatial::{Body, Collider, Joint, JointKind, RigidBody, Shape, Velocity};

/// The origin first: every row is compared with it.
const PLACES: [[f32; 3]; 9] = [
    [0.0, 0.0, 0.0],
    [49_999.713, 0.0, 0.0],
    [-49_999.713, 0.0, 0.0],
    [0.0, 49_999.713, 0.0],
    [0.0, -49_999.713, 0.0],
    [0.0, 0.0, 49_999.713],
    [0.0, 0.0, -49_999.713],
    [49_999.713, 10_000.37, -49_999.713],
    [-49_152.0, -10_000.37, 49_152.0],
];

fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

/// `p - base` in f64, exact for f32 inputs.
fn rel(p: [f32; 3], base: [f32; 3]) -> [f64; 3] {
    [0, 1, 2].map(|i| f64::from(p[i]) - f64::from(base[i]))
}

fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3)
        .map(|i| (a[i] - b[i]) * (a[i] - b[i]))
        .sum::<f64>()
        .sqrt()
}

struct Sim {
    world: World,
    schedule: Schedule,
    frame: u64,
}

impl Sim {
    fn new(solver_iterations: u32) -> Sim {
        let mut settings = PhysicsSettings::new(PhysicsSpace::Free);
        settings.solver_iterations = solver_iterations;
        let mut schedule = Schedule::new();
        install::<TestPose, NoParent>(&mut schedule, settings);
        Sim {
            world: World::new(),
            schedule,
            frame: 0,
        }
    }

    fn spawn(&mut self, at: [f32; 3], shape: Shape, body: Body) -> EntityId {
        let e = self.world.spawn();
        self.world.insert(e, TestPose::at(at)).unwrap();
        let collider = Collider {
            shape,
            body,
            layer: None,
            sensor: false,
        };
        self.world.insert(e, collider).unwrap();
        e
    }

    fn set_velocity(&mut self, e: EntityId, linear: [f32; 3]) {
        let velocity = Velocity {
            linear,
            angular: [0.0; 3],
        };
        self.world.insert(e, velocity).unwrap();
    }

    fn tick(&mut self) {
        tick(&mut self.world, &mut self.schedule, self.frame);
        self.frame += 1;
    }

    fn pose(&self, e: EntityId) -> TestPose {
        pose_of(&self.world, e)
    }

    fn physics(&self) -> &PhysicsWorld {
        self.world.resource::<PhysicsWorld>().unwrap()
    }
}

fn cube(half: f32) -> Shape {
    Shape::Box {
        half_extents: [half; 3],
    }
}

fn floor(sim: &mut Sim, base: [f32; 3], friction: f32) {
    let mut body = Body::new_static();
    if let Body::Static(material) = &mut body {
        material.friction = friction;
    }
    let shape = Shape::Box {
        half_extents: [20.0, 0.5, 20.0],
    };
    sim.spawn(add(base, [0.0, -0.5, 0.0]), shape, body);
}

const REST_TICKS: u64 = 600;
/// The pose must not change by one bit over this tail.
const STILL_TICKS: u64 = 60;

struct Settled {
    /// Each box's final translation relative to the place, and its rotation.
    poses: Vec<([f64; 3], [f32; 4])>,
    /// The first tick at which every box slept.
    slept: Option<u64>,
    /// The last tick on which any box's pose changed.
    last_change: u64,
}

/// `n` cubes of half `h`, stacked from `lift` above a floor.
fn settle(base: [f32; 3], n: usize, h: f32, lift: f32, iterations: u32) -> Settled {
    let mut sim = Sim::new(iterations);
    floor(&mut sim, base, 0.5);
    let boxes: Vec<_> = (0..n)
        .map(|i| {
            let y = lift + h + 2.0 * h * i as f32;
            let body = Body::Rigid(RigidBody::default());
            sim.spawn(add(base, [0.0, y, 0.0]), cube(h), body)
        })
        .collect();
    let mut slept = None;
    let mut last_change = 0;
    let mut previous: Vec<TestPose> = boxes.iter().map(|&b| sim.pose(b)).collect();
    for t in 0..REST_TICKS {
        sim.tick();
        let now: Vec<TestPose> = boxes.iter().map(|&b| sim.pose(b)).collect();
        if now != previous {
            last_change = t;
        }
        previous = now;
        if slept.is_none()
            && boxes
                .iter()
                .all(|&b| sim.physics().is_sleeping(b) == Some(true))
        {
            slept = Some(t);
        }
    }
    let poses = previous
        .iter()
        .map(|p| (rel(p.translation, base), p.rotation))
        .collect();
    Settled {
        poses,
        slept,
        last_change,
    }
}

/// `1 - |a·b|`: zero for the same orientation.
fn turn(a: [f32; 4], b: [f32; 4]) -> f64 {
    1.0 - (0..4)
        .map(|i| f64::from(a[i]) * f64::from(b[i]))
        .sum::<f64>()
        .abs()
}

/// The rest, stack and fall scenes: `(name, boxes, half extent, lift, allowed drift in metres)`.
const SCENES: [(&str, usize, f32, f32, f64); 8] = [
    ("resting 1 m box", 1, 0.5, 0.0, 0.004),
    ("2-box stack", 2, 0.25, 0.0, 0.004),
    ("3-box stack", 3, 0.25, 0.0, 0.004),
    ("5-box stack", 5, 0.25, 0.0, 0.008),
    ("10-box stack", 10, 0.25, 0.0, 0.015),
    ("fall 0.1 m box", 1, 0.05, 1.0, 0.004),
    ("fall 0.5 m box", 1, 0.25, 1.0, 0.004),
    ("fall 1 m box", 1, 0.5, 1.0, 0.004),
];

#[test]
fn boxes_rest_stack_and_fall_the_same_at_every_place() {
    let mut failures = Vec::new();
    for (name, n, h, lift, allowed) in SCENES {
        let origin = settle(PLACES[0], n, h, lift, 4);
        for base in PLACES {
            let run = settle(base, n, h, lift, 4);
            let (mut far, mut turned) = (0.0f64, 0.0f64);
            for (a, b) in run.poses.iter().zip(&origin.poses) {
                far = far.max(dist(a.0, b.0));
                turned = turned.max(turn(a.1, b.1));
            }
            let row = format!(
                "{name} | {base:?} | {:.3} mm | turn {turned:.2e} | slept {:?} | still from t{}",
                far * 1000.0,
                run.slept,
                run.last_change
            );
            println!("{row}");
            // 50 km up is beyond the claimed vertical extent of 10 km: a tall stack there creeps
            // and may never sleep, so it only has to stand.
            let good = if n == 10 && base[1].abs() > 10_001.0 {
                far <= 0.2
            } else {
                let still = REST_TICKS - STILL_TICKS;
                let rests = run.slept.is_some_and(|t| t < still) && run.last_change < still;
                rests && far <= allowed && turned <= 1e-4
            };
            if !good {
                failures.push(row);
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Offsets from the box's mid plane along y. The box's face is at 1.0; a shape cast of radius 0.1
/// reaches it until 1.1.
const EDGES: [f32; 14] = [
    0.0, 0.3, 0.7, 0.99, 0.998, 0.999, 1.001, 1.002, 1.01, 1.02, 1.05, 1.096, 1.104, 1.2,
];

#[test]
fn rays_and_shape_casts_hit_exactly_the_stored_geometry() {
    for base in PLACES {
        let mut sim = Sim::new(4);
        let target = add(base, [5.0, 0.0, 0.0]);
        sim.spawn(target, cube(1.0), Body::new_static());
        let ball = add(base, [0.0, 10.0, 8.0]);
        sim.spawn(ball, Shape::Sphere { radius: 0.5 }, Body::new_static());
        sim.tick();
        let physics = sim.physics();
        let filter = QueryFilter::new();
        let (mut distance, mut point, mut casts) = (0.0f64, 0.0f64, 0);
        let mut cast_point = 0.0f64;
        for dy in EDGES {
            for sign in [-1.0f32, 1.0] {
                let origin = add(base, [0.0, sign * dy, 0.0137]);
                // The truth comes from the stored positions, which rounding may have moved. A ray
                // exactly on an edge may answer either way.
                let off = (f64::from(origin[1]) - f64::from(target[1])).abs();
                let face = f64::from(target[0]) - 1.0 - f64::from(origin[0]);
                let at = rel(origin, base);
                let want = [rel(target, base)[0] - 1.0, at[1], at[2]];

                let rays = physics
                    .ray_cast(origin, [1.0, 0.0, 0.0], 50.0, &filter)
                    .unwrap();
                if off != 1.0 {
                    assert_eq!(!rays.is_empty(), off < 1.0, "ray {base:?} off {off}");
                }
                if off < 0.99 {
                    let hit = rays[0];
                    distance = distance.max((f64::from(hit.distance) - face).abs());
                    point = point.max(dist(rel(hit.point, base), want));
                }

                let sphere = Shape::Sphere { radius: 0.1 };
                let rotation = [0.0, 0.0, 0.0, 1.0];
                let swept = physics
                    .shape_cast(&sphere, origin, rotation, [1.0, 0.0, 0.0], 50.0, &filter)
                    .unwrap();
                let reach = 1.0 + f64::from(0.1f32);
                if (off - reach).abs() > 1e-6 {
                    assert_eq!(!swept.is_empty(), off < reach, "cast {base:?} off {off}");
                }
                if off < 0.99 {
                    let hit = swept[0];
                    let radius = f64::from(0.1f32);
                    distance = distance.max((f64::from(hit.distance) - (face - radius)).abs());
                    cast_point = cast_point.max(dist(rel(hit.point, base), want));
                    casts += 1;
                }
            }
        }
        assert!(casts >= 6, "{base:?}: too few hits to mean anything");

        let mut ball_distance = 0.0f64;
        for i in 0..40 {
            let origin = add(
                base,
                [-6.0 + 0.013 * i as f32, 10.0 + 0.011 * i as f32, 8.0],
            );
            let o = rel(origin, base);
            let c = rel(ball, base);
            let off = ((o[1] - c[1]) * (o[1] - c[1]) + (o[2] - c[2]) * (o[2] - c[2])).sqrt();
            let hits = physics
                .ray_cast(origin, [1.0, 0.0, 0.0], 50.0, &filter)
                .unwrap();
            if (off - 0.5).abs() < 0.001 {
                continue;
            }
            assert_eq!(!hits.is_empty(), off < 0.5, "ball {base:?} off {off}");
            if off < 0.45 {
                let want = c[0] - o[0] - (0.25 - off * off).sqrt();
                ball_distance = ball_distance.max((f64::from(hits[0].distance) - want).abs());
            }
        }
        println!(
            "queries {base:?} | box distance {:.4} mm | ray point {:.4} mm | cast point {:.4} mm | ball distance {:.4} mm",
            distance * 1000.0,
            point * 1000.0,
            cast_point * 1000.0,
            ball_distance * 1000.0
        );
        assert!(
            distance <= 0.000_05,
            "{base:?}: hit distance off by {distance}"
        );
        assert!(point <= 0.000_05, "{base:?}: hit point off by {point}");
        assert!(
            ball_distance <= 0.004,
            "{base:?}: ball off by {ball_distance}"
        );
        assert!(
            cast_point <= 0.001,
            "{base:?}: cast point off by {cast_point}"
        );
    }
}

fn quat_rotate(q: [f32; 4], v: [f64; 3]) -> [f64; 3] {
    let [x, y, z, w] = q.map(f64::from);
    let t = [
        2.0 * (y * v[2] - z * v[1]),
        2.0 * (z * v[0] - x * v[2]),
        2.0 * (x * v[1] - y * v[0]),
    ];
    [
        v[0] + w * t[0] + y * t[2] - z * t[1],
        v[1] + w * t[1] + z * t[0] - x * t[2],
        v[2] + w * t[2] + x * t[1] - y * t[0],
    ]
}

/// A static anchor and five ball-jointed spheres let go level. The largest joint gap over ticks
/// 600..900, in metres.
fn chain_gap(base: [f32; 3], damping: f32, iterations: u32) -> f64 {
    let mut sim = Sim::new(iterations);
    let sphere = Shape::Sphere { radius: 0.1 };
    let top = add(base, [0.0, 3.0, 0.0]);
    let mut links = vec![sim.spawn(top, sphere.clone(), Body::new_static())];
    for i in 1..=5 {
        let body = Body::Rigid(RigidBody {
            linear_damping: damping,
            angular_damping: damping,
            ..RigidBody::default()
        });
        let e = sim.spawn(add(top, [0.4 * i as f32, 0.0, 0.0]), sphere.clone(), body);
        let joint = Joint {
            a: links[i - 1],
            b: e,
            kind: JointKind::Ball { limits: None },
            anchor: [0.2, 0.0, 0.0],
            break_impulse: None,
            collide: false,
            zero: None,
        };
        sim.world.insert(e, joint).unwrap();
        links.push(e);
    }
    let mut max = 0.0f64;
    for t in 0..900 {
        sim.tick();
        if t < 600 {
            continue;
        }
        for pair in links.windows(2) {
            let (a, b) = (sim.pose(pair[0]), sim.pose(pair[1]));
            let (pa, pb) = (rel(a.translation, base), rel(b.translation, base));
            let ra = quat_rotate(a.rotation, [0.2, 0.0, 0.0]);
            let rb = quat_rotate(b.rotation, [-0.2, 0.0, 0.0]);
            let gap = dist(
                [0, 1, 2].map(|i| pa[i] + ra[i]),
                [0, 1, 2].map(|i| pb[i] + rb[i]),
            );
            max = max.max(gap);
        }
    }
    max
}

#[test]
fn a_ball_joint_chain_stays_together_at_every_place() {
    for damping in [0.0f32, 1.0] {
        for base in PLACES {
            let gap = chain_gap(base, damping, 4);
            println!(
                "chain damping {damping} | {base:?} | max gap {:.3} mm",
                gap * 1000.0
            );
            assert!(gap <= 0.015, "{base:?} damping {damping}: gap {gap} m");
        }
    }
}

/// The axis on which `base` is farthest out, among `axes`.
fn far_axis(base: [f32; 3], axes: &[usize]) -> usize {
    axes.iter().copied().fold(axes[0], |best, i| {
        if base[i].abs() > base[best].abs() {
            i
        } else {
            best
        }
    })
}

/// Percent error of the distance a 1 m box covers along `axis` in 10 s after being given `v` once.
/// `floating` takes gravity and the floor away.
fn pushed(base: [f32; 3], v: f32, floating: bool, axis: usize, iterations: u32) -> f64 {
    let mut sim = Sim::new(iterations);
    let body = RigidBody {
        friction: 0.0,
        gravity_scale: if floating { 0.0 } else { 1.0 },
        sleep_after_ticks: Some(1_000_000),
        ..RigidBody::default()
    };
    if !floating {
        floor(&mut sim, base, 0.0);
    }
    let e = sim.spawn(add(base, [0.0, 0.5, 0.0]), cube(0.5), Body::Rigid(body));
    sim.set_velocity(e, [0.0; 3]);
    sim.tick();
    sim.tick();
    let start = sim.pose(e).translation;
    let mut velocity = [0.0; 3];
    velocity[axis] = v;
    sim.set_velocity(e, velocity);
    for _ in 0..600 {
        sim.tick();
    }
    let moved = f64::from(sim.pose(e).translation[axis]) - f64::from(start[axis]);
    let asked = f64::from(v) * 10.0;
    (moved - asked) / asked * 100.0
}

const SPEEDS: [f32; 7] = [0.1, 0.3, 0.5, 1.0, 2.0, 4.7, 10.0];

/// Where a box pushed along `base` moves: the farthest axis, horizontal if it rides the floor.
fn push_axis(base: [f32; 3], floating: bool) -> usize {
    if floating {
        far_axis(base, &[0, 1, 2])
    } else {
        far_axis(base, &[0, 2])
    }
}

/// Rapier integrates in quarter ticks, so at 50 km a body slower than 0.47 m/s rounds away and one
/// from 4.7 m/s up keeps its speed within 10 %. These are the default settings.
#[test]
fn slow_rigid_motion_has_a_threshold_at_50_km() {
    for base in PLACES {
        for floating in [true, false] {
            let axis = push_axis(base, floating);
            let out_there = base[axis].abs() > 32_768.0;
            for v in [0.1f32, 0.3, 4.7, 10.0] {
                let error = pushed(base, v, floating, axis, 4);
                let kind = if floating { "floating" } else { "on floor" };
                if v >= 4.7 {
                    assert!(error.abs() <= 10.0, "{base:?} {kind} {v} m/s: {error} %");
                } else if out_there {
                    assert!(error <= -99.0, "{base:?} {kind} {v} m/s moved: {error} %");
                }
            }
        }
    }
}

/// The numbers behind the thresholds, at the default 4 solver iterations and at 1, with the
/// 10-box stack and the joint chain at both. It asserts nothing; run it with
/// `cargo test --release -p ludion-physics --test far_extent -- --ignored --nocapture`.
#[test]
#[ignore = "prints a table"]
fn print_slow_motion_table() {
    println!("place | body | iterations | speed error % at {SPEEDS:?} m/s");
    for base in PLACES {
        for floating in [true, false] {
            let axis = push_axis(base, floating);
            for iterations in [4, 1] {
                let cells =
                    SPEEDS.map(|v| format!("{:+.1}", pushed(base, v, floating, axis, iterations)));
                let kind = if floating { "floating" } else { "on floor" };
                println!(
                    "{base:?} axis {axis} | {kind} | {iterations} | {}",
                    cells.join(" ")
                );
            }
        }
    }
    println!("place | iterations | 10-box stack: drift mm, slept | chain gap mm damping 0, 1");
    let origins = [4, 1].map(|i| settle(PLACES[0], 10, 0.25, 0.0, i));
    for base in PLACES {
        for (iterations, origin) in [4, 1].into_iter().zip(&origins) {
            let run = settle(base, 10, 0.25, 0.0, iterations);
            let drift = run
                .poses
                .iter()
                .zip(&origin.poses)
                .map(|(a, b)| dist(a.0, b.0))
                .fold(0.0, f64::max);
            let top = run.poses[9].0;
            println!(
                "{base:?} | {iterations} | drift {:.3} top y {:.3} m xz {:.3} mm slept {:?} still from t{} | {:.3} {:.3}",
                drift * 1000.0,
                top[1],
                (top[0] * top[0] + top[2] * top[2]).sqrt() * 1000.0,
                run.slept,
                run.last_change,
                chain_gap(base, 0.0, iterations) * 1000.0,
                chain_gap(base, 1.0, iterations) * 1000.0,
            );
        }
    }
}
