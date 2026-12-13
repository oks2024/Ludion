//! The posed-solid view: its five probes against membership tests and brute force written from the
//! authored data, far from the origin, and its refusals.

#[allow(dead_code)]
mod common;

use common::{TestPose, tick};
use ludion_core::diagnostics::Diagnostic;
use ludion_core::ids::EntityId;
use ludion_core::math::{asin, cos, euler_xyz_degrees_to_quat, quat_rotate, sin_cos};
use ludion_core::rng::DeterministicRng;
use ludion_ecs::{Schedule, World};
use ludion_physics::{
    ColliderMeshes, NoParent, PhysicsSpace, PhysicsWorld, QueryFilter, SliceSegment, SolidPick,
    SolidView, Terrain, TerrainGrid, TerrainGrids, TriangleMesh, install,
};
use ludion_spatial::{Body, Collider, CompoundPart, Shape};

const SEED: u64 = 0x50_1D;
const IDENTITY: [f32; 4] = [0.0, 0.0, 0.0, 1.0];
const EVERYWHERE: ([f32; 2], [f32; 2]) = ([-1e4; 2], [1e4; 2]);

type V = [f32; 3];
type Tri = [V; 3];

fn add(a: V, b: V) -> V {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn sub(a: V, b: V) -> V {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn mul(a: V, k: f32) -> V {
    a.map(|c| c * k)
}
fn dot(a: V, b: V) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V, b: V) -> V {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn norm(a: V) -> f32 {
    dot(a, a).sqrt()
}

/// A translation and a quaternion, applied to authored data by the test itself.
#[derive(Clone, Copy, Debug)]
struct At {
    t: V,
    q: [f32; 4],
}

impl At {
    fn new(t: V, degrees: V) -> Self {
        At {
            t,
            q: euler_xyz_degrees_to_quat(degrees),
        }
    }
    fn apply(&self, p: V) -> V {
        add(quat_rotate(self.q, p), self.t)
    }
    fn inverse(&self, p: V) -> V {
        let [x, y, z, w] = self.q;
        quat_rotate([-x, -y, -z, w], sub(p, self.t))
    }
}

fn range(rng: &mut DeterministicRng, low: f32, high: f32) -> f32 {
    low + (high - low) * rng.next_f32()
}

fn random_at(rng: &mut DeterministicRng, reach: f32) -> At {
    let t = [0; 3].map(|_| range(rng, -reach, reach));
    let degrees = [0; 3].map(|_| range(rng, -180.0, 180.0));
    At::new(t, degrees)
}

enum Item {
    Shape(At, Shape),
    Terrain(V, TerrainGrid),
}

fn collider(shape: Shape, sensor: bool) -> Collider {
    Collider {
        shape,
        body: Body::new_static(),
        layer: None,
        sensor,
    }
}

/// A world holding `items` as static bodies, their entities in the same order; `meshes` are the
/// documents `Shape::Mesh` paths name.
fn build(items: Vec<Item>, meshes: Vec<(&'static str, TriangleMesh)>) -> (World, Vec<EntityId>) {
    let mut world = World::new();
    world.insert_resource(ColliderMeshes::new(Box::new(move |path| {
        meshes
            .iter()
            .find(|(name, _)| *name == path)
            .map(|(_, mesh)| mesh.clone())
            .ok_or_else(|| {
                Diagnostic::new(ludion_core::codes::code::COLLIDER_MESH_UNAVAILABLE, path)
            })
    })));
    let count = items.len();
    let mut entities = Vec::new();
    for item in items {
        let entity = world.spawn();
        match item {
            Item::Shape(at, shape) => {
                let pose = TestPose {
                    translation: at.t,
                    rotation: at.q,
                };
                world.insert(entity, pose).unwrap();
                world.insert(entity, collider(shape, false)).unwrap();
            }
            Item::Terrain(at, grid) => {
                world.insert(entity, TestPose::at(at)).unwrap();
                let terrain = Terrain {
                    source: "ground".into(),
                    edge_walls: true,
                };
                world.insert(entity, terrain).unwrap();
                world.insert_resource(TerrainGrids::new(Box::new(move |_| Ok(grid.clone()))));
            }
        }
        entities.push(entity);
    }
    let mut schedule = Schedule::new();
    install::<TestPose, NoParent>(&mut schedule, PhysicsSpace::Free);
    tick(&mut world, &mut schedule, 0);
    let physics = world.resource_mut::<PhysicsWorld>().expect("bodies");
    assert_eq!(physics.body_count(), count);
    let rejected = physics.take_rejections();
    assert!(rejected.is_empty(), "{rejected:?}");
    (world, entities)
}

fn physics(world: &World) -> &PhysicsWorld {
    world.resource::<PhysicsWorld>().unwrap()
}

fn view_of<'w>(world: &'w World, origin: V, entities: &[EntityId]) -> SolidView<'w> {
    let picks: Vec<SolidPick> = entities
        .iter()
        .map(|&entity| SolidPick { entity, pose: None })
        .collect();
    physics(world).solid_view(origin, &picks).unwrap()
}

fn slices(view: &SolidView<'_>, height: f32, min: [f32; 2], max: [f32; 2]) -> Vec<SliceSegment> {
    let mut all = Vec::new();
    let mut out = Vec::new();
    for solid in 0..view.solids().len() {
        view.slice(solid, height, min, max, &mut out);
        all.extend_from_slice(&out);
    }
    all
}

fn blocked(
    view: &SolidView<'_>,
    from: [f32; 2],
    to: [f32; 2],
    low: f32,
    high: f32,
) -> Vec<[f32; 2]> {
    let mut out = Vec::new();
    view.blocked_heights(from, to, low, high, &mut out);
    out
}

// --- authored shapes and membership ------------------------------------------------------------

/// The closed triangle soup of an axis box, wound outward.
fn box_mesh(centres_and_halves: &[(V, V)]) -> TriangleMesh {
    let mut mesh = TriangleMesh {
        hash: 1,
        ..TriangleMesh::default()
    };
    for &(c, h) in centres_and_halves {
        let base = mesh.vertices.len() as u32;
        for i in 0..8 {
            mesh.vertices.push(std::array::from_fn(|k| {
                c[k] + if i >> k & 1 == 1 { h[k] } else { -h[k] }
            }));
        }
        for q in [
            [0u32, 4, 6, 2],
            [1, 3, 7, 5],
            [0, 1, 5, 4],
            [2, 6, 7, 3],
            [0, 2, 3, 1],
            [4, 5, 7, 6],
        ] {
            mesh.triangles.push([q[0], q[1], q[2]].map(|i| i + base));
            mesh.triangles.push([q[0], q[2], q[3]].map(|i| i + base));
        }
    }
    mesh
}

/// A shape as the test knows it: what the scene authors, plus the triangles of a mesh.
#[derive(Clone)]
struct Authored {
    shape: Shape,
    mesh_half: V,
}

impl Authored {
    fn inside(&self, p: V) -> bool {
        inside_shape(&self.shape, self.mesh_half, p)
    }

    /// The curved shape an inscribed hull of this one is sure to contain.
    fn shrunk(&self) -> Authored {
        let mut shape = self.shape.clone();
        shrink(&mut shape);
        Authored {
            shape,
            mesh_half: self.mesh_half,
        }
    }

    /// The parts, each as `(membership in the body frame)`.
    fn parts(&self) -> Vec<(At, Authored)> {
        match &self.shape {
            Shape::Compound { parts } => parts
                .iter()
                .map(|part| {
                    let at = At::new(part.translation, part.rotation);
                    let shape = Authored {
                        shape: part.shape.clone(),
                        mesh_half: self.mesh_half,
                    };
                    (at, shape)
                })
                .collect(),
            _ => vec![(At::new([0.0; 3], [0.0; 3]), self.clone())],
        }
    }
}

/// Shrinks each curved radius to the circle inside its polygon: `cos(pi/N)` of it for a
/// cylinder's prism, twice that for the latitudes and longitudes of a ball or capsule.
fn shrink(shape: &mut Shape) {
    let inside = |radius: f32, cap: f32| {
        let sides = ((31.5 * radius.sqrt() / 4.0).ceil() * 4.0).clamp(12.0, cap);
        cos(std::f32::consts::PI / sides)
    };
    match shape {
        Shape::Sphere { radius } | Shape::Capsule { radius, .. } => {
            let k = inside(*radius, 32.0);
            *radius *= k * k;
        }
        Shape::Cylinder { radius, .. } => *radius *= inside(*radius, 96.0),
        Shape::Compound { parts } => parts.iter_mut().for_each(|p| shrink(&mut p.shape)),
        _ => {}
    }
}

fn inside_shape(shape: &Shape, mesh_half: V, p: V) -> bool {
    match shape {
        Shape::Box { half_extents } => (0..3).all(|k| p[k].abs() <= half_extents[k]),
        Shape::Mesh { .. } => (0..3).all(|k| p[k].abs() <= mesh_half[k]),
        Shape::Sphere { radius } => norm(p) <= *radius,
        Shape::Capsule {
            half_height,
            radius,
        } => norm(sub(p, [0.0, p[1].clamp(-*half_height, *half_height), 0.0])) <= *radius,
        Shape::Cylinder {
            half_height,
            radius,
        } => p[1].abs() <= *half_height && (p[0] * p[0] + p[2] * p[2]).sqrt() <= *radius,
        Shape::Convex { points } => {
            // Every supporting plane through three of the points has `p` on the points' side.
            let n = points.len();
            (0..n).all(|i| {
                (i + 1..n).all(|j| {
                    (j + 1..n).all(|k| {
                        let normal = cross(sub(points[j], points[i]), sub(points[k], points[i]));
                        let sides: Vec<f32> = points
                            .iter()
                            .map(|&v| dot(normal, sub(v, points[i])))
                            .collect();
                        let here = dot(normal, sub(p, points[i]));
                        if sides.iter().all(|&s| s <= 1e-5) {
                            here <= 0.0
                        } else if sides.iter().all(|&s| s >= -1e-5) {
                            here >= 0.0
                        } else {
                            true
                        }
                    })
                })
            })
        }
        other => panic!("not a test shape: {other:?}"),
    }
}

/// The T1 shapes, sizes drawn from `rng`.
fn shapes(rng: &mut DeterministicRng) -> Vec<(&'static str, Authored)> {
    let mut size = |low: f32, high: f32| range(rng, low, high);
    let cuboid = |h: V| Shape::Box { half_extents: h };
    let half = [size(0.3, 1.2), size(0.3, 1.2), size(0.3, 1.2)];
    let ball = size(0.5, 1.2);
    let (capsule_half, capsule_radius) = (size(0.2, 0.8), size(0.4, 0.8));
    let (cylinder_half, cylinder_radius) = (size(0.4, 1.0), size(0.5, 1.0));
    let points: Vec<V> = (0..8)
        .map(|i| {
            std::array::from_fn(|k| {
                let sign = if i >> k & 1 == 1 { 1.0 } else { -1.0 };
                sign * size(0.4, 1.0)
            })
        })
        .collect();
    let part = |translation: V, rotation: V, shape: Shape| CompoundPart {
        translation,
        rotation,
        shape,
    };
    let compound = Shape::Compound {
        parts: vec![
            part(
                [-1.8, 0.0, 0.0],
                [20.0, 35.0, -15.0],
                cuboid([0.5, 0.3, 0.7]),
            ),
            part(
                [1.8, 0.3, 0.0],
                [0.0, 0.0, 70.0],
                Shape::Capsule {
                    half_height: 0.4,
                    radius: 0.5,
                },
            ),
            // Overlaps the first: the outlines stay each part's own.
            part([-1.4, 0.2, 0.3], [0.0, 45.0, 0.0], cuboid([0.4, 0.6, 0.4])),
        ],
    };
    let mesh_half = [size(0.4, 1.2), size(0.4, 1.2), size(0.4, 1.2)];
    let list = [
        ("box", cuboid(half)),
        ("ball", Shape::Sphere { radius: ball }),
        (
            "capsule",
            Shape::Capsule {
                half_height: capsule_half,
                radius: capsule_radius,
            },
        ),
        (
            "cylinder",
            Shape::Cylinder {
                half_height: cylinder_half,
                radius: cylinder_radius,
            },
        ),
        ("convex", Shape::Convex { points }),
        ("compound", compound),
        ("mesh", Shape::Mesh { path: "box".into() }),
    ];
    list.into_iter()
        .map(|(name, shape)| (name, Authored { shape, mesh_half }))
        .collect()
}

fn alone(at: At, authored: &Authored) -> (World, Vec<EntityId>) {
    let meshes = vec![("box", box_mesh(&[([0.0; 3], authored.mesh_half)]))];
    build(vec![Item::Shape(at, authored.shape.clone())], meshes)
}

/// The parity, over the parts, of being inside each; `None` within `band` of any part's surface.
fn parity(authored: &Authored, at: At, p: V, band: f32) -> Option<bool> {
    let mut odd = false;
    for (part, shape) in authored.parts() {
        let test = |q: V| shape.inside(part.inverse(at.inverse(q)));
        let here = test(p);
        for axis in 0..3 {
            for sign in [-band, band] {
                let mut q = p;
                q[axis] += sign;
                if test(q) != here {
                    return None;
                }
            }
        }
        odd ^= here;
    }
    Some(odd)
}

fn even_odd(segments: &[SliceSegment], p: [f32; 2]) -> bool {
    let mut odd = false;
    for s in segments {
        if (s.a[1] > p[1]) != (s.b[1] > p[1]) {
            let x = s.a[0] + (p[1] - s.a[1]) / (s.b[1] - s.a[1]) * (s.b[0] - s.a[0]);
            odd ^= x > p[0];
        }
    }
    odd
}

/// The tilt the true surface has where `segment` lies, and how far the polygon may be from it.
fn analytic_tilt(
    name: &str,
    authored: &Authored,
    at: At,
    segment: &SliceSegment,
    height: f32,
) -> Option<(f32, f32)> {
    let middle = [
        (segment.a[0] + segment.b[0]) * 0.5,
        height,
        (segment.a[1] + segment.b[1]) * 0.5,
    ];
    match (name, &authored.shape) {
        ("box", _) => {
            // The face whose horizontal normal the segment reports.
            let axes = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
            axes.iter()
                .flat_map(|&a| [a, mul(a, -1.0)])
                .map(|a| quat_rotate(at.q, a))
                .filter(|n| {
                    let flat = (n[0] * n[0] + n[2] * n[2]).sqrt();
                    flat > 1e-3
                        && (n[0] / flat - segment.outward[0]).abs() < 1e-3
                        && (n[2] / flat - segment.outward[1]).abs() < 1e-3
                })
                .map(|n| (asin(n[1]).to_degrees(), 0.1))
                .min_by(|a, b| {
                    (a.0 - segment.tilt_deg)
                        .abs()
                        .total_cmp(&(b.0 - segment.tilt_deg).abs())
                })
        }
        ("ball", Shape::Sphere { radius }) => {
            let rise = (height - at.t[1]) / radius;
            (rise.abs() < 0.85).then(|| (asin(rise).to_degrees(), 2.0))
        }
        ("cylinder", Shape::Cylinder { half_height, .. }) => {
            let local = at.inverse(middle);
            let flat = (local[0] * local[0] + local[2] * local[2]).sqrt();
            // A side segment, away from the caps' rims.
            (local[1].abs() < half_height - 0.05).then(|| {
                let normal = quat_rotate(at.q, [local[0] / flat, 0.0, local[2] / flat]);
                (asin(normal[1]).to_degrees(), 9.0)
            })
        }
        _ => None,
    }
}

#[test]
fn t1_slices_agree_with_membership_in_the_authored_shapes() {
    let mut rng = DeterministicRng::new(SEED);
    let (mut compared, mut outward_checked, mut tilts) = (0usize, 0usize, 0usize);
    for case in 0..6 {
        for (name, authored) in shapes(&mut rng) {
            let at = random_at(&mut rng, 3.0);
            let (world, entities) = alone(at, &authored);
            let view = view_of(&world, [0.0; 3], &entities);
            let solid = view.solids()[0];
            for _ in 0..5 {
                let height = range(&mut rng, solid.min[1], solid.max[1]);
                let context = format!("seed {SEED:#x} case {case} {name} height {height} {at:?}");
                let segments = slices(&view, height, EVERYWHERE.0, EVERYWHERE.1);
                for i in 0..30 {
                    for j in 0..30 {
                        let step = |k: usize, axis: usize| {
                            solid.min[axis] - 0.1
                                + (solid.max[axis] - solid.min[axis] + 0.2) * k as f32 / 29.0
                        };
                        let p = [step(i, 0), height, step(j, 2)];
                        if let Some(truth) = parity(&authored, at, p, 0.012) {
                            assert_eq!(even_odd(&segments, [p[0], p[2]]), truth, "{context} {p:?}");
                            compared += usize::from(truth);
                        }
                    }
                }
                for s in &segments {
                    let along = [s.b[0] - s.a[0], s.b[1] - s.a[1]];
                    assert!(
                        along[0] * s.outward[1] - along[1] * s.outward[0] >= 0.0,
                        "{context}: `a` is not on the left of {s:?}"
                    );
                    if let Some((expected, within)) = analytic_tilt(name, &authored, at, s, height)
                    {
                        assert!(
                            (s.tilt_deg - expected).abs() <= within,
                            "{context}: tilt {} against {expected} for {s:?}",
                            s.tilt_deg
                        );
                        tilts += 1;
                    }
                    let round = matches!(name, "ball" | "capsule");
                    assert!(!round || s.round, "{context}: {s:?}");
                    let long = (along[0] * along[0] + along[1] * along[1]).sqrt() > 0.08;
                    if name == "compound" || !long || s.tilt_deg.abs() > 55.0 {
                        continue;
                    }
                    let step = |k: f32| {
                        [
                            (s.a[0] + s.b[0]) * 0.5 + s.outward[0] * k,
                            height,
                            (s.a[1] + s.b[1]) * 0.5 + s.outward[1] * k,
                        ]
                    };
                    let (out, back) = (
                        parity(&authored, at, step(0.03), 0.004),
                        parity(&authored, at, step(-0.03), 0.004),
                    );
                    if let (Some(out), Some(back)) = (out, back) {
                        assert!(
                            !out && back,
                            "{context}: outward of {s:?} leads {out} {back}"
                        );
                        outward_checked += 1;
                    }
                }
            }
        }
    }
    assert!(compared > 10_000, "{compared}");
    assert!(outward_checked > 1_000, "{outward_checked}");
    assert!(tilts > 200, "{tilts}");
}

// --- brute force over triangles ----------------------------------------------------------------

fn up(t: Tri) -> V {
    let n = cross(sub(t[1], t[0]), sub(t[2], t[0]));
    let n = mul(n, 1.0 / norm(n));
    if n[1] < 0.0 { mul(n, -1.0) } else { n }
}

fn brute_slice(triangles: &[Tri], height: f32) -> Vec<[[f32; 2]; 2]> {
    let mut out = Vec::new();
    for t in triangles {
        let mut ends = Vec::new();
        for k in 0..3 {
            let (a, b) = (t[k], t[(k + 1) % 3]);
            if (a[1] >= height) != (b[1] >= height) {
                let s = (height - a[1]) / (b[1] - a[1]);
                let p = add(a, mul(sub(b, a), s));
                ends.push([p[0], p[2]]);
            }
        }
        if ends.len() == 2 {
            out.push([ends[0], ends[1]]);
        }
    }
    out
}

fn brute_floor(triangles: &[Tri], p: V, max_drop: f32) -> Option<f32> {
    triangles
        .iter()
        .filter(|&&t| up(t)[1] > 1e-3)
        .filter_map(|t| {
            let (u, v) = (sub(t[1], t[0]), sub(t[2], t[0]));
            let w = sub(p, t[0]);
            let det = u[0] * v[2] - u[2] * v[0];
            let beta = (w[0] * v[2] - w[2] * v[0]) / det;
            let gamma = (u[0] * w[2] - u[2] * w[0]) / det;
            (beta >= -1e-4 && gamma >= -1e-4 && beta + gamma <= 1.0 + 1e-4)
                .then(|| t[0][1] + beta * u[1] + gamma * v[1])
        })
        .filter(|&y| y <= p[1] && y >= p[1] - max_drop)
        .max_by(f32::total_cmp)
}

fn point_segment(p: V, a: V, b: V) -> f32 {
    let d = sub(b, a);
    let s = (dot(sub(p, a), d) / dot(d, d)).clamp(0.0, 1.0);
    norm(sub(p, add(a, mul(d, s))))
}

fn point_triangle(p: V, t: Tri) -> f32 {
    let n = cross(sub(t[1], t[0]), sub(t[2], t[0]));
    let n = mul(n, 1.0 / norm(n));
    let height = dot(sub(p, t[0]), n);
    let foot = sub(p, mul(n, height));
    let inside = (0..3).all(|k| {
        let (a, b) = (t[k], t[(k + 1) % 3]);
        dot(cross(sub(b, a), sub(foot, a)), n) >= 0.0
    });
    if inside {
        height.abs()
    } else {
        (0..3)
            .map(|k| point_segment(p, t[k], t[(k + 1) % 3]))
            .fold(f32::INFINITY, f32::min)
    }
}

/// The distance from the upright capsule axis to the triangles, the axis sampled every few mm.
fn brute_distance(triangles: &[Tri], feet: V, radius: f32, height: f32) -> f32 {
    let top = (height - radius).max(radius);
    let near: Vec<Tri> = triangles
        .iter()
        .copied()
        .filter(|&t| point_triangle(add(feet, [0.0, (radius + top) * 0.5, 0.0]), t) < 6.0)
        .collect();
    (0..=200)
        .map(|k| radius + (top - radius) * k as f32 / 200.0)
        .flat_map(|y| {
            let p = add(feet, [0.0, y, 0.0]);
            near.iter().map(move |&t| point_triangle(p, t))
        })
        .fold(f32::INFINITY, f32::min)
}

/// Whether the horizontal segment `from..to` at `y` crosses a triangle.
fn brute_blocked(triangles: &[Tri], from: [f32; 2], to: [f32; 2], y: f32) -> bool {
    let origin = [from[0], y, from[1]];
    let dir = [to[0] - from[0], 0.0, to[1] - from[1]];
    triangles.iter().any(|t| {
        let (e1, e2) = (sub(t[1], t[0]), sub(t[2], t[0]));
        let p = cross(dir, e2);
        let det = dot(e1, p);
        if det.abs() < 1e-9 {
            return false;
        }
        let s = sub(origin, t[0]);
        let u = dot(s, p) / det;
        let q = cross(s, e1);
        let v = dot(dir, q) / det;
        let along = dot(e2, q) / det;
        u >= 0.0 && v >= 0.0 && u + v <= 1.0 && (0.0..=1.0).contains(&along)
    })
}

/// Whether the segment has a point in the box: its parameter range clipped by each side in turn.
fn enters([a, b]: [[f32; 2]; 2], min: [f32; 2], max: [f32; 2]) -> bool {
    let (mut low, mut high) = (0.0f32, 1.0f32);
    for (axis, bound, sign) in [
        (0, min[0], 1.0),
        (0, max[0], -1.0),
        (1, min[1], 1.0),
        (1, max[1], -1.0),
    ] {
        let at_a = (a[axis] - bound) * sign;
        let at_b = (b[axis] - bound) * sign;
        if at_a < 0.0 && at_b < 0.0 {
            return false;
        }
        if at_a < 0.0 {
            low = low.max(at_a / (at_a - at_b));
        } else if at_b < 0.0 {
            high = high.min(at_a / (at_a - at_b));
        }
    }
    low <= high
}

fn covered(intervals: &[[f32; 2]], y: f32) -> bool {
    intervals.iter().any(|&[low, high]| low <= y && y <= high)
}

/// The same segment either way round, within `within`.
fn same_segment(s: &SliceSegment, t: [[f32; 2]; 2], within: f32) -> bool {
    let near =
        |a: [f32; 2], b: [f32; 2]| (a[0] - b[0]).abs() < within && (a[1] - b[1]).abs() < within;
    (near(s.a, t[0]) && near(s.b, t[1])) || (near(s.a, t[1]) && near(s.b, t[0]))
}

const ROWS: u32 = 14;
const COLS: u32 = 11;

fn bumps(rng: &mut DeterministicRng) -> Vec<f32> {
    (0..ROWS * COLS).map(|_| range(rng, 0.0, 1.5)).collect()
}

/// The triangles of a row-major grid centred on the origin, `dx` by `dz` in all, split as parry
/// splits them.
fn grid_triangles(rows: u32, cols: u32, heights: &[f32], dx: f32, dz: f32, at: At) -> Vec<Tri> {
    let point = |i: u32, j: u32| {
        at.apply([
            (j as f32 / (cols - 1) as f32 - 0.5) * dx,
            heights[(i * cols + j) as usize],
            (i as f32 / (rows - 1) as f32 - 0.5) * dz,
        ])
    };
    let mut triangles = Vec::new();
    for i in 0..rows - 1 {
        for j in 0..cols - 1 {
            triangles.push([point(i, j), point(i + 1, j), point(i, j + 1)]);
            triangles.push([point(i + 1, j), point(i + 1, j + 1), point(i, j + 1)]);
        }
    }
    triangles
}

#[test]
fn t2_meshes_heightfields_and_terrain_agree_with_brute_force() {
    let mut rng = DeterministicRng::new(SEED + 2);
    let heights = bumps(&mut rng);
    let [dx, dz] = [(COLS - 1) as f32 * 0.7, (ROWS - 1) as f32 * 0.7];
    let tilted = At::new([0.3, -0.2, 0.7], [6.0, 33.0, -4.0]);
    let level = At::new([0.3, -0.2, 0.7], [0.0; 3]);

    let soup = grid_triangles(ROWS, COLS, &heights, dx, dz, At::new([0.0; 3], [0.0; 3]));
    let mesh = TriangleMesh {
        vertices: soup.iter().flatten().copied().collect(),
        triangles: (0..soup.len() as u32)
            .map(|i| [3 * i, 3 * i + 1, 3 * i + 2])
            .collect(),
        hash: 2,
        ..TriangleMesh::default()
    };
    let field = Shape::Heightfield {
        rows: ROWS,
        cols: COLS,
        heights: heights.clone(),
        scale: [dx, 1.0, dz],
    };
    let grid = TerrainGrid {
        size: [COLS, ROWS],
        spacing: 0.7,
        heights: heights.clone().into(),
        hash: 3,
        ..TerrainGrid::default()
    };
    let cases = [
        (
            "mesh",
            tilted,
            Item::Shape(
                tilted,
                Shape::Mesh {
                    path: "bumps".into(),
                },
            ),
        ),
        ("heightfield", tilted, Item::Shape(tilted, field)),
        ("terrain", level, Item::Terrain(level.t, grid)),
    ];
    for (name, at, item) in cases {
        let (world, entities) = build(vec![item], vec![("bumps", mesh.clone())]);
        let view = view_of(&world, [0.0; 3], &entities);
        let triangles = grid_triangles(ROWS, COLS, &heights, dx, dz, at);
        let (mut segments_seen, mut floors, mut misfits, mut blocks) = (0, 0, 0, 0);
        // Over the grid's vertices and edge middles as well as anywhere.
        let mut points: Vec<V> = (0..200)
            .map(|_| [range(&mut rng, -3.0, 3.0), 4.0, range(&mut rng, -4.0, 4.0)])
            .collect();
        for t in &triangles {
            let middle = mul(add(t[1], t[2]), 0.5);
            points.push([t[0][0], 4.0, t[0][2]]);
            points.push([middle[0], 4.0, middle[2]]);
        }
        let inner = |p: V| {
            let local = at.inverse([p[0], at.t[1] + 0.7, p[2]]);
            local[0].abs() < dx * 0.5 - 0.2 && local[2].abs() < dz * 0.5 - 0.2
        };
        for (case, &p) in points.iter().enumerate().filter(|(_, p)| inner(**p)) {
            let got = view.floor_below(p, 10.0).map(|f| f.y);
            let want = brute_floor(&triangles, p, 10.0);
            assert!(
                matches!((got, want), (Some(a), Some(b)) if (a - b).abs() < 2e-3),
                "seed {SEED:#x} {name} floor {case} {p:?}: {got:?} against {want:?}"
            );
            floors += 1;
        }
        for case in 0..40 {
            let context = format!("seed {SEED:#x} {name} case {case}");
            let height = range(&mut rng, 0.1, 1.2);
            let centre = [range(&mut rng, -2.0, 2.0), range(&mut rng, -3.0, 3.0)];
            let min = [centre[0] - 1.0, centre[1] - 1.0];
            let max = [centre[0] + 1.0, centre[1] + 1.0];
            let got = slices(&view, height, min, max);
            let want = brute_slice(&triangles, height);
            for s in &got {
                assert!(
                    want.iter().any(|&t| same_segment(s, t, 2e-3)),
                    "{context}: extra segment {s:?}"
                );
            }
            for t in &want {
                let long = (t[0][0] - t[1][0]).abs() + (t[0][1] - t[1][1]).abs() > 0.02;
                // Within 1 mm of the limit either answer will do.
                let inner = [
                    [min[0] + 1e-3, min[1] + 1e-3],
                    [max[0] - 1e-3, max[1] - 1e-3],
                ];
                if long && enters(*t, inner[0], inner[1]) {
                    assert!(
                        got.iter().any(|s| same_segment(s, *t, 2e-3)),
                        "{context}: missing segment {t:?}"
                    );
                    segments_seen += 1;
                }
            }
            for s in &got {
                let outer = [
                    [min[0] - 1e-3, min[1] - 1e-3],
                    [max[0] + 1e-3, max[1] + 1e-3],
                ];
                assert!(
                    enters([s.a, s.b], outer[0], outer[1]),
                    "{context}: {s:?} is outside"
                );
            }

            let (radius, tall) = (range(&mut rng, 0.2, 0.5), range(&mut rng, 0.4, 1.8));
            let feet = [centre[0], range(&mut rng, 0.0, 1.8), centre[1]];
            let distance = brute_distance(&triangles, feet, radius, tall);
            if (distance - radius).abs() > 0.01 {
                assert_eq!(
                    view.body_fits(feet, radius, tall),
                    distance > radius,
                    "{context} fits {feet:?} {radius} {tall}: {distance}"
                );
                misfits += usize::from(distance < radius);
            }

            let from = [centre[0] - 1.3, centre[1] + range(&mut rng, -1.0, 1.0)];
            let to = [centre[0] + 1.3, centre[1] + range(&mut rng, -1.0, 1.0)];
            let got = blocked(&view, from, to, -1.0, 3.0);
            for k in 0..400 {
                let y = -1.0 + k as f32 * 0.01;
                let want = brute_blocked(&triangles, from, to, y);
                let edge = got.iter().flatten().any(|&end| (end - y).abs() < 0.01);
                if !edge {
                    assert_eq!(covered(&got, y), want, "{context} blocked at {y}: {got:?}");
                    blocks += usize::from(want);
                }
            }
        }
        assert!(floors > 200, "{name}: {floors}");
        assert!(segments_seen > 100, "{name}: {segments_seen}");
        assert!(misfits > 5, "{name}: {misfits}");
        assert!(blocks > 500, "{name}: {blocks}");
    }
}

/// Neighbouring triangles cut a shared edge to the same bits, so outlines and blocked heights have
/// no seams.
#[test]
fn t2_grid_cuts_are_watertight() {
    let mut rng = DeterministicRng::new(SEED + 20);
    let heights = bumps(&mut rng);
    let shape = Shape::Heightfield {
        rows: ROWS,
        cols: COLS,
        heights,
        scale: [7.3, 1.0, 9.1],
    };
    let at = At::new([0.1, 0.0, -0.4], [3.0, 17.0, 2.0]);
    let (world, entities) = build(vec![Item::Shape(at, shape)], Vec::new());
    let view = view_of(&world, [0.0; 3], &entities);
    let mut shared = 0;
    for k in 1..60 {
        let height = 0.02 * k as f32;
        let segments = slices(&view, height, [-30.0; 2], [30.0; 2]);
        let ends: Vec<[u32; 2]> = segments
            .iter()
            .flat_map(|s| [s.a.map(f32::to_bits), s.b.map(f32::to_bits)])
            .collect();
        for end in &ends {
            let p = end.map(f32::from_bits);
            let local = at.inverse([p[0], height, p[1]]);
            if local[0].abs() < 3.5 && local[2].abs() < 4.4 {
                let count = ends.iter().filter(|e| *e == end).count();
                assert_eq!(count, 2, "seed {SEED:#x} height {height} end {p:?}");
                shared += 1;
            }
        }
    }
    assert!(shared > 500, "{shared}");
    for k in 0..50 {
        let z = -3.0 + 0.11 * k as f32;
        let got = blocked(&view, [-2.0, z], [2.0, z + 0.3], -2.0, 4.0);
        assert_eq!(got.len(), 1, "seed {SEED:#x} probe {k}: {got:?}");
    }
}

// --- floor heights -----------------------------------------------------------------------------

/// The heights of points spread over each floor triangle that fall inside the box.
fn brute_floor_heights(triangles: &[Tri], min: V, max: V, limit: f32) -> Vec<f32> {
    const N: usize = 120;
    let steepest = cos(limit.to_radians());
    let mut heights = Vec::new();
    for t in triangles.iter().filter(|&&t| up(t)[1] >= steepest) {
        let (u, v) = (sub(t[1], t[0]), sub(t[2], t[0]));
        for i in 0..=N {
            for j in 0..=N - i {
                let p = add(
                    t[0],
                    add(mul(u, i as f32 / N as f32), mul(v, j as f32 / N as f32)),
                );
                if (0..3).all(|k| p[k] >= min[k] && p[k] <= max[k]) {
                    heights.push(p[1]);
                }
            }
        }
    }
    heights
}

fn floor_heights(view: &SolidView<'_>, min: V, max: V, limit: f32) -> Vec<[f32; 2]> {
    let mut out = Vec::new();
    view.floor_heights(min, max, limit, &mut out);
    out
}

#[test]
fn t9_floor_heights_agree_with_brute_force_over_the_triangles() {
    let mut rng = DeterministicRng::new(SEED + 9);
    let heights = bumps(&mut rng);
    let [dx, dz] = [(COLS - 1) as f32 * 0.7, (ROWS - 1) as f32 * 0.7];
    let tilted = At::new([0.3, -0.2, 0.7], [6.0, 33.0, -4.0]);
    let soup = grid_triangles(ROWS, COLS, &heights, dx, dz, At::new([0.0; 3], [0.0; 3]));
    let mesh = TriangleMesh {
        vertices: soup.iter().flatten().copied().collect(),
        triangles: (0..soup.len() as u32)
            .map(|i| [3 * i, 3 * i + 1, 3 * i + 2])
            .collect(),
        hash: 9,
        ..TriangleMesh::default()
    };
    let field = Shape::Heightfield {
        rows: ROWS,
        cols: COLS,
        heights: heights.clone(),
        scale: [dx, 1.0, dz],
    };
    let mesh_shape = Shape::Mesh {
        path: "bumps".into(),
    };
    for (name, shape) in [("mesh", mesh_shape), ("heightfield", field)] {
        let (world, entities) = build(
            vec![Item::Shape(tilted, shape)],
            vec![("bumps", mesh.clone())],
        );
        let view = view_of(&world, [0.0; 3], &entities);
        let triangles = grid_triangles(ROWS, COLS, &heights, dx, dz, tilted);
        let (mut found, mut split) = (0, 0);
        for case in 0..60 {
            let context = format!("seed {:#x} {name} case {case}", SEED + 9);
            let centre = [
                range(&mut rng, -3.0, 3.0),
                range(&mut rng, -0.5, 1.0),
                range(&mut rng, -4.0, 4.0),
            ];
            let half = [
                range(&mut rng, 0.05, 1.5),
                range(&mut rng, 0.05, 1.5),
                range(&mut rng, 0.05, 1.5),
            ];
            let (min, max) = (sub(centre, half), add(centre, half));
            let limit = range(&mut rng, 10.0, 70.0);
            let got = floor_heights(&view, min, max, limit);
            assert!(
                got.windows(2).all(|w| w[0][1] < w[1][0]),
                "{context}: not disjoint {got:?}"
            );
            let want = brute_floor_heights(&triangles, min, max, limit);
            for &y in &want {
                assert!(
                    got.iter().any(|&[l, h]| y >= l - 1e-4 && y <= h + 1e-4),
                    "{context}: {y} is missing from {got:?}"
                );
            }
            // Each end is a height some floor really has, up to the spacing of the samples.
            for end in got.iter().flatten() {
                let slack = 0.03;
                let near = want.iter().any(|y| (y - end).abs() < slack);
                let sliver = got
                    .iter()
                    .any(|&[l, h]| (l == *end || h == *end) && h - l < slack);
                assert!(near || sliver, "{context}: {end} in {got:?} has no floor");
            }
            found += usize::from(!got.is_empty());
            split += usize::from(got.len() > 1);
        }
        assert!(found > 20 && split > 2, "{name}: {found} {split}");
    }
}

#[test]
fn t9_floor_heights_of_boxes_and_ramps() {
    let cuboid = |h: V| Shape::Box { half_extents: h };
    let ramp_at = At::new([10.0, 0.0, 0.0], [20.0, 0.0, 0.0]);
    let (world, entities) = build(
        vec![
            Item::Shape(At::new([0.0, 0.5, 0.0], [0.0; 3]), cuboid([1.0, 0.5, 1.0])),
            Item::Shape(At::new([0.0, 2.0, 0.0], [0.0; 3]), cuboid([1.0, 0.25, 1.0])),
            Item::Shape(ramp_at, cuboid([1.0, 0.1, 2.0])),
        ],
        Vec::new(),
    );
    let view = view_of(&world, [0.0; 3], &entities);
    // A buried surface counts, and the sides and undersides do not.
    assert_eq!(
        floor_heights(&view, [-5.0; 3], [5.0; 3], 45.0),
        [[1.0, 1.0], [2.25, 2.25]]
    );
    assert_eq!(
        floor_heights(&view, [-5.0, 1.5, -5.0], [5.0; 3], 45.0),
        [[2.25, 2.25]]
    );
    assert!(floor_heights(&view, [-5.0, 1.1, -5.0], [5.0, 2.0, 5.0], 45.0).is_empty());
    let (min, max) = ([8.0, -5.0, -1.0], [12.0, 5.0, 1.0]);
    let got = floor_heights(&view, min, max, 45.0);
    // The top face is `y' = 0.1` turned 20 degrees about x, cut at `z = -1` and `z = 1`.
    let (sin20, cos20) = sin_cos(20f32.to_radians());
    let at_z = |z: f32| (0.1 - z * sin20) / cos20;
    assert_eq!(got.len(), 1, "{got:?}");
    assert!((got[0][0] - at_z(1.0)).abs() < 1e-4, "{got:?}");
    assert!((got[0][1] - at_z(-1.0)).abs() < 1e-4, "{got:?}");
    assert!(floor_heights(&view, min, max, 19.0).is_empty());
    let mut out = vec![[0.0; 2]];
    view.floor_heights([0.0; 3], [f32::NAN; 3], 45.0, &mut out);
    assert!(out.is_empty());
    assert!(view.solids().iter().all(|s| !s.hollow));
}

#[test]
fn t9_only_a_triangle_mesh_is_hollow() {
    let at = At::new([0.0; 3], [0.0; 3]);
    let field = Shape::Heightfield {
        rows: 2,
        cols: 2,
        heights: vec![0.0; 4],
        scale: [1.0, 1.0, 1.0],
    };
    let (world, entities) = build(
        vec![
            Item::Shape(at, Shape::Mesh { path: "box".into() }),
            Item::Shape(At::new([5.0, 0.0, 0.0], [0.0; 3]), field),
            Item::Shape(
                At::new([9.0, 0.0, 0.0], [0.0; 3]),
                Shape::Sphere { radius: 0.5 },
            ),
        ],
        vec![("box", box_mesh(&[([0.0; 3], [0.5; 3])]))],
    );
    let physics = physics(&world);
    let filter = physics.sweep_filter(&QueryFilter::new()).unwrap();
    for solids in [
        physics.solids(&filter),
        view_of(&world, [0.0; 3], &entities).solids().to_vec(),
    ] {
        let hollow: Vec<bool> = solids.iter().map(|s| s.hollow).collect();
        assert_eq!(hollow, [true, false, false]);
    }
}

// --- analytic answers --------------------------------------------------------------------------

/// The height of the authored surface over `(x, z)`, found by marching membership down.
fn surface_height(authored: &Authored, at: At, x: f32, z: f32, top: f32) -> Option<f32> {
    let inside = |y: f32| {
        authored
            .parts()
            .iter()
            .any(|(part, shape)| shape.inside(part.inverse(at.inverse([x, y, z]))))
    };
    let mut y = top;
    while y > top - 8.0 {
        if inside(y) {
            let (mut low, mut high) = (y, y + 0.002);
            for _ in 0..20 {
                let middle = (low + high) * 0.5;
                if inside(middle) {
                    low = middle;
                } else {
                    high = middle;
                }
            }
            return Some(low);
        }
        y -= 0.002;
    }
    None
}

#[test]
fn t3_floor_and_blocked_heights_match_the_authored_surfaces() {
    let mut rng = DeterministicRng::new(SEED + 3);
    let (mut floors, mut blocks, mut clears, mut normals) = (0, 0, 0, 0);
    for case in 0..3 {
        for (name, authored) in shapes(&mut rng) {
            let at = random_at(&mut rng, 2.0);
            let (world, entities) = alone(at, &authored);
            let view = view_of(&world, [0.0; 3], &entities);
            let solid = view.solids()[0];
            let top = solid.max[1] + 0.5;
            let context = format!("seed {SEED:#x} case {case} {name} {at:?}");
            let shrunk = authored.shrunk();
            for k in 0..40 {
                let x = range(&mut rng, solid.min[0], solid.max[0]);
                let z = range(&mut rng, solid.min[2], solid.max[2]);
                let found = view.floor_below([x, top, z], 20.0);
                let full = surface_height(&authored, at, x, z, top);
                let least = surface_height(&shrunk, at, x, z, top);
                // The hull lies between the two surfaces.
                if let Some(least) = least {
                    assert!(
                        found.is_some_and(|f| f.y >= least - 1.1e-3),
                        "{context} probe {k}: {found:?} under {least}"
                    );
                }
                let (Some(found), Some(full)) = (found, full) else {
                    continue;
                };
                assert!(
                    found.y <= full + 1.1e-3,
                    "{context} probe {k}: {} over {full}",
                    found.y
                );
                assert_eq!(found.entity, solid.entity);
                assert!((norm(found.normal) - 1.0).abs() < 1e-3 && found.normal[1] > 0.0);
                if name == "box" || name == "mesh" {
                    let local = at.inverse([x, found.y, z]);
                    let half = match &authored.shape {
                        Shape::Box { half_extents } => *half_extents,
                        _ => authored.mesh_half,
                    };
                    let on: Vec<usize> = (0..3)
                        .filter(|&i| local[i].abs() > half[i] - 2e-3)
                        .collect();
                    // At an edge either face will do.
                    if let [axis] = on[..] {
                        let mut normal = [0.0; 3];
                        normal[axis] = local[axis].signum();
                        let normal = quat_rotate(at.q, normal);
                        assert!(
                            norm(sub(normal, found.normal)) < 1e-3,
                            "{context}: {normal:?}"
                        );
                        normals += 1;
                    }
                }
                floors += 1;
            }
            // A mesh is a surface; its cut has no inside.
            for k in 0..8 {
                let pick = |rng: &mut DeterministicRng, axis: usize| {
                    range(rng, solid.min[axis] - 0.3, solid.max[axis] + 0.3)
                };
                let (from, to) = if name == "mesh" {
                    (
                        [solid.min[0] - 0.5, pick(&mut rng, 2)],
                        [solid.max[0] + 0.5, pick(&mut rng, 2)],
                    )
                } else {
                    (
                        [pick(&mut rng, 0), pick(&mut rng, 2)],
                        [pick(&mut rng, 0), pick(&mut rng, 2)],
                    )
                };
                let (low, high) = (solid.min[1] - 0.2, solid.max[1] + 0.2);
                let got = blocked(&view, from, to, low, high);
                let [dx, dz] = [to[0] - from[0], to[1] - from[1]];
                let length = (dx * dx + dz * dz).sqrt();
                let steps = (length / 0.005).ceil() as usize;
                let within = |authored: &Authored, y: f32| {
                    (0..=steps).any(|i| {
                        let s = i as f32 / steps as f32;
                        let p = [
                            from[0] + (to[0] - from[0]) * s,
                            y,
                            from[1] + (to[1] - from[1]) * s,
                        ];
                        authored
                            .parts()
                            .iter()
                            .any(|(part, shape)| shape.inside(part.inverse(at.inverse(p))))
                    })
                };
                let mut y = low + 0.02;
                while y < high - 0.02 {
                    if within(&shrunk, y) {
                        assert!(covered(&got, y), "{context} line {k} open at {y}: {got:?}");
                        blocks += 1;
                    }
                    // The sampling may miss a thin crossing, so its neighbours must be clear too.
                    if [y - 0.015, y, y + 0.015]
                        .iter()
                        .all(|&y| !within(&authored, y))
                    {
                        assert!(
                            !covered(&got, y),
                            "{context} line {k} blocked at {y}: {got:?}"
                        );
                        clears += 1;
                    }
                    y += 0.037;
                }
            }
        }
    }
    assert!(floors > 200, "{floors}");
    assert!(normals > 30, "{normals}");
    assert!(blocks > 500 && clears > 500, "{blocks} {clears}");
}

#[test]
fn t3_body_fits_just_outside_the_radius_and_not_just_inside() {
    let radius = 0.4;
    // Each case: a shape, and the point of its surface farthest along +x at its middle height.
    let cases = [
        (
            "box",
            Shape::Box {
                half_extents: [0.5, 1.0, 0.5],
            },
            0.5,
        ),
        ("ball", Shape::Sphere { radius: 0.7 }, 0.7),
        (
            "capsule",
            Shape::Capsule {
                half_height: 0.6,
                radius: 0.5,
            },
            0.5,
        ),
        (
            "cylinder",
            Shape::Cylinder {
                half_height: 1.0,
                radius: 0.8,
            },
            0.8,
        ),
        ("mesh", Shape::Mesh { path: "box".into() }, 0.5),
    ];
    let mut compared = 0;
    for (name, shape, reach) in cases {
        let authored = Authored {
            shape,
            mesh_half: [0.5, 1.0, 0.5],
        };
        let at = At::new([1.0, 2.0, -3.0], [0.0; 3]);
        let (world, entities) = alone(at, &authored);
        let view = view_of(&world, [0.0; 3], &entities);
        // The axis' lowest point, at the shape's middle height.
        let feet = |gap: f32| [at.t[0] + reach + gap, at.t[1] - radius, at.t[2]];
        assert!(
            view.body_fits(feet(radius + 0.005), radius, 1.8),
            "{name} outside"
        );
        assert!(
            !view.body_fits(feet(radius - 0.005), radius, 1.8),
            "{name} inside"
        );
        // A ball, when the height is under the diameter.
        assert!(
            view.body_fits(feet(radius + 0.005), radius, 0.1),
            "{name} ball outside"
        );
        assert!(
            !view.body_fits(feet(radius - 0.005), radius, 0.1),
            "{name} ball inside"
        );
        // Resting on the top, and sunk past the slack.
        let top = view
            .floor_below([at.t[0], at.t[1] + 5.0, at.t[2]], 10.0)
            .unwrap()
            .y;
        assert!(
            view.body_fits([at.t[0], top, at.t[2]], radius, 1.8),
            "{name} resting"
        );
        assert!(
            !view.body_fits([at.t[0], top - 0.005, at.t[2]], radius, 1.8),
            "{name} sunk"
        );
        // No floor from inside a hull.
        if name != "mesh" {
            assert_eq!(view.floor_below(at.t, 10.0), None, "{name}");
            assert!(!view.body_fits(at.t, 0.1, 0.2), "{name} buried");
        }
        compared += 1;
    }
    assert_eq!(compared, 5);
}

#[test]
fn bad_arguments_answer_nothing() {
    let shape = Shape::Box {
        half_extents: [1.0; 3],
    };
    let (world, entities) = build(
        vec![Item::Shape(At::new([0.0; 3], [0.0; 3]), shape)],
        Vec::new(),
    );
    let view = view_of(&world, [0.0; 3], &entities);
    assert!(!view.body_fits([f32::NAN, 5.0, 0.0], 0.4, 1.8));
    assert!(!view.body_fits([0.0, 5.0, 0.0], f32::INFINITY, 1.8));
    assert_eq!(view.floor_below([0.0, f32::NAN, 0.0], 5.0), None);
    assert_eq!(view.floor_below([0.0, 5.0, 0.0], -1.0), None);
    assert!(view.floor_below([0.0, 5.0, 0.0], f32::INFINITY).is_some());
    assert!(blocked(&view, [-2.0, 0.0], [-2.0, 0.0], -2.0, 2.0).is_empty());
    assert!(blocked(&view, [-2.0, 0.0], [2.0, 0.0], 2.0, 2.0).is_empty());
    assert!(blocked(&view, [-2.0, 0.0], [f32::NAN, 0.0], -2.0, 2.0).is_empty());
    assert!(slices(&view, f32::NAN, EVERYWHERE.0, EVERYWHERE.1).is_empty());
    let everywhere = slices(&view, 0.0, [f32::NEG_INFINITY; 2], [f32::INFINITY; 2]);
    assert_eq!(everywhere.len(), 4);
    // A line on a face only grazes it.
    assert!(blocked(&view, [-2.0, 1.0], [2.0, 1.0], -2.0, 2.0).is_empty());
}

#[test]
fn floors_of_one_height_are_told_apart_by_their_normals_not_their_entities() {
    // A triangle at `y = 0.25` over the origin, climbing toward `side`.
    let ramp = |side: f32| {
        let mut mesh = TriangleMesh {
            hash: 4,
            ..TriangleMesh::default()
        };
        mesh.vertices = vec![[-side, -0.25, -1.0], [-side, -0.25, 1.0], [side, 0.75, 0.0]];
        mesh.triangles = vec![[0, 1, 2]];
        mesh
    };
    let item = |name: &str| {
        let at = At::new([0.0; 3], [0.0; 3]);
        let shape = match name {
            "level" => Shape::Box {
                half_extents: [1.0, 0.25, 1.0],
            },
            _ => Shape::Mesh { path: name.into() },
        };
        Item::Shape(at, shape)
    };
    let normal = |names: [&str; 2]| {
        let meshes = vec![("up", ramp(1.0)), ("down", ramp(-1.0))];
        let (world, entities) = build(names.map(item).into(), meshes);
        let view = view_of(&world, [0.0; 3], &entities);
        let floor = view.floor_below([0.0, 2.0, 0.0], 5.0).unwrap();
        assert_eq!(floor.y, 0.25, "{names:?}");
        floor.normal
    };
    // The more upright wins, whichever was made first.
    assert_eq!(normal(["up", "level"]), [0.0, 1.0, 0.0]);
    assert_eq!(normal(["level", "up"]), [0.0, 1.0, 0.0]);
    // Equally upright: by the normal's value.
    assert_eq!(normal(["up", "down"]), normal(["down", "up"]));
}

#[test]
fn a_side_on_a_cell_border_lists_the_cells_of_both_sides() {
    // One face of a box, `x = 16`, from `z = 2` to 14: nothing else lists a cell near it.
    let mesh = TriangleMesh {
        hash: 6,
        vertices: vec![
            [16.0, 0.0, 2.0],
            [16.0, 2.0, 2.0],
            [16.0, 0.0, 14.0],
            [16.0, 2.0, 14.0],
        ],
        triangles: vec![[0, 1, 2], [1, 3, 2]],
        ..TriangleMesh::default()
    };
    let at = At::new([0.0; 3], [0.0; 3]);
    let shape = Shape::Mesh {
        path: "face".into(),
    };
    let (world, entities) = build(vec![Item::Shape(at, shape)], vec![("face", mesh)]);
    let view = view_of(&world, [0.0; 3], &entities);
    assert_eq!(view.side_cells(0, 16.0, 30.0), Some(vec![[0, 0], [1, 0]]));
}

// --- far from the origin -----------------------------------------------------------------------

/// Everything the four probes say on a fixed set of arguments.
#[derive(Debug, Default, PartialEq)]
struct Answers {
    slices: Vec<SliceSegment>,
    floors: Vec<Option<(EntityId, f32, V)>>,
    fits: Vec<bool>,
    blocked: Vec<Vec<[f32; 2]>>,
}

fn answers(view: &SolidView<'_>, seed: u64) -> Answers {
    let mut rng = DeterministicRng::new(seed);
    let mut all = Answers::default();
    for _ in 0..150 {
        let x = range(&mut rng, -6.0, 6.0);
        let z = range(&mut rng, -6.0, 6.0);
        let y = range(&mut rng, -1.0, 2.0);
        all.slices
            .extend(slices(view, y, [x - 1.0, z - 1.0], [x + 1.0, z + 1.0]));
        all.floors.push(
            view.floor_below([x, y + 3.0, z], 8.0)
                .map(|f| (f.entity, f.y, f.normal)),
        );
        all.fits.push(view.body_fits([x, y, z], 0.4, 1.8));
        all.blocked
            .push(blocked(view, [x, z], [x + 1.5, z - 0.8], -3.0, 3.0));
    }
    all
}

/// One of each kind of solid, at `base + offset` each.
fn scene(base: V, offsets: &[At]) -> (World, Vec<EntityId>) {
    let mut rng = DeterministicRng::new(SEED + 4);
    let heights = bumps(&mut rng);
    let field = Shape::Heightfield {
        rows: ROWS,
        cols: COLS,
        heights,
        scale: [9.0, 1.0, 11.0],
    };
    let mut list = shapes(&mut rng);
    list.push((
        "heightfield",
        Authored {
            shape: field,
            mesh_half: [0.0; 3],
        },
    ));
    let mesh_half = list[0].1.mesh_half;
    let items = list
        .into_iter()
        .zip(offsets)
        .map(|((_, authored), at)| {
            let moved = At {
                t: add(base, at.t),
                q: at.q,
            };
            Item::Shape(moved, authored.shape)
        })
        .collect();
    build(items, vec![("box", box_mesh(&[([0.0; 3], mesh_half)]))])
}

#[test]
fn t4_far_from_the_origin_the_answers_are_the_same() {
    let shift = [50_000.0, 0.0, -50_000.0];
    let mut rng = DeterministicRng::new(SEED + 40);
    // Poses on the 1/256 m grid, which the far world holds exactly, then any poses.
    for exact in [true, false] {
        let offsets: Vec<At> = (0..8)
            .map(|_| {
                let mut at = random_at(&mut rng, 4.0);
                at.t[1] *= 0.25;
                if exact {
                    at.t = at.t.map(|c| (c * 256.0).round() / 256.0);
                }
                at
            })
            .collect();
        // What the far world really holds, seen from its origin.
        let held: Vec<At> = offsets
            .iter()
            .map(|at| At {
                t: sub(add(shift, at.t), shift),
                q: at.q,
            })
            .collect();
        for (at, held) in offsets.iter().zip(&held) {
            let moved = norm(sub(at.t, held.t));
            assert!(
                moved <= if exact { 0.0 } else { 2e-3 },
                "seed {SEED:#x} {moved}"
            );
        }
        let (near_world, near_entities) = scene([0.0; 3], &held);
        let (far_world, far_entities) = scene(shift, &offsets);
        let near = view_of(&near_world, [0.0; 3], &near_entities);
        let far = view_of(&far_world, shift, &far_entities);
        let (a, b) = (answers(&near, SEED + 41), answers(&far, SEED + 41));
        let found = a.floors.iter().flatten().count();
        let misfits = a.fits.iter().filter(|f| !**f).count();
        let crossed = a.blocked.iter().filter(|b| !b.is_empty()).count();
        assert!(a.slices.len() > 100 && found > 50 && misfits > 10 && crossed > 50);
        // Printed floats tell every bit apart, the zeroes' signs included.
        assert_eq!(
            format!("{a:?}"),
            format!("{b:?}"),
            "seed {SEED:#x} exact {exact}"
        );
        let boxes = |v: &SolidView<'_>| -> Vec<(V, V)> {
            v.solids().iter().map(|s| (s.min, s.max)).collect()
        };
        assert_eq!(boxes(&near), boxes(&far));
    }
}

