//! Where a motor's grid query spends its time: parry's enumeration, the cull bounds, the closed
//! form, and the world query around it, beside the flat box's own split.

use std::hint::black_box;
use std::time::Instant;

use ludion_core::math::{cos, sin};
use ludion_core::time::{FrameIndex, TickRate};
use ludion_ecs::{Schedule, SystemCtx, World};
use ludion_spatial::{Body, Collider as SpatialCollider, Shape, Velocity};
use rapier3d::parry::bounding_volume::{Aabb, BoundingVolume};
use rapier3d::parry::shape::HeightField;
use rapier3d::parry::utils::Array2;
use rapier3d::prelude::Vector;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::motor::capsule_box::{self, CAST_ACCEPT, LocalContact, LocalHit};
use crate::motor::capsule_grid::{
    GridCast, capsule_aabb, cast, cast_unculled, contact, contact_beyond, contact_unculled,
    triangle_cast, triangle_contact,
};
use crate::motor::sweep::Capsule;
use crate::{NoParent, PhysicsPose, PhysicsSettings, PhysicsSpace, PhysicsWorld, QueryFilter};

const QUERIES: usize = 100_000;

const SIDE: usize = 257;
const EXTENT: f32 = (SIDE - 1) as f32;
const HALF: f32 = EXTENT / 2.0;

const RADIUS: f32 = 0.35;
const HEIGHT: f32 = 1.6;
const SKIN: f32 = 0.01;
const SNAP: f32 = 0.25;
const MARGIN: f32 = 2.0 * SKIN + 1e-3;
const HALF_HEIGHT: f32 = HEIGHT / 2.0 - RADIUS;

const IDENTITY: [f32; 4] = [0.0, 0.0, 0.0, 1.0];
const BOX_HALF: [f32; 3] = [HALF, 0.5, HALF];

struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> f32 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 40) as f32 / (1u64 << 24) as f32
    }
}

/// The T0 bench's hills and river cut.
fn height(x: f32, z: f32) -> f32 {
    const TAU: f32 = std::f32::consts::TAU;
    let hills = 5.0 * sin(TAU * x / 200.0) * sin(TAU * z / 260.0) + 2.0 * sin(TAU * (x + z) / 90.0);
    let xc = EXTENT / 2.0 + 0.06 * EXTENT * sin(TAU * z / (0.6 * EXTENT));
    let d = (x - xc).abs();
    let cut = if d <= 6.0 {
        3.0
    } else if d < 12.0 {
        3.0 * (12.0 - d) / 6.0
    } else {
        0.0
    };
    hills - cut
}

/// The height of the triangulated surface at the field's local `(x, z)`, by parry's cell split.
fn surface(x: f32, z: f32) -> f32 {
    let (gx, gz) = (x + HALF, z + HALF);
    let (c, r) = (gx.floor(), gz.floor());
    let (u, v) = (gx - c, gz - r);
    let (y00, y10) = (height(c, r), height(c, r + 1.0));
    let (y01, y11) = (height(c + 1.0, r), height(c + 1.0, r + 1.0));
    if u + v <= 1.0 {
        y00 + u * (y01 - y00) + v * (y10 - y00)
    } else {
        y11 + (1.0 - u) * (y10 - y11) + (1.0 - v) * (y01 - y11)
    }
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Default)]
struct Placed {
    translation: [f32; 3],
    rotation: [f32; 4],
}

impl PhysicsPose for Placed {
    fn translation(&self) -> [f32; 3] {
        self.translation
    }
    fn set_translation(&mut self, translation: [f32; 3]) {
        self.translation = translation;
    }
    fn rotation_quat(&self) -> [f32; 4] {
        self.rotation
    }
    fn set_rotation_quat(&mut self, rotation: [f32; 4]) {
        self.rotation = rotation;
    }
}

/// A world holding one static collider of `shape`; one step builds the BVH.
fn world_of(shape: Shape, translation: [f32; 3]) -> World {
    let mut world = World::new();
    let mut schedule = Schedule::new();
    crate::install::<Placed, NoParent>(&mut schedule, PhysicsSettings::new(PhysicsSpace::Free));
    let ground = world.spawn();
    let placed = Placed {
        translation,
        rotation: IDENTITY,
    };
    world.insert(ground, placed).unwrap();
    let collider = SpatialCollider {
        shape,
        body: Body::new_static(),
        layer: None,
        sensor: false,
    };
    world.insert(ground, collider).unwrap();
    world.insert(ground, Velocity::default()).unwrap();
    schedule.run(
        &mut world,
        &SystemCtx::new(FrameIndex::new(0), TickRate::DEFAULT),
    );
    world
}

