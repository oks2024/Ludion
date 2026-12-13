//! The probes of a [`SolidView`]. Each walks hull faces and triangles, never a collider-level
//! cast, and nothing it returns depends on the order the parts were visited in.

use std::collections::BTreeSet;

use ludion_core::math::{atan2, cos, sin_cos, sqrt};
use rapier3d::prelude::Vector;

use super::geometry::{Grid, Hull, add, cross, dot, margin, scale, sub, unit};
use super::{FIT_SLACK, Shape, SliceSegment, SolidFloor, SolidView};
use crate::motor::capsule_grid::{segment_segment, segment_triangle_closest};
use crate::world::{from_vector, to_vector};

/// The least horizontal part a side's normal has, and the least vertical part a floor's.
const HORIZONTAL_EPS: f32 = 1e-6;
const UP_EPS: f32 = 1e-4;

/// The largest drop a floor is looked for through.
const MAX_DROP: f32 = 1e7;

fn finite(values: &[f32]) -> bool {
    values.iter().all(|v| v.is_finite())
}

/// Where the edge from `below` to `above` meets a plane, given each end's signed distance. Always
/// taken from the lower end, so two faces sharing an edge get the same bits.
fn cut(below: [f32; 3], above: [f32; 3], d_below: f32, d_above: f32) -> [f32; 3] {
    let t = d_below / (d_below - d_above);
    add(below, scale(sub(above, below), t))
}

/// The segment in which the plane `distance == 0` crosses the convex `ring`.
fn cross_section(
    mut ring: impl Iterator<Item = [f32; 3]>,
    distance: impl Fn([f32; 3]) -> f32,
) -> Option<[[f32; 3]; 2]> {
    let first = ring.next()?;
    let first = (first, distance(first));
    let (mut a, mut da) = first;
    let mut ends = [[0.0; 3]; 2];
    let mut found = 0;
    loop {
        // The edge back to the first corner comes last.
        let next = ring.next().map(|b| (b, distance(b)));
        let (b, db) = next.unwrap_or(first);
        if (da >= 0.0) != (db >= 0.0) && found < 2 {
            ends[found] = if da >= 0.0 {
                cut(b, a, db, da)
            } else {
                cut(a, b, da, db)
            };
            found += 1;
        }
        if next.is_none() {
            break;
        }
        (a, da) = (b, db);
    }
    (found == 2).then_some(ends)
}

/// The side segment of a cut at `height` through a surface of unit normal `normal`.
fn side(
    ends: [[f32; 3]; 2],
    mut normal: [f32; 3],
    axis: Option<([f32; 3], [f32; 3], f32)>,
    round: bool,
) -> Option<SliceSegment> {
    let flat = |n: [f32; 3]| sqrt(n[0] * n[0] + n[2] * n[2]);
    let [p, q] = ends;
    if flat(normal) <= HORIZONTAL_EPS || (p[0] == q[0] && p[2] == q[2]) {
        return None;
    }
    if let Some((a, b, _)) = axis {
        let middle = scale(add(p, q), 0.5);
        let along = sub(b, a);
        let squared = dot(along, along);
        let t = if squared > 0.0 {
            (dot(sub(middle, a), along) / squared).clamp(0.0, 1.0)
        } else {
            0.0
        };
        if let Some(truth) = unit(sub(middle, add(a, scale(along, t))))
            && flat(truth) > HORIZONTAL_EPS
        {
            normal = truth;
        }
    }
    let horizontal = flat(normal);
    let outward = [normal[0] / horizontal, normal[2] / horizontal];
    let (mut a, mut b) = ([p[0], p[2]], [q[0], q[2]]);
    // Looking along `-outward`, the right hand is `(outward.z, -outward.x)`.
    if (b[0] - a[0]) * outward[1] - (b[1] - a[1]) * outward[0] < 0.0 {
        std::mem::swap(&mut a, &mut b);
    }
    Some(SliceSegment {
        a,
        b,
        outward,
        tilt_deg: atan2(normal[1], horizontal).to_degrees(),
        round,
    })
}

fn pair_cmp(a: [f32; 2], b: [f32; 2]) -> std::cmp::Ordering {
    a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1]))
}