// --- one window, three ways --------------------------------------------------------------------

/// A wall with a window, as `(centre, half extents)` boxes in whole units: posts, sill, lintel.
const WALL: [(V, V); 4] = [
    ([-10.0, 12.0, 0.0], [6.0, 12.0, 1.0]),
    ([10.0, 12.0, 0.0], [6.0, 12.0, 1.0]),
    ([0.0, 4.0, 0.0], [4.0, 4.0, 1.0]),
    ([0.0, 20.0, 0.0], [4.0, 4.0, 1.0]),
];

/// The wall as separate boxes, one compound and one mesh, posed by `at`.
fn walls(unit: f32, at: At) -> Vec<(World, Vec<EntityId>)> {
    let boxes: Vec<(V, V)> = WALL
        .iter()
        .map(|&(c, h)| (mul(c, unit), mul(h, unit)))
        .collect();
    let cuboid = |h: V| Shape::Box { half_extents: h };
    let separate = boxes
        .iter()
        .map(|&(c, h)| {
            Item::Shape(
                At {
                    t: at.apply(c),
                    q: at.q,
                },
                cuboid(h),
            )
        })
        .collect();
    let compound = Shape::Compound {
        parts: boxes
            .iter()
            .map(|&(c, h)| CompoundPart {
                translation: c,
                rotation: [0.0; 3],
                shape: cuboid(h),
            })
            .collect(),
    };
    let mesh = Shape::Mesh {
        path: "wall".into(),
    };
    vec![
        build(separate, Vec::new()),
        build(vec![Item::Shape(at, compound)], Vec::new()),
        build(
            vec![Item::Shape(at, mesh)],
            vec![("wall", box_mesh(&boxes))],
        ),
    ]
}

