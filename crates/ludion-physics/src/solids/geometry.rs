//! Posed geometry in view space: convex hulls built from the primitive shapes, and borrowed
//! triangle grids gathered by a box.

use std::ops::Range;

use ludion_core::math::{quat_rotate, sin_cos, sqrt};
use rapier3d::parry::shape::{HeightField, Shape as ParryShape, TriMesh};
use rapier3d::prelude::{Aabb, Pose};

use crate::world::{from_vector, to_vector};

/// The squared length under which a vector has no direction.
const DEGENERATE: f32 = 1e-12;

/// How far off its plane a face's corner may be before the face is split.
const FLAT: f32 = 1e-5;

pub(crate) fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

pub(crate) fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

pub(crate) fn scale(a: [f32; 3], k: f32) -> [f32; 3] {
    [a[0] * k, a[1] * k, a[2] * k]
}

pub(crate) fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub(crate) fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// `v` at unit length, or `None` when it has no direction.
pub(crate) fn unit(v: [f32; 3]) -> Option<[f32; 3]> {
    let squared = dot(v, v);
    (squared > DEGENERATE).then(|| scale(v, 1.0 / sqrt(squared)))
}

/// A rigid frame as three rotated basis columns and a translation.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Frame {
    cols: [[f32; 3]; 3],
    t: [f32; 3],
}

impl Frame {
    /// The frame at `translation` turned by the near-unit quaternion `rotation`, normalized so
    /// that the columns' transpose is their inverse.
    pub(crate) fn new(translation: [f32; 3], rotation: [f32; 4]) -> Self {
        let [x, y, z, w] = rotation;
        let length = sqrt(x * x + y * y + z * z + w * w);
        let q = rotation.map(|c| c / length);
        Self {
            cols: [
                quat_rotate(q, [1.0, 0.0, 0.0]),
                quat_rotate(q, [0.0, 1.0, 0.0]),
                quat_rotate(q, [0.0, 0.0, 1.0]),
            ],
            t: translation,
        }
    }

    /// The frame of a compound part's solver pose, relative to `self`.
    pub(crate) fn part(&self, pose: &Pose) -> Self {
        let r = pose.rotation;
        let local = Frame::new(from_vector(pose.translation), [r.x, r.y, r.z, r.w]);
        Self {
            cols: local.cols.map(|c| self.vector(c)),
            t: self.point(local.t),
        }
    }

    pub(crate) fn vector(&self, v: [f32; 3]) -> [f32; 3] {
        let [x, y, z] = self.cols;
        [
            x[0] * v[0] + y[0] * v[1] + z[0] * v[2],
            x[1] * v[0] + y[1] * v[1] + z[1] * v[2],
            x[2] * v[0] + y[2] * v[1] + z[2] * v[2],
        ]
    }

    pub(crate) fn point(&self, v: [f32; 3]) -> [f32; 3] {
        add(self.vector(v), self.t)
    }

    /// The box, in this frame's local space, around the outer box `min..max`.
    fn local_box(&self, min: [f32; 3], max: [f32; 3]) -> ([f32; 3], [f32; 3]) {
        let centre = sub(scale(add(min, max), 0.5), self.t);
        let half = scale(sub(max, min), 0.5);
        let local = self.cols.map(|c| dot(c, centre));
        let reach = self.cols.map(|c| dot(c.map(f32::abs), half));
        loosen(sub(local, reach), add(local, reach))
    }

    /// The outer box around the local box `min..max` posed by this frame.
    pub(crate) fn outer_box(&self, min: [f32; 3], max: [f32; 3]) -> ([f32; 3], [f32; 3]) {
        let centre = self.point(scale(add(min, max), 0.5));
        let half = scale(sub(max, min), 0.5);
        let reach: [f32; 3] = std::array::from_fn(|axis| {
            self.cols[0][axis].abs() * half[0]
                + self.cols[1][axis].abs() * half[1]
                + self.cols[2][axis].abs() * half[2]
        });
        (sub(centre, reach), add(centre, reach))
    }
}

/// 1 cm plus 1e-5 of the largest coordinate of `min..max`: more than the rounding between a box
/// test and the exact test that follows it.
pub(crate) fn margin(min: [f32; 3], max: [f32; 3]) -> f32 {
    let largest = min.iter().chain(&max).fold(0.0f32, |m, v| m.max(v.abs()));
    0.01 + 1e-5 * largest
}

/// `min..max` widened by its [`margin`].
pub(crate) fn loosen(min: [f32; 3], max: [f32; 3]) -> ([f32; 3], [f32; 3]) {
    let margin = margin(min, max);
    (min.map(|v| v - margin), max.map(|v| v + margin))
}