/// Whether the segment `a..b` has a point in the closed box `min..max`.
fn meets_box(a: [f32; 2], b: [f32; 2], min: [f32; 2], max: [f32; 2]) -> bool {
    let (mut enter, mut leave) = (0.0f32, 1.0f32);
    for k in 0..2 {
        let d = b[k] - a[k];
        if d == 0.0 {
            if a[k] < min[k] || a[k] > max[k] {
                return false;
            }
            continue;
        }
        let (p, q) = ((min[k] - a[k]) / d, (max[k] - a[k]) / d);
        enter = enter.max(p.min(q));
        leave = leave.min(p.max(q));
    }
    enter <= leave
}

/// The height of triangle `t` over `point` in xz, if it covers it; an edge counts as covered, by
/// both triangles that share it.
fn height_over(t: [[f32; 3]; 3], point: [f32; 3]) -> Option<f32> {
    let [a, b, c] = t.map(|v| [v[0] - point[0], v[2] - point[2]]);
    let edge = |p: [f32; 2], q: [f32; 2]| p[0] * q[1] - p[1] * q[0];
    let w = [edge(b, c), edge(c, a), edge(a, b)];
    let sum = w[0] + w[1] + w[2];
    let covered = w.iter().all(|&v| v >= 0.0) || w.iter().all(|&v| v <= 0.0);
    (covered && sum != 0.0)
        .then(|| t[0][1] + (w[1] * (t[1][1] - t[0][1]) + w[2] * (t[2][1] - t[0][1])) / sum)
}

/// The distance from the segment `p0..p1` to triangle `t`, measured from its first corner.
fn triangle_distance(t: [[f32; 3]; 3], p0: [f32; 3], p1: [f32; 3]) -> f32 {
    let shift = |v: [f32; 3]| to_vector(sub(v, t[0]));
    let (on_segment, on_triangle) =
        segment_triangle_closest(Vector::ZERO, shift(t[1]), shift(t[2]), shift(p0), shift(p1));
    let gap = from_vector(on_segment - on_triangle);
    sqrt(dot(gap, gap))
}

/// Whether the hull is nearer than `limit` to the segment `p0..p1`.
fn hull_within(hull: &Hull, p0: [f32; 3], p1: [f32; 3], limit: f32) -> bool {
    if let Some((a, b, radius)) = hull.axis {
        let origin = a;
        let shift = |v: [f32; 3]| to_vector(sub(v, origin));
        let (mine, theirs) = segment_segment(shift(p0), shift(p1), shift(a), shift(b));
        let gap = from_vector(mine - theirs);
        return sqrt(dot(gap, gap)) - radius < limit;
    }
    let (mut enter, mut leave) = (0.0f32, 1.0f32);
    let inside = hull.faces.iter().all(|face| {
        let d0 = dot(face.normal, p0) - face.offset;
        let d1 = dot(face.normal, p1) - face.offset;
        if d0 > 0.0 && d1 > 0.0 {
            return false;
        }
        if d0 > 0.0 {
            enter = enter.max(d0 / (d0 - d1));
        } else if d1 > 0.0 {
            leave = leave.min(d0 / (d0 - d1));
        }
        enter <= leave
    });
    if inside {
        return 0.0 < limit;
    }
    hull.faces
        .iter()
        .flat_map(|face| hull.fan(face))
        .any(|t| triangle_distance(t, p0, p1) < limit)
}