fn closed(intervals: Vec<[f32; 2]>) -> Vec<[f32; 2]> {
    let mut out: Vec<[f32; 2]> = Vec::new();
    for next in intervals {
        match out.last_mut() {
            Some(last) if next[0] - last[1] < 1e-3 => last[1] = last[1].max(next[1]),
            _ => out.push(next),
        }
    }
    out
}

fn same_intervals(a: &[[f32; 2]], b: &[[f32; 2]], within: f32) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(p, q)| (p[0] - q[0]).abs() < within && (p[1] - q[1]).abs() < within)
}

#[test]
fn t5_one_window_three_ways_blocks_the_same_heights() {
    // 3-4-5 angles and a unit of 25/256 m keep every box centre on the 1/256 m grid at 50 km.
    let tipped = euler_xyz_degrees_to_quat([53.130_104, 36.869_896, 0.0]);
    for base in [[0.0; 3], [50_000.0, 0.0, -50_000.0]] {
        for (unit, q) in [(0.125, IDENTITY), (25.0 / 256.0, tipped)] {
            let at = At { t: base, q };
            let worlds = walls(unit, at);
            let views: Vec<SolidView<'_>> = worlds
                .iter()
                .map(|(world, entities)| view_of(world, base, entities))
                .collect();
            let local = At { t: [0.0; 3], q };
            let mut compared = 0;
            for k in -70..=70 {
                let x = k as f32 * unit * 0.25 + 0.001;
                let a = local.apply([x, 12.0 * unit, -30.0 * unit]);
                let b = local.apply([x, 12.0 * unit, 30.0 * unit]);
                let probes: Vec<Vec<[f32; 2]>> = views
                    .iter()
                    .map(|v| closed(blocked(v, [a[0], a[2]], [b[0], b[2]], -10.0, 10.0)))
                    .collect();
                for other in &probes[1..] {
                    assert!(
                        same_intervals(&probes[0], other, 1e-4),
                        "base {base:?} unit {unit} x {x}: {probes:?}"
                    );
                }
                compared += usize::from(!probes[0].is_empty());
            }
            assert!(compared > 40, "{compared}");
            if q != IDENTITY {
                continue;
            }
            for view in &views {
                // As returned: no gaps closed here.
                let at_x = |x: f32| blocked(view, [x, -1.0], [x, 1.0], -1.0, 4.0);
                let window = at_x(0.0);
                assert!(
                    same_intervals(&window, &[[0.0, 1.0], [2.0, 3.0]], 1e-5),
                    "{window:?}"
                );
                let post = at_x(1.25);
                assert!(same_intervals(&post, &[[0.0, 3.0]], 1e-5), "{post:?}");
            }
        }
    }
}