/// A convex face: a run of [`Hull::index`], its outward unit normal and `dot(normal, vertex)`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Face {
    first: u32,
    len: u32,
    pub(crate) normal: [f32; 3],
    pub(crate) offset: f32,
    /// Part of a curved surface.
    pub(crate) round: bool,
}

/// A convex solid in view space.
#[derive(Clone, Debug, Default)]
pub(crate) struct Hull {
    verts: Vec<[f32; 3]>,
    index: Vec<u32>,
    pub(crate) faces: Vec<Face>,
    /// The axis segment and radius of a ball or capsule, whose true surface the faces inscribe.
    pub(crate) axis: Option<([f32; 3], [f32; 3], f32)>,
}

impl Hull {
    /// The vertices of `face`, in order around it.
    pub(crate) fn ring(&self, face: &Face) -> impl ExactSizeIterator<Item = [f32; 3]> + Clone + '_ {
        let run = face.first as usize..(face.first + face.len) as usize;
        self.index[run].iter().map(|&i| self.verts[i as usize])
    }

    /// The fan triangles of `face`.
    pub(crate) fn fan(&self, face: &Face) -> impl Iterator<Item = [[f32; 3]; 3]> + '_ {
        let mut ring = self.ring(face);
        let apex = ring.next().unwrap_or_default();
        let next = ring.clone().skip(1);
        ring.zip(next).map(move |(b, c)| [apex, b, c])
    }

    fn face(&mut self, ring: &[u32], normal: [f32; 3], round: bool) {
        self.faces.push(Face {
            first: self.index.len() as u32,
            len: ring.len() as u32,
            normal,
            offset: 0.0,
            round,
        });
        self.index.extend_from_slice(ring);
    }

    /// Adds the convex polygon `ring`, roughly facing `normal`, as planar faces. parry merges
    /// nearly coplanar triangles into one face, whose corners can then be millimetres off its plane.
    fn merged_face(&mut self, ring: &[u32], normal: [f32; 3]) {
        // A stack of its own: a split may be as deep as the ring is long.
        let mut rings = vec![ring];
        while let Some(ring) = rings.pop() {
            let at = |i: u32| self.verts[i as usize];
            let (Some(&first), Some(&last)) = (ring.first(), ring.last()) else {
                continue;
            };
            if ring.len() < 3 {
                continue;
            }
            let flat = ring
                .iter()
                .all(|&i| dot(normal, sub(at(i), at(first))).abs() <= FLAT);
            if flat {
                self.face(ring, normal, false);
                continue;
            }
            // The face of the hull on the edge `last..first`: the corner no other one is above.
            let outward = |i: u32| {
                let n = unit(cross(sub(at(i), at(first)), sub(at(last), at(first))))?;
                Some(if dot(n, normal) < 0.0 {
                    scale(n, -1.0)
                } else {
                    n
                })
            };
            let mut apex = 1;
            for k in 2..ring.len() - 1 {
                if outward(ring[apex]).is_none_or(|n| dot(n, sub(at(ring[k]), at(first))) > 0.0) {
                    apex = k;
                }
            }
            if let Some(n) = outward(ring[apex]) {
                self.face(&[first, ring[apex], last], n, false);
            }
            // The part before the apex is taken next, so its faces come first.
            rings.push(&ring[apex..]);
            rings.push(&ring[..=apex]);
        }
    }

    /// Moves a hull built in local space into the view by `frame`.
    fn posed(mut self, frame: &Frame) -> Self {
        for v in &mut self.verts {
            *v = frame.point(*v);
        }
        for face in &mut self.faces {
            face.normal = frame.vector(face.normal);
            face.offset = dot(
                face.normal,
                self.verts[self.index[face.first as usize] as usize],
            );
        }
        self.axis = self
            .axis
            .map(|(a, b, r)| (frame.point(a), frame.point(b), r));
        self
    }

    /// The box around the true surface.
    pub(crate) fn bounds(&self) -> ([f32; 3], [f32; 3]) {
        if let Some((a, b, r)) = self.axis {
            return (
                std::array::from_fn(|i| a[i].min(b[i]) - r),
                std::array::from_fn(|i| a[i].max(b[i]) + r),
            );
        }
        let start = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
        self.verts.iter().fold(start, |(min, max), v| {
            (
                std::array::from_fn(|i| min[i].min(v[i])),
                std::array::from_fn(|i| max[i].max(v[i])),
            )
        })
    }
}

/// The sides of the inscribed polygon standing for a circle of `radius`: its sagitta is about
/// 5 mm, a multiple of 4 within `12..=cap`.
pub(crate) fn sides(radius: f32, cap: u32) -> u32 {
    let n = 31.5 * sqrt(radius);
    let mut sides = 12;
    while sides < cap && (sides as f32) < n {
        sides += 4;
    }
    sides
}