/// The part of the rectangle `0..length` by `low..high` strictly inside the hull, projected on y.
/// Points of the rectangle are `(s, y)`, `s` running from `from` along the unit `u`.
fn hull_blocked(
    hull: &Hull,
    from: [f32; 2],
    u: [f32; 2],
    length: f32,
    [low, high]: [f32; 2],
) -> Option<[f32; 2]> {
    let mut polygon = vec![[0.0, low], [length, low], [length, high], [0.0, high]];
    let mut clipped = Vec::new();
    for face in &hull.faces {
        let n = face.normal;
        let per_s = n[0] * u[0] + n[2] * u[1];
        let constant = n[0] * from[0] + n[2] * from[1] - face.offset;
        let depth = |p: [f32; 2]| per_s * p[0] + n[1] * p[1] + constant;
        clipped.clear();
        for (k, &p) in polygon.iter().enumerate() {
            let q = polygon[(k + 1) % polygon.len()];
            let (dp, dq) = (depth(p), depth(q));
            if dp < 0.0 {
                clipped.push(p);
            }
            if (dp < 0.0) != (dq < 0.0) {
                let t = dp / (dp - dq);
                clipped.push([p[0] + (q[0] - p[0]) * t, p[1] + (q[1] - p[1]) * t]);
            }
        }
        std::mem::swap(&mut polygon, &mut clipped);
        if polygon.is_empty() {
            return None;
        }
    }
    let start = [f32::INFINITY, f32::NEG_INFINITY];
    Some(
        polygon
            .iter()
            .fold(start, |[l, h], p| [l.min(p[1]), h.max(p[1])]),
    )
}

/// The lowest and highest `y` of the convex polygon `ring` cut to the closed box `min..max`.
fn clipped_heights(ring: &[[f32; 3]], min: [f32; 3], max: [f32; 3]) -> Option<[f32; 2]> {
    let spread = |points: &[[f32; 3]]| {
        let start = [f32::INFINITY, f32::NEG_INFINITY];
        points
            .iter()
            .fold(start, |[l, h], p| [l.min(p[1]), h.max(p[1])])
    };
    // Most floor triangles lie whole inside the box, and cutting one would give it back.
    let inside = |p: &[f32; 3]| (0..3).all(|k| p[k] >= min[k] && p[k] <= max[k]);
    if ring.iter().all(inside) {
        return Some(spread(ring));
    }
    let mut polygon = ring.to_vec();
    let mut clipped = Vec::new();
    for (axis, sign, bound) in (0..3).flat_map(|k| [(k, 1.0f32, min[k]), (k, -1.0, max[k])]) {
        let kept = |v: [f32; 3]| sign * (v[axis] - bound);
        clipped.clear();
        for (k, &p) in polygon.iter().enumerate() {
            let q = polygon[(k + 1) % polygon.len()];
            let (dp, dq) = (kept(p), kept(q));
            if dp >= 0.0 {
                clipped.push(p);
            }
            if (dp >= 0.0) != (dq >= 0.0) {
                let mut on = cut(p, q, dp, dq);
                on[axis] = bound;
                clipped.push(on);
            }
        }
        std::mem::swap(&mut polygon, &mut clipped);
        if polygon.is_empty() {
            return None;
        }
    }
    Some(spread(&polygon))
}

/// How far past a slope limit a face still counts as a side, against rounding, in degrees.
const TILT_SLACK: f32 = 0.01;

/// Adds the cells of side `cell` that the xz shadow of the convex polygon `ring` comes within
/// `pad` of, one row of `z` after another.
fn cells_of(ring: &[[f32; 3]], cell: f32, pad: f32, out: &mut BTreeSet<[i32; 2]>) {
    let index = |v: f32| (v / cell).floor() as i32;
    let (low, high) = ring
        .iter()
        .fold((f32::INFINITY, f32::NEG_INFINITY), |(l, h), v| {
            (l.min(v[2]), h.max(v[2]))
        });
    for row in index(low - pad)..=index(high + pad) {
        let strip = [row as f32 * cell - pad, (row + 1) as f32 * cell + pad];
        let (mut min, mut max) = (f32::INFINITY, f32::NEG_INFINITY);
        for (k, &p) in ring.iter().enumerate() {
            let q = ring[(k + 1) % ring.len()];
            let d = q[2] - p[2];
            let (mut enter, mut leave) = (0.0f32, 1.0f32);
            if d == 0.0 {
                if p[2] < strip[0] || p[2] > strip[1] {
                    continue;
                }
            } else {
                let (a, b) = ((strip[0] - p[2]) / d, (strip[1] - p[2]) / d);
                enter = enter.max(a.min(b));
                leave = leave.min(a.max(b));
            }
            if enter > leave {
                continue;
            }
            for t in [enter, leave] {
                let x = p[0] + (q[0] - p[0]) * t;
                (min, max) = (min.min(x), max.max(x));
            }
        }
        if min <= max {
            out.extend((index(min - pad)..=index(max + pad)).map(|column| [column, row]));
        }
    }
}