// --- independence, overrides, refusals ---------------------------------------------------------

#[test]
fn t7_pick_order_and_far_solids_change_nothing() {
    let shift = [0.0; 3];
    let mut rng = DeterministicRng::new(SEED + 7);
    let offsets: Vec<At> = (0..8)
        .map(|_| {
            let mut at = random_at(&mut rng, 4.0);
            at.t[1] *= 0.25;
            at
        })
        .collect();
    let (mut world, entities) = scene(shift, &offsets);
    let want = answers(&view_of(&world, [0.0; 3], &entities), SEED + 71);
    assert!(want.slices.len() > 100 && want.floors.iter().flatten().count() > 50);
    for round in 0..4 {
        let mut shuffled = entities.clone();
        for i in (1..shuffled.len()).rev() {
            shuffled.swap(i, rng.gen_range_usize(0..i + 1));
        }
        let got = answers(&view_of(&world, [0.0; 3], &shuffled), SEED + 71);
        assert_eq!(want, got, "seed {SEED:#x} round {round}");
    }
    let mut all = entities.clone();
    for i in 0..40 {
        let entity = world.spawn();
        let far = [200.0 + 3.0 * i as f32, 0.0, -150.0];
        world.insert(entity, TestPose::at(far)).unwrap();
        world
            .insert(entity, collider(Shape::Sphere { radius: 1.0 }, false))
            .unwrap();
        all.push(entity);
    }
    let mut schedule = Schedule::new();
    install::<TestPose, NoParent>(&mut schedule, PhysicsSpace::Free);
    tick(&mut world, &mut schedule, 1);
    assert_eq!(physics(&world).body_count(), all.len());
    let got = answers(&view_of(&world, [0.0; 3], &all), SEED + 71);
    assert_eq!(want, got, "seed {SEED:#x} with far solids");
}