/// `(cos, sin)` of each corner of an `n`-gon.
fn circle(n: u32) -> Vec<[f32; 2]> {
    (0..n)
        .map(|k| {
            let (sin, cos) = sin_cos(std::f32::consts::TAU * k as f32 / n as f32);
            [cos, sin]
        })
        .collect()
}

fn cuboid(half: [f32; 3]) -> Hull {
    let mut hull = Hull {
        verts: (0..8)
            .map(|i| std::array::from_fn(|k| if i >> k & 1 == 1 { half[k] } else { -half[k] }))
            .collect(),
        ..Hull::default()
    };
    // Vertex bit 0 is +x, bit 1 is +y, bit 2 is +z.
    hull.face(&[0, 4, 6, 2], [-1.0, 0.0, 0.0], false);
    hull.face(&[1, 3, 7, 5], [1.0, 0.0, 0.0], false);
    hull.face(&[0, 1, 5, 4], [0.0, -1.0, 0.0], false);
    hull.face(&[2, 6, 7, 3], [0.0, 1.0, 0.0], false);
    hull.face(&[0, 2, 3, 1], [0.0, 0.0, -1.0], false);
    hull.face(&[4, 5, 7, 6], [0.0, 0.0, 1.0], false);
    hull
}

fn cylinder(half_height: f32, radius: f32) -> Hull {
    let n = sides(radius, 96);
    let corners = circle(n);
    let mut hull = Hull::default();
    for y in [-half_height, half_height] {
        hull.verts
            .extend(corners.iter().map(|[c, s]| [radius * c, y, radius * s]));
    }
    for k in 0..n {
        let next = (k + 1) % n;
        let (sin, cos) = sin_cos(std::f32::consts::TAU * (k as f32 + 0.5) / n as f32);
        hull.face(&[k, next, next + n, k + n], [cos, 0.0, sin], true);
    }
    let bottom: Vec<u32> = (0..n).collect();
    let top: Vec<u32> = (n..2 * n).collect();
    hull.face(&bottom, [0.0, -1.0, 0.0], false);
    hull.face(&top, [0.0, 1.0, 0.0], false);
    hull
}

/// A ball (`a == b`) or capsule about the axis `a..b`, which runs along local `y`.
fn capsule(a: [f32; 3], b: [f32; 3], radius: f32) -> Hull {
    let n = sides(radius, 32);
    let quarter = n / 4;
    let corners = circle(n);
    let mut hull = Hull {
        axis: Some((a, b, radius)),
        ..Hull::default()
    };
    // Rings from the bottom pole to the top: one vertex at a pole, `n` elsewhere. A capsule
    // repeats the equator at both ends of its axis.
    let bands = quarter as i32;
    let mut lower: Vec<(i32, [f32; 3])> = (-bands..=0).map(|j| (j, a)).collect();
    let skip = i32::from(a == b);
    lower.extend((skip..=bands).map(|j| (j, b)));
    let mut rings: Vec<Range<u32>> = Vec::new();
    for (j, centre) in lower {
        let start = hull.verts.len() as u32;
        if j.abs() == bands {
            let pole = if j < 0 { -radius } else { radius };
            hull.verts.push(add(centre, [0.0, pole, 0.0]));
        } else {
            let (sin, cos) = sin_cos(std::f32::consts::FRAC_PI_2 * j as f32 / bands as f32);
            hull.verts.extend(
                corners
                    .iter()
                    .map(|[c, s]| add(centre, [radius * cos * c, radius * sin, radius * cos * s])),
            );
        }
        rings.push(start..hull.verts.len() as u32);
    }
    for pair in rings.windows(2) {
        let (low, high) = (pair[0].clone(), pair[1].clone());
        for k in 0..n {
            let next = (k + 1) % n;
            let at = |ring: &Range<u32>, k: u32| ring.start + if ring.len() == 1 { 0 } else { k };
            let mut ring = vec![at(&low, k), at(&low, next), at(&high, next), at(&high, k)];
            ring.dedup();
            if ring.first() == ring.last() {
                ring.pop();
            }
            let corner = |i: usize| hull.verts[ring[i] as usize];
            let normal = if ring.len() == 4 {
                cross(sub(corner(2), corner(0)), sub(corner(3), corner(1)))
            } else {
                cross(sub(corner(1), corner(0)), sub(corner(2), corner(0)))
            };
            let mut sum = [0.0; 3];
            for &i in &ring {
                sum = add(sum, hull.verts[i as usize]);
            }
            let centroid = scale(sum, 1.0 / ring.len() as f32);
            let on_axis = [a[0], centroid[1].clamp(a[1], b[1]), a[2]];
            let Some(mut normal) = unit(normal) else {
                continue;
            };
            if dot(normal, sub(centroid, on_axis)) < 0.0 {
                normal = scale(normal, -1.0);
            }
            hull.face(&ring, normal, true);
        }
    }
    hull
}