/// One standing motor: its feet's xz, how far above the ground they are, the ground's height there
/// and the direction it slides.
struct Pose {
    x: f32,
    z: f32,
    clearance: f32,
    ground: f32,
    slide: Vector,
}

impl Pose {
    /// The capsule centre over ground at height `ground`.
    fn center(&self, ground: f32) -> Vector {
        Vector::new(self.x, ground + self.clearance + HEIGHT / 2.0, self.z)
    }

    fn segment(&self, ground: f32) -> (Vector, Vector) {
        let center = self.center(ground);
        let half = Vector::new(0.0, HALF_HEIGHT, 0.0);
        (center - half, center + half)
    }

    /// The segment relative to a [`BOX_HALF`] box whose top is the ground under the pose.
    fn box_segment(&self) -> (Vector, Vector) {
        self.segment(BOX_HALF[1])
    }
}

#[derive(Clone, Copy)]
enum Query {
    Contact { radius: f32, prediction: f32 },
    Cast { slide: bool, length: f32 },
}

impl Query {
    fn dir(self, pose: &Pose) -> Vector {
        match self {
            Query::Cast { slide: true, .. } => pose.slide,
            _ => -Vector::Y,
        }
    }

    /// The box the grid query enumerates.
    fn aabb(self, p0: Vector, p1: Vector, dir: Vector) -> Aabb {
        match self {
            Query::Contact { radius, prediction } => {
                capsule_aabb(p0, p1, radius).loosened(prediction.max(0.0))
            }
            Query::Cast { length, .. } => {
                let shift = dir * length;
                capsule_aabb(p0, p1, RADIUS)
                    .merged(&capsule_aabb(p0 + shift, p1 + shift, RADIUS))
                    .loosened(CAST_ACCEPT)
            }
        }
    }
}

/// The triangles [`contact`] or [`cast`] visits and those it evaluates, by their own loop; the
/// answer is checked against theirs.
fn triangles(field: &HeightField, query: Query, pose: &Pose) -> (usize, usize) {
    let (p0, p1) = pose.segment(pose.ground);
    let dir = query.dir(pose);
    let aabb = query.aabb(p0, p1, dir);
    let (mut visited, mut evaluated) = (0, 0);
    match query {
        Query::Contact { radius, prediction } => {
            let mut best = None::<LocalContact>;
            field.map_elements_in_local_aabb(&aabb, &mut |_, triangle| {
                visited += 1;
                let threshold = best.map_or(prediction, |best| best.dist);
                if prediction <= 0.0 && contact_beyond(triangle, p0, p1, radius, threshold) {
                    return;
                }
                evaluated += 1;
                let found = triangle_contact(triangle, p0, p1, radius);
                if found.dist <= prediction && best.is_none_or(|best| found.dist < best.dist) {
                    best = Some(found);
                }
            });
            assert_eq!(best, contact(field, p0, p1, radius, prediction));
        }
        Query::Cast { length, .. } => {
            let mut best = None::<(LocalHit, f32)>;
            field.map_elements_in_local_aabb(&aabb, &mut |_, triangle| {
                visited += 1;
                let low = triangle.a.min(triangle.b).min(triangle.c);
                let high = triangle.a.max(triangle.b).max(triangle.c);
                let over = low.x > aabb.maxs.x || low.z > aabb.maxs.z;
                if over || high.cmplt(aabb.mins).any() {
                    return;
                }
                let limit = best.map_or(length, |(hit, _)| hit.toi);
                evaluated += 1;
                if let Some((hit, gap)) = triangle_cast(triangle, p0, p1, RADIUS, dir, limit)
                    && best.is_none_or(|(best, best_gap)| {
                        hit.toi < best.toi || (hit.toi == 0.0 && best.toi == 0.0 && gap < best_gap)
                    })
                {
                    best = Some((hit, gap));
                }
            });
            assert_eq!(
                GridCast::Hit(best.map(|(hit, _)| hit)),
                cast(field, p0, p1, RADIUS, dir, length)
            );
        }
    }
    (visited, evaluated)
}