#[test]
fn t7_equal_floors_go_to_the_lower_entity() {
    let flat = || Shape::Box {
        half_extents: [1.0, 0.5, 1.0],
    };
    let at = At::new([0.0; 3], [0.0; 3]);
    let (world, entities) = build(
        vec![Item::Shape(at, flat()), Item::Shape(at, flat())],
        Vec::new(),
    );
    for picks in [[entities[0], entities[1]], [entities[1], entities[0]]] {
        let view = view_of(&world, [0.0; 3], &picks);
        let floor = view.floor_below([0.2, 3.0, 0.1], 5.0).unwrap();
        assert_eq!((floor.entity, floor.y), (entities[0], 0.5));
    }
}

#[test]
fn t8_the_listing_is_sorted_solid_and_revised_like_static_bodies() {
    let ball = |x: f32| {
        Item::Shape(
            At::new([x, 0.0, 0.0], [0.0; 3]),
            Shape::Sphere { radius: 0.5 },
        )
    };
    let (mut world, mut entities) = build(vec![ball(0.0), ball(3.0)], Vec::new());
    let sensor = world.spawn();
    world.insert(sensor, TestPose::at([6.0, 0.0, 0.0])).unwrap();
    world
        .insert(sensor, collider(Shape::Sphere { radius: 0.5 }, true))
        .unwrap();
    let mut schedule = Schedule::new();
    install::<TestPose, NoParent>(&mut schedule, PhysicsSpace::Free);
    tick(&mut world, &mut schedule, 1);
    let physics = physics(&world);
    assert_eq!(physics.body_count(), 3);
    let filter = physics.sweep_filter(&QueryFilter::new()).unwrap();
    let solids = physics.solids(&filter);
    entities.sort();
    assert_eq!(
        solids.iter().map(|s| s.entity).collect::<Vec<_>>(),
        entities
    );
    assert!(solids.iter().all(|s| s.fixed && s.layers == 1));
    assert_eq!(
        (solids[1].min, solids[1].max),
        ([2.5, -0.5, -0.5], [3.5, 0.5, 0.5])
    );
    let revisions: Vec<u64> = physics
        .static_bodies()
        .filter(|b| b.entity != sensor)
        .map(|b| b.revision)
        .collect();
    assert_eq!(
        solids.iter().map(|s| s.revision).collect::<Vec<_>>(),
        revisions
    );
}