/// Sorts `intervals` and joins those that overlap or touch.
fn merge(intervals: &mut Vec<[f32; 2]>) {
    intervals.sort_by(|a, b| pair_cmp(*a, *b));
    let mut merged = 0;
    for i in 0..intervals.len() {
        let next = intervals[i];
        if merged > 0 && next[0] <= intervals[merged - 1][1] {
            intervals[merged - 1][1] = intervals[merged - 1][1].max(next[1]);
        } else {
            intervals[merged] = next;
            merged += 1;
        }
    }
    intervals.truncate(merged);
}

/// The heights of the segment `p..q`, in `(s, y)`, within `0..length` by `low..high`.
fn clip_segment(p: [f32; 2], q: [f32; 2], length: f32, [low, high]: [f32; 2]) -> Option<[f32; 2]> {
    let d = [q[0] - p[0], q[1] - p[1]];
    let (mut enter, mut leave) = (0.0f32, 1.0f32);
    for (axis, min, max) in [(0, 0.0, length), (1, low, high)] {
        if d[axis] == 0.0 {
            if p[axis] < min || p[axis] > max {
                return None;
            }
            continue;
        }
        let (a, b) = ((min - p[axis]) / d[axis], (max - p[axis]) / d[axis]);
        enter = enter.max(a.min(b));
        leave = leave.min(a.max(b));
    }
    if enter > leave {
        return None;
    }
    let (y0, y1) = (p[1] + d[1] * enter, p[1] + d[1] * leave);
    Some([y0.min(y1).max(low), y0.max(y1).min(high)])
}