/// Times the grid query's parts on the motor's queries over the T0 terrain:
/// `cargo test -p ludion-physics --release --lib grid_bench -- --ignored --nocapture`.
#[test]
#[ignore = "timing bench; run on demand in release"]
#[allow(
    clippy::disallowed_methods,
    reason = "a wall-clock bench, off the sim path"
)]
fn grid_query_bench() {
    let row_major: Vec<f32> = (0..SIDE)
        .flat_map(|r| (0..SIDE).map(move |c| height(c as f32, r as f32)))
        .collect();
    let column_major = (0..SIDE * SIDE)
        .map(|k| row_major[(k % SIDE) * SIDE + k / SIDE])
        .collect();
    let field = HeightField::new(
        Array2::new(SIDE, SIDE, column_major),
        Vector::new(EXTENT, 1.0, EXTENT),
    );

    let mut rng = Lcg(7);
    let poses: Vec<Pose> = (0..QUERIES)
        .map(|_| {
            let (x, z) = (200.0 * rng.next() - 100.0, 200.0 * rng.next() - 100.0);
            let clearance = SKIN + 0.02 * rng.next();
            let yaw = std::f32::consts::TAU * rng.next();
            let slide = Vector::new(0.025 * cos(yaw), -0.2, 0.025 * sin(yaw)).normalize();
            Pose {
                x,
                z,
                clearance,
                ground: surface(x, z),
                slide,
            }
        })
        .collect();

    let terrain_world = world_of(
        Shape::Heightfield {
            rows: SIDE as u32,
            cols: SIDE as u32,
            heights: row_major,
            scale: [EXTENT, 1.0, EXTENT],
        },
        [0.0; 3],
    );
    let box_world = world_of(
        Shape::Box {
            half_extents: BOX_HALF,
        },
        [0.0, -BOX_HALF[1], 0.0],
    );
    let terrain = terrain_world.resource::<PhysicsWorld>().unwrap();
    let floor = box_world.resource::<PhysicsWorld>().unwrap();
    let terrain_filter = terrain.sweep_filter(&QueryFilter::new()).unwrap();
    let floor_filter = floor.sweep_filter(&QueryFilter::new()).unwrap();
    let shape_of = |radius: f32| {
        Capsule {
            half_height: HALF_HEIGHT,
            radius,
        }
        .built(terrain)
    };
    let real = shape_of(RADIUS);
    let inflated = shape_of(RADIUS + SKIN);
    let wide = shape_of(RADIUS + MARGIN);

    let slide_length = Vector::new(0.025, -0.2, 0.0).length() + SKIN;
    let queries = [
        (
            "contact",
            Query::Contact {
                radius: RADIUS + SKIN,
                prediction: 0.0,
            },
        ),
        (
            "refine",
            Query::Contact {
                radius: RADIUS + MARGIN,
                prediction: MARGIN / 2.0,
            },
        ),
        (
            "probe cast",
            Query::Cast {
                slide: false,
                length: SNAP + SKIN,
            },
        ),
        (
            "slide cast",
            Query::Cast {
                slide: true,
                length: slide_length,
            },
        ),
    ];

    let time = |label: &str, f: &dyn Fn(&Pose) -> bool| {
        for pose in &poses {
            black_box(f(pose));
        }
        let start = Instant::now();
        let mut found = 0;
        for pose in &poses {
            found += usize::from(black_box(f(pose)));
        }
        let ns = start.elapsed().as_nanos() as f64 / QUERIES as f64;
        println!("{label}: {ns:.1} ns/query (found {found})");
        ns
    };

    const ROWS: [&str; 7] = [
        "(e) enumerate",
        "(b) enumerate + bounds",
        "(c) culled",
        "(u) unculled",
        "(w) world terrain",
        "(w) world box",
        "(f) box closed form",
    ];
    let mut table = [[0.0f64; 4]; 7];
    for (column, &(name, query)) in queries.iter().enumerate() {
        let local = |pose: &Pose| {
            let (p0, p1) = pose.segment(pose.ground);
            let dir = query.dir(pose);
            (p0, p1, dir, query.aabb(p0, p1, dir))
        };
        let world = |physics: &PhysicsWorld, filter, pose: &Pose, ground: f32| {
            let center = pose.center(ground).to_array();
            match query {
                Query::Contact { prediction, .. } => {
                    let shape = if prediction == 0.0 { &inflated } else { &wide };
                    !physics
                        .capsule_contacts(&**shape, center, IDENTITY, prediction, filter, None)
                        .is_empty()
                }
                Query::Cast { length, .. } => physics
                    .cast_capsule(
                        &*real,
                        center,
                        IDENTITY,
                        query.dir(pose).to_array(),
                        length,
                        filter,
                        None,
                        |_| false,
                    )
                    .is_some(),
            }
        };
        let label = |row: usize| format!("{} {name}", ROWS[row]);

        table[0][column] = time(&label(0), &|pose| {
            let (.., aabb) = local(pose);
            field.map_elements_in_local_aabb(&aabb, &mut |_, triangle| {
                black_box(*triangle);
            });
            true
        });
        // Only the contact without a prediction is culled.
        if let Query::Contact { radius, prediction } = query
            && prediction <= 0.0
        {
            table[1][column] = time(&label(1), &|pose| {
                let (p0, p1, _, aabb) = local(pose);
                let mut kept = false;
                field.map_elements_in_local_aabb(&aabb, &mut |_, triangle| {
                    let beyond = contact_beyond(triangle, p0, p1, radius, prediction);
                    kept |= !black_box(beyond);
                });
                kept
            });
        }
        table[2][column] = time(&label(2), &|pose| {
            let (p0, p1) = pose.segment(pose.ground);
            match query {
                Query::Contact { radius, prediction } => {
                    black_box(contact(&field, p0, p1, radius, prediction)).is_some()
                }
                Query::Cast { length, .. } => matches!(
                    black_box(cast(&field, p0, p1, RADIUS, query.dir(pose), length)),
                    GridCast::Hit(Some(_))
                ),
            }
        });
        table[3][column] = time(&label(3), &|pose| {
            let (p0, p1) = pose.segment(pose.ground);
            match query {
                Query::Contact { radius, prediction } => {
                    black_box(contact_unculled(&field, p0, p1, radius, prediction)).is_some()
                }
                Query::Cast { length, .. } => matches!(
                    black_box(cast_unculled(
                        &field,
                        p0,
                        p1,
                        RADIUS,
                        query.dir(pose),
                        length
                    )),
                    GridCast::Hit(Some(_))
                ),
            }
        });
        table[4][column] = time(&label(4), &|pose| {
            world(terrain, &terrain_filter, pose, pose.ground)
        });
        table[5][column] = time(&label(5), &|pose| world(floor, &floor_filter, pose, 0.0));
        table[6][column] = time(&label(6), &|pose| {
            let half = Vector::from_array(BOX_HALF);
            let (p0, p1) = pose.box_segment();
            match query {
                Query::Contact { radius, prediction } => {
                    black_box(capsule_box::contact(half, p0, p1, radius, prediction)).is_some()
                }
                Query::Cast { length, .. } => black_box(capsule_box::cast(
                    half,
                    p0,
                    p1,
                    RADIUS,
                    query.dir(pose),
                    length,
                ))
                .is_some(),
            }
        });
    }

    println!("\nrow | contact ns | refine ns | probe cast ns | slide cast ns");
    for (index, (row, [a, b, c, d])) in ROWS.iter().zip(table).enumerate() {
        if index == 1 {
            println!("{row} | {a:.1} | not culled | - | -");
        } else {
            println!("{row} | {a:.1} | {b:.1} | {c:.1} | {d:.1}");
        }
    }
    println!("\n(c) triangles per query | visited | evaluated");
    for (name, query) in queries {
        let (visited, evaluated) = poses.iter().fold((0, 0), |sum, pose| {
            let (visited, evaluated) = triangles(&field, query, pose);
            (sum.0 + visited, sum.1 + evaluated)
        });
        println!(
            "{name} | {:.2} | {:.2}",
            visited as f64 / QUERIES as f64,
            evaluated as f64 / QUERIES as f64
        );
    }
}