#[test]
fn t8_an_override_moves_the_answers_and_leaves_the_world_alone() {
    let shape = Shape::Box {
        half_extents: [0.5; 3],
    };
    let (world, entities) = build(
        vec![Item::Shape(At::new([0.0; 3], [0.0; 3]), shape)],
        Vec::new(),
    );
    let physics = physics(&world);
    let before = physics.to_bytes().unwrap();
    let entity = entities[0];
    let at = |pose| {
        physics
            .solid_view([0.0; 3], &[SolidPick { entity, pose }])
            .unwrap()
    };
    let own = at(None);
    let same = at(Some(([0.0; 3], IDENTITY)));
    let moved = at(Some(([4.0, 1.0, 0.0], IDENTITY)));
    assert_eq!(own.solids(), same.solids());
    assert_ne!(own.solids()[0].revision, moved.solids()[0].revision);
    assert_eq!(moved.solids()[0].min, [3.5, 0.5, -0.5]);
    let floor = |v: &SolidView<'_>, x: f32| v.floor_below([x, 5.0, 0.0], 10.0).map(|f| f.y);
    assert_eq!((floor(&own, 0.0), floor(&own, 4.0)), (Some(0.5), None));
    assert_eq!((floor(&moved, 0.0), floor(&moved, 4.0)), (None, Some(1.5)));
    assert!(!own.body_fits([0.0; 3], 0.3, 1.0) && moved.body_fits([0.0; 3], 0.3, 1.0));
    assert!(
        before == physics.to_bytes().unwrap(),
        "a view changed the world"
    );
}