/// The posed hull of a convex shape; `None` for a shape that is not one this crate builds.
pub(crate) fn hull(shape: &dyn ParryShape, frame: &Frame) -> Option<Hull> {
    let local = if let Some(ball) = shape.as_ball() {
        capsule([0.0; 3], [0.0; 3], ball.radius)
    } else if let Some(cuboid_shape) = shape.as_cuboid() {
        cuboid(from_vector(cuboid_shape.half_extents))
    } else if let Some(shape) = shape.as_capsule() {
        let (a, b) = (from_vector(shape.segment.a), from_vector(shape.segment.b));
        capsule(a, b, shape.radius)
    } else if let Some(shape) = shape.as_cylinder() {
        cylinder(shape.half_height, shape.radius)
    } else {
        let convex = shape.as_convex_polyhedron()?;
        let mut hull = Hull {
            verts: convex.points().iter().map(|&p| from_vector(p)).collect(),
            ..Hull::default()
        };
        for face in convex.faces() {
            let first = face.first_vertex_or_edge as usize;
            let run = first..first + face.num_vertices_or_edges as usize;
            hull.merged_face(
                &convex.vertices_adj_to_face()[run],
                from_vector(face.normal),
            );
        }
        hull
    };
    Some(local.posed(frame))
}

/// A borrowed triangle shape and its frame in the view.
#[derive(Clone, Copy)]
pub(crate) enum Grid<'w> {
    Mesh(&'w TriMesh),
    Height(&'w HeightField),
}

#[derive(Clone, Copy)]
pub(crate) struct Triangles<'w> {
    pub(crate) grid: Grid<'w>,
    pub(crate) frame: Frame,
}

impl Triangles<'_> {
    /// The box around the grid, from its stored local box: no triangle is read.
    pub(crate) fn bounds(&self) -> ([f32; 3], [f32; 3]) {
        let local = match self.grid {
            Grid::Mesh(mesh) => mesh.local_aabb(),
            Grid::Height(field) => *field.root_aabb(),
        };
        self.frame
            .outer_box(from_vector(local.mins), from_vector(local.maxs))
    }

    /// Calls `visit` with the view-space corners, in winding order, of every triangle that may
    /// reach into `min..max`, and of some that do not.
    pub(crate) fn gather(
        &self,
        min: [f32; 3],
        max: [f32; 3],
        mut visit: impl FnMut([[f32; 3]; 3]),
    ) {
        let (low, high) = self.frame.local_box(min, max);
        let aabb = Aabb::new(to_vector(low), to_vector(high));
        let mut posed = |corners: [[f32; 3]; 3]| {
            #[cfg(test)]
            visited::add();
            visit(corners.map(|c| self.frame.point(c)));
        };
        match self.grid {
            Grid::Mesh(mesh) => {
                for id in mesh.bvh().intersect_aabb(&aabb) {
                    let t = mesh.triangle(id);
                    posed([t.a, t.b, t.c].map(from_vector));
                }
            }
            Grid::Height(field) => {
                // `triangles_at` computes a shared vertex one way, so neighbours meet bit for bit;
                // `map_elements_in_local_aabb` does not.
                let (rows, cols) = field.unclamped_elements_range_in_local_aabb(&aabb);
                let clamp = |range: Range<isize>, len: usize| {
                    range.start.max(0) as usize..range.end.clamp(0, len as isize) as usize
                };
                for i in clamp(rows, field.nrows()) {
                    for j in clamp(cols.clone(), field.ncols()) {
                        let (first, second) = field.triangles_at(i, j);
                        for t in [first, second].into_iter().flatten() {
                            let corners = [t.a, t.b, t.c].map(from_vector);
                            // The range above is in `x` and `z` only; a mesh's tree culls by
                            // height too, and so does this, against the same loosened box.
                            if corners.iter().all(|c| c[1] < low[1])
                                || corners.iter().all(|c| c[1] > high[1])
                            {
                                continue;
                            }
                            posed(corners);
                        }
                    }
                }
            }
        }
    }
}

/// The triangles gathered on this thread, for the bounded-work tests.
#[cfg(test)]
pub(crate) mod visited {
    use std::cell::Cell;

    thread_local!(static COUNT: Cell<usize> = const { Cell::new(0) });

    pub(super) fn add() {
        COUNT.set(COUNT.get() + 1);
    }

    /// The count since the last call, which resets it.
    pub(crate) fn take() -> usize {
        COUNT.replace(0)
    }
}

#[cfg(test)]
#[path = "merged_face_tests.rs"]
mod merged_face_tests;