impl SolidView<'_> {
    /// The sides of solid `solid` (an index into [`solids`](Self::solids)) at `height`: `out` is
    /// replaced by the segments in which the plane `y = height` cuts its faces and triangles, each
    /// that has a point in the closed xz box `min..max`, whole, sorted by `(a, b, outward)`.
    /// Horizontal faces give nothing, and neither does a non-finite `height` or a `NaN` bound.
    /// Parts of a compound that overlap each keep their own outline.
    ///
    /// # Panics
    /// If `solid` is not an index of [`solids`](Self::solids).
    ///
    /// # Example
    /// ```
    /// use ludion_core::time::TickRate;
    /// use ludion_physics::PhysicsWorld;
    ///
    /// let world = PhysicsWorld::new(TickRate::DEFAULT);
    /// let view = world.solid_view([0.0; 3], &[]).unwrap();
    /// let mut sides = Vec::new();
    /// for solid in 0..view.solids().len() {
    ///     view.slice(solid, 1.0, [-5.0; 2], [5.0; 2], &mut sides);
    /// }
    /// assert!(sides.is_empty());
    /// ```
    pub fn slice(
        &self,
        solid: usize,
        height: f32,
        min: [f32; 2],
        max: [f32; 2],
        out: &mut Vec<SliceSegment>,
    ) {
        out.clear();
        let parts = self.parts_of(solid);
        if !height.is_finite() || min.iter().chain(&max).any(|v| v.is_nan()) {
            return;
        }
        let low = [min[0], height, min[1]];
        let high = [max[0], height, max[1]];
        let mut keep = |segment: Option<SliceSegment>| {
            if let Some(segment) = segment
                && meets_box(segment.a, segment.b, min, max)
            {
                out.push(segment);
            }
        };
        let above = |v: [f32; 3]| v[1] - height;
        for part in parts {
            let Some((low, high)) = part.clip(low, high) else {
                continue;
            };
            match &part.shape {
                Shape::Hull(hull) => {
                    for face in &hull.faces {
                        if let Some(ends) = cross_section(hull.ring(face), above) {
                            keep(side(ends, face.normal, hull.axis, face.round));
                        }
                    }
                }
                Shape::Triangles(triangles) => triangles.gather(low, high, |t| {
                    if let Some(ends) = cross_section(t.into_iter(), above)
                        && let Some(normal) = unit(cross(sub(t[1], t[0]), sub(t[2], t[0])))
                    {
                        keep(side(ends, normal, None, false));
                    }
                }),
            }
        }
        out.sort_by(|p, q| {
            pair_cmp(p.a, q.a)
                .then(pair_cmp(p.b, q.b))
                .then(pair_cmp(p.outward, q.outward))
                .then(p.tilt_deg.total_cmp(&q.tilt_deg))
                .then(p.round.cmp(&q.round))
        });
    }

    /// The square cells of side `cell`, on the view's multiples of it, that a face of solid
    /// `solid` no flatter than `max_tilt_deg` from vertical can meet, ascending: where a
    /// [`slice`](Self::slice) can give such a side. A cell too many is possible, never one too
    /// few: faces are widened by the view's culling margin, and a ball or capsule counts its
    /// whole box. `None` for a heightfield, which its own samples bound. Flat triangles cost no
    /// cell, however large.
    ///
    /// # Panics
    /// If `solid` is not an index of [`solids`](Self::solids).
    ///
    /// # Example
    /// ```
    /// use ludion_core::time::TickRate;
    /// use ludion_physics::PhysicsWorld;
    ///
    /// let world = PhysicsWorld::new(TickRate::DEFAULT);
    /// let view = world.solid_view([0.0; 3], &[]).unwrap();
    /// for solid in 0..view.solids().len() {
    ///     assert!(view.side_cells(solid, 16.0, 30.0).is_some());
    /// }
    /// ```
    pub fn side_cells(&self, solid: usize, cell: f32, max_tilt_deg: f32) -> Option<Vec<[i32; 2]>> {
        // A unit normal's vertical part is the sine of the face's tilt.
        let limit = (max_tilt_deg + TILT_SLACK).clamp(0.0, 90.0);
        let flattest = sin_cos(limit.to_radians()).0;
        let steep = |normal: [f32; 3]| normal[1].abs() <= flattest;
        let mut cells = BTreeSet::new();
        for part in self.parts_of(solid) {
            // A slice may be taken in a view about another origin, where rounding puts a face
            // within a few bits of a cell's border on the other side of it: list both cells.
            let pad = margin(part.min, part.max);
            match &part.shape {
                Shape::Hull(hull) if hull.axis.is_some() => {
                    let ([x0, _, z0], [x1, _, z1]) = (part.min, part.max);
                    let ring = [[x0, 0.0, z0], [x1, 0.0, z0], [x1, 0.0, z1], [x0, 0.0, z1]];
                    cells_of(&ring, cell, pad, &mut cells);
                }
                Shape::Hull(hull) => {
                    for face in hull.faces.iter().filter(|f| steep(f.normal)) {
                        let ring: Vec<[f32; 3]> = hull.ring(face).collect();
                        cells_of(&ring, cell, pad, &mut cells);
                    }
                }
                Shape::Triangles(triangles) => match triangles.grid {
                    Grid::Height(_) => return None,
                    Grid::Mesh(mesh) => {
                        for t in mesh.triangles() {
                            let t = [t.a, t.b, t.c].map(|c| triangles.frame.point(from_vector(c)));
                            if unit(cross(sub(t[1], t[0]), sub(t[2], t[0]))).is_some_and(steep) {
                                cells_of(&t, cell, pad, &mut cells);
                            }
                        }
                    }
                },
            }
        }
        Some(cells.into_iter().collect())
    }

    /// The highest surface under `point`, at or below its `y` and no more than `max_drop` down: an
    /// upward face of a hull, or either side of a mesh or heightfield triangle, the normal turned
    /// up. Equal heights go to the more upright normal, then by the normal's value, and only then
    /// to the lower entity, so that the floor found does not depend on the order of entities. A point inside a
    /// hull gets no floor from that hull. `None` for a non-finite `point` or a negative `max_drop`;
    /// a drop past 10 000 km is cut there.
    ///
    /// # Example
    /// ```
    /// use ludion_core::time::TickRate;
    /// use ludion_physics::PhysicsWorld;
    ///
    /// let world = PhysicsWorld::new(TickRate::DEFAULT);
    /// let view = world.solid_view([0.0; 3], &[]).unwrap();
    /// assert_eq!(view.floor_below([0.0, 2.0, 0.0], 5.0), None);
    /// ```
    pub fn floor_below(&self, point: [f32; 3], max_drop: f32) -> Option<SolidFloor> {
        if !finite(&point) || max_drop.is_nan() || max_drop < 0.0 {
            return None;
        }
        let bottom = point[1] - max_drop.min(MAX_DROP);
        let low = [point[0], bottom, point[2]];
        let mut best: Option<SolidFloor> = None;
        let mut consider = |solid: usize, triangle: [[f32; 3]; 3], normal: [f32; 3]| {
            let Some(y) = height_over(triangle, point) else {
                return;
            };
            if y > point[1] || y < bottom {
                return;
            }
            let entity = self.solids[solid].entity;
            let better = best.is_none_or(|held| {
                y.total_cmp(&held.y)
                    .then(normal[1].total_cmp(&held.normal[1]))
                    .then_with(|| crate::world::cmp_triple(&held.normal, &normal))
                    .then(held.entity.cmp(&entity))
                    .is_gt()
            });
            if better {
                best = Some(SolidFloor { entity, y, normal });
            }
        };
        self.near(low, point, |part, low, high| match &part.shape {
            Shape::Hull(hull) => {
                for face in hull.faces.iter().filter(|f| f.normal[1] > UP_EPS) {
                    for t in hull.fan(face) {
                        consider(part.solid, t, face.normal);
                    }
                }
            }
            Shape::Triangles(triangles) => triangles.gather(low, high, |t| {
                if let Some(mut normal) = unit(cross(sub(t[1], t[0]), sub(t[2], t[0]))) {
                    if normal[1] < 0.0 {
                        normal = scale(normal, -1.0);
                    }
                    if normal[1] > UP_EPS {
                        consider(part.solid, t, normal);
                    }
                }
            }),
        });
        best
    }

    /// The heights at which something can be stood on inside the closed box `min..max`: `out` is
    /// replaced by the sorted, disjoint `[low, high]` intervals of `y` that the floor surfaces
    /// cover once cut to the box, a level floor giving an interval of no thickness. A floor surface
    /// is one [`floor_below`](Self::floor_below) accepts that is no steeper than `max_slope_deg`
    /// from level. A surface buried inside another solid counts too, so this bounds where floors
    /// can be and does not promise one. Nothing for a `NaN` argument or an empty box.
    ///
    /// # Example
    /// ```
    /// use ludion_core::time::TickRate;
    /// use ludion_physics::PhysicsWorld;
    ///
    /// let world = PhysicsWorld::new(TickRate::DEFAULT);
    /// let view = world.solid_view([0.0; 3], &[]).unwrap();
    /// let mut floors = Vec::new();
    /// view.floor_heights([-8.0; 3], [8.0; 3], 45.0, &mut floors);
    /// assert!(floors.is_empty());
    /// ```
    pub fn floor_heights(
        &self,
        min: [f32; 3],
        max: [f32; 3],
        max_slope_deg: f32,
        out: &mut Vec<[f32; 2]>,
    ) {
        out.clear();
        if max_slope_deg.is_nan() || !(0..3).all(|k| min[k] <= max[k]) {
            return;
        }
        let steepest = cos(max_slope_deg.clamp(0.0, 90.0).to_radians()).max(UP_EPS);
        self.near(min, max, |part, low, high| match &part.shape {
            Shape::Hull(hull) => {
                for face in hull.faces.iter().filter(|f| f.normal[1] >= steepest) {
                    let ring: Vec<[f32; 3]> = hull.ring(face).collect();
                    out.extend(clipped_heights(&ring, min, max));
                }
            }
            Shape::Triangles(triangles) => triangles.gather(low, high, |t| {
                if let Some(normal) = unit(cross(sub(t[1], t[0]), sub(t[2], t[0])))
                    && normal[1].abs() >= steepest
                {
                    out.extend(clipped_heights(&t, min, max));
                }
            }),
        });
        merge(out);
    }

    /// Whether an upright capsule of `radius` and `height`, its lowest point at `feet`, touches no
    /// solid by more than [`FIT_SLACK`]; a `height` under `2 * radius` is a ball. A mesh is its
    /// triangles only, so a body wholly inside a closed one fits. `false` for a non-finite argument
    /// or a `radius` not above zero.
    ///
    /// # Example
    /// ```
    /// use ludion_core::time::TickRate;
    /// use ludion_physics::PhysicsWorld;
    ///
    /// let world = PhysicsWorld::new(TickRate::DEFAULT);
    /// let view = world.solid_view([0.0; 3], &[]).unwrap();
    /// assert!(view.body_fits([0.0; 3], 0.4, 1.8));
    /// ```
    pub fn body_fits(&self, feet: [f32; 3], radius: f32, height: f32) -> bool {
        if !finite(&feet) || !radius.is_finite() || !height.is_finite() || radius <= 0.0 {
            return false;
        }
        let top = (height - radius).max(radius);
        let p0 = add(feet, [0.0, radius, 0.0]);
        let p1 = add(feet, [0.0, top, 0.0]);
        let low = [feet[0] - radius, feet[1], feet[2] - radius];
        let high = [feet[0] + radius, p1[1] + radius, feet[2] + radius];
        let limit = radius - FIT_SLACK;
        let mut fits = true;
        self.near(low, high, |part, low, high| {
            if !fits {
                return;
            }
            match &part.shape {
                Shape::Hull(hull) => fits = !hull_within(hull, p0, p1, limit),
                Shape::Triangles(triangles) => triangles.gather(low, high, |t| {
                    fits = fits && triangle_distance(t, p0, p1) >= limit;
                }),
            }
        });
        fits
    }

    /// Which heights of the vertical rectangle over the xz segment `from..to`, between `low` and
    /// `high`, are blocked: `out` is replaced by the sorted, disjoint `[bottom, top]` intervals that
    /// some solid's cut covers anywhere along the segment; the openings are what is left. A
    /// rectangle that only grazes a face is clear, and a mesh is its triangles only, so one wholly
    /// inside a closed mesh is clear. An empty or non-finite rectangle gives nothing.
    ///
    /// # Example
    /// ```
    /// use ludion_core::time::TickRate;
    /// use ludion_physics::PhysicsWorld;
    ///
    /// let world = PhysicsWorld::new(TickRate::DEFAULT);
    /// let view = world.solid_view([0.0; 3], &[]).unwrap();
    /// let mut blocked = Vec::new();
    /// view.blocked_heights([0.0, -1.0], [0.0, 1.0], 0.0, 3.0, &mut blocked);
    /// assert!(blocked.is_empty());
    /// ```
    pub fn blocked_heights(
        &self,
        from: [f32; 2],
        to: [f32; 2],
        low: f32,
        high: f32,
        out: &mut Vec<[f32; 2]>,
    ) {
        out.clear();
        let d = [to[0] - from[0], to[1] - from[1]];
        let length = sqrt(d[0] * d[0] + d[1] * d[1]);
        if !finite(&[from[0], from[1], low, high, length]) || length <= 0.0 || high <= low {
            return;
        }
        let u = [d[0] / length, d[1] / length];
        let min = [from[0].min(to[0]), low, from[1].min(to[1])];
        let max = [from[0].max(to[0]), high, from[1].max(to[1])];
        let heights = [low, high];
        // Signed distance to the vertical plane through the segment.
        let across = |v: [f32; 3]| (v[0] - from[0]) * u[1] - (v[2] - from[1]) * u[0];
        let along = |v: [f32; 3]| [(v[0] - from[0]) * u[0] + (v[2] - from[1]) * u[1], v[1]];
        self.near(min, max, |part, low, high| match &part.shape {
            Shape::Hull(hull) => out.extend(hull_blocked(hull, from, u, length, heights)),
            Shape::Triangles(triangles) => triangles.gather(low, high, |t| {
                if let Some([p, q]) = cross_section(t.into_iter(), across) {
                    out.extend(clip_segment(along(p), along(q), length, heights));
                }
            }),
        });
        merge(out);
        out.retain(|[bottom, top]| top > bottom);
    }
}