#[test]
fn t8_a_view_refuses_what_it_cannot_pose() {
    let shape = || Shape::Box {
        half_extents: [0.5; 3],
    };
    let (mut world, entities) = build(
        vec![Item::Shape(At::new([0.0; 3], [0.0; 3]), shape())],
        Vec::new(),
    );
    let sensor = world.spawn();
    world.insert(sensor, TestPose::at([3.0, 0.0, 0.0])).unwrap();
    world.insert(sensor, collider(shape(), true)).unwrap();
    let mut schedule = Schedule::new();
    install::<TestPose, NoParent>(&mut schedule, PhysicsSpace::Free);
    tick(&mut world, &mut schedule, 1);
    assert_eq!(physics(&world).body_count(), 2);
    let entity = entities[0];
    let pick = |entity, pose| SolidPick { entity, pose };
    let refused = |origin: V, picks: &[SolidPick], says: &str| {
        let error = match physics(&world).solid_view(origin, picks) {
            Ok(_) => panic!("accepted {picks:?}"),
            Err(error) => error.to_string(),
        };
        assert!(error.contains(says), "`{error}` should say `{says}`");
    };
    let ghost = EntityId::new(99, 0);
    refused([0.0; 3], &[pick(ghost, None)], "has no body");
    refused([0.0; 3], &[pick(sensor, None)], "is a sensor");
    refused(
        [0.0; 3],
        &[pick(entity, None), pick(entity, None)],
        "is picked twice",
    );
    let bad_translation = Some(([f32::NAN, 0.0, 0.0], IDENTITY));
    refused(
        [0.0; 3],
        &[pick(entity, bad_translation)],
        "`translation` must be finite",
    );
    let bad_rotation = Some(([0.0; 3], [0.0; 4]));
    refused(
        [0.0; 3],
        &[pick(entity, bad_rotation)],
        "`rotation` must be a unit quaternion",
    );
    refused(
        [0.0; 3],
        &[pick(entity, bad_rotation)],
        &format!("{entity:?}"),
    );
    refused(
        [f32::INFINITY, 0.0, 0.0],
        &[pick(entity, None)],
        "`origin` must be finite",
    );
}

#[test]
fn solid_at_is_the_listed_solid() {
    let mut rng = DeterministicRng::new(SEED);
    let items = shapes(&mut rng)
        .into_iter()
        .filter(|(name, _)| *name != "mesh")
        .map(|(_, authored)| Item::Shape(random_at(&mut rng, 40.0), authored.shape))
        .collect();
    let (world, _) = build(items, Vec::new());
    let physics = physics(&world);
    let filter = physics.sweep_filter(&QueryFilter::new()).unwrap();
    let listed = physics.solids(&filter);
    assert!(listed.len() >= 6, "{listed:?}");
    for solid in listed {
        let entity = solid.entity;
        let own = SolidPick { entity, pose: None };
        assert_eq!(physics.solid_at(own).unwrap(), solid);
        let pose = physics.solid_pose(entity);
        assert!(pose.is_some());
        assert_eq!(physics.solid_at(SolidPick { entity, pose }).unwrap(), solid);
        let (translation, rotation) = pose.unwrap();
        let moved = Some((
            [translation[0] + 1.0, translation[1], translation[2]],
            rotation,
        ));
        let moved = physics
            .solid_at(SolidPick {
                entity,
                pose: moved,
            })
            .unwrap();
        assert_ne!(moved.min, solid.min);
        assert_ne!(moved.revision, solid.revision);
    }
}
