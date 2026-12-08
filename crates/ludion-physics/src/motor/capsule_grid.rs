//! Exact capsule (or ball) versus heightfield contact and cast for the motor's queries, in the
//! heightfield's own frame: parry answers this pair with GJK/EPA per triangle, which is most of what
//! a motor costs on terrain. The triangles are parry's own, each answered relative to its first
//! vertex so that precision does not fall with the distance from the grid's centre. A segment under
//! a triangle's face is pushed out along the face's upward normal, never through.

use ludion_core::math::sqrt;
use rapier3d::parry::bounding_volume::{Aabb, BoundingVolume};
use rapier3d::parry::shape::{HeightField, Triangle};
use rapier3d::prelude::Vector;

use crate::motor::capsule_box::{
    CAST_ACCEPT, CAST_ITERATIONS, CAST_TOLERANCE, LocalContact, LocalHit, SEPARATED,
};
use crate::motor::query_stats::{QueryKind, count};

/// The swept cells past which a cast is left to parry, which walks the grid along the path instead
/// of visiting the whole swept box.
const MAX_CAST_CELLS: isize = 256;

/// The squared length under which an edge or a triangle normal has no direction.
const DEGENERATE: f32 = 1e-12;

/// What a culling bound must clear its threshold by: it absorbs the rounding between the bound and
/// the triangle's own answer, so a skip never drops a triangle that would win.
const CULL_SLACK: f32 = 1e-5;

/// What [`cast`] answers: the earliest hit, or that the sweep covers too many cells.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum GridCast {
    Hit(Option<LocalHit>),
    Wide,
}

/// The closest points of segments `p1..q1` and `p2..q2`, the first on the first.
fn segment_segment(p1: Vector, q1: Vector, p2: Vector, q2: Vector) -> (Vector, Vector) {
    let (d1, d2, r) = (q1 - p1, q2 - p2, p1 - p2);
    let (a, e, f) = (d1.dot(d1), d2.dot(d2), d2.dot(r));
    let (s, t) = if a <= DEGENERATE {
        let t = if e <= DEGENERATE {
            0.0
        } else {
            (f / e).clamp(0.0, 1.0)
        };
        (0.0, t)
    } else {
        let c = d1.dot(r);
        if e <= DEGENERATE {
            ((-c / a).clamp(0.0, 1.0), 0.0)
        } else {
            let b = d1.dot(d2);
            let denom = a * e - b * b;
            let s = if denom > 0.0 {
                ((b * f - c * e) / denom).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let t = (b * s + f) / e;
            if t < 0.0 {
                ((-c / a).clamp(0.0, 1.0), 0.0)
            } else if t > 1.0 {
                (((b - c) / a).clamp(0.0, 1.0), 1.0)
            } else {
                (s, t)
            }
        }
    };
    (p1 + d1 * s, p2 + d2 * t)
}

/// The point of triangle `abc` closest to `p`. Over the face it is the projection along the normal,
/// so the gap of an axis-aligned triangle is exactly along its axis.
fn closest_on_triangle(p: Vector, a: Vector, b: Vector, c: Vector) -> Vector {
    let (ab, ac, ap) = (b - a, c - a, p - a);
    let (d1, d2) = (ab.dot(ap), ac.dot(ap));
    if d1 <= 0.0 && d2 <= 0.0 {
        return a;
    }
    let bp = p - b;
    let (d3, d4) = (ab.dot(bp), ac.dot(bp));
    if d3 >= 0.0 && d4 <= d3 {
        return b;
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        return a + ab * (d1 / (d1 - d3));
    }
    let cp = p - c;
    let (d5, d6) = (ab.dot(cp), ac.dot(cp));
    if d6 >= 0.0 && d5 <= d6 {
        return c;
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        return a + ac * (d2 / (d2 - d6));
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && d4 - d3 >= 0.0 && d5 - d6 >= 0.0 {
        return b + (c - b) * ((d4 - d3) / ((d4 - d3) + (d5 - d6)));
    }
    let n = ab.cross(ac);
    p - n * (n.dot(ap) / n.dot(n))
}

/// The closest points of segment `p0..p1` and triangle `abc`: on the segment, then on the triangle.
fn segment_triangle_closest(
    a: Vector,
    b: Vector,
    c: Vector,
    p0: Vector,
    p1: Vector,
) -> (Vector, Vector) {
    let n = (b - a).cross(c - a);
    let flat = n.dot(n) <= DEGENERATE;
    if !flat {
        let (d0, d1) = (n.dot(p0 - a), n.dot(p1 - a));
        if d0 * d1 <= 0.0 && d0 != d1 {
            let q = p0 + (p1 - p0) * (d0 / (d0 - d1));
            let inside = |from: Vector, to: Vector| n.dot((to - from).cross(q - from)) >= 0.0;
            if inside(a, b) && inside(b, c) && inside(c, a) {
                return (q, q);
            }
        }
    }
    let mut best = (f32::INFINITY, p0, a);
    let mut consider = |on_segment: Vector, on_triangle: Vector| {
        let gap = on_segment - on_triangle;
        let squared = gap.dot(gap);
        if squared < best.0 {
            best = (squared, on_segment, on_triangle);
        }
    };
    let ball = p0 == p1;
    if !flat {
        consider(p0, closest_on_triangle(p0, a, b, c));
        if !ball {
            consider(p1, closest_on_triangle(p1, a, b, c));
        }
    }
    if flat || !ball {
        for (from, to) in [(a, b), (b, c), (c, a)] {
            let (on_segment, on_edge) = segment_segment(p0, p1, from, to);
            consider(on_segment, on_edge);
        }
    }
    (best.1, best.2)
}

/// The normal of `abc` signed upward, so that out of the ground is always up; not unit, as its
/// sign alone says which side of the face a point is on.
fn up_cross(a: Vector, b: Vector, c: Vector) -> Vector {
    let n = (b - a).cross(c - a);
    if n.y < 0.0 { -n } else { n }
}

/// `v` at unit length, or `None` when it has no direction.
fn unit(v: Vector) -> Option<Vector> {
    let squared = v.dot(v);
    (squared > DEGENERATE).then(|| v / sqrt(squared))
}

/// Which side of the footprint edge `from..to` the point `p` lies on, in the xz plane.
fn side(from: Vector, to: Vector, p: Vector) -> f32 {
    (to.x - from.x) * (p.z - from.z) - (to.z - from.z) * (p.x - from.x)
}

/// A lower bound on the horizontal distance from the hull of `points` to `abc`'s xz footprint: the
/// largest, over its edges, of the least distance of the points outside that edge. It is over 0 only
/// when every point is strictly outside one edge by [`buried`]'s own [`side`] and area sign, so
/// `buried` is then `None`.
fn footprint_gap(a: Vector, b: Vector, c: Vector, points: &[Vector]) -> f32 {
    let area = side(a, b, c);
    if area == 0.0 {
        return 0.0;
    }
    let mut gap = 0.0f32;
    for (from, to) in [(a, b), (b, c), (c, a)] {
        let innermost = points.iter().fold(f32::NEG_INFINITY, |most, &p| {
            most.max(side(from, to, p) * area.signum())
        });
        let (x, z) = (to.x - from.x, to.z - from.z);
        let squared = x * x + z * z;
        if innermost < 0.0 && squared > DEGENERATE {
            gap = gap.max(-innermost / sqrt(squared));
        }
    }
    gap
}

/// The least signed height of `points` over the plane through `a` with unit up normal `n`.
fn plane_gap(a: Vector, n: Vector, points: &[Vector]) -> f32 {
    points
        .iter()
        .fold(f32::INFINITY, |least, &p| least.min((p - a).dot(n)))
}

/// Whether the capsule's contact with `triangle` is certainly over `threshold`. One that may bury
/// it is never certain: a burial's depth is under any distance bound.
fn contact_beyond(
    triangle: &Triangle,
    p0: Vector,
    p1: Vector,
    radius: f32,
    threshold: f32,
) -> bool {
    let origin = triangle.a;
    let (a, b, c) = (Vector::ZERO, triangle.b - origin, triangle.c - origin);
    let points = [p0 - origin, p1 - origin];
    let footprint = footprint_gap(a, b, c, &points);
    let plane = unit(up_cross(a, b, c)).map_or(0.0, |n| plane_gap(a, n, &points));
    if footprint == 0.0 && plane <= CULL_SLACK {
        return false;
    }
    let bound = if plane > 0.0 {
        footprint.max(plane)
    } else {
        footprint
    };
    bound - radius > threshold + CULL_SLACK
}

/// Whether the capsule moving along unit `dir` certainly stays too far from `triangle` to hit it
/// within `limit`.
fn cast_beyond(
    triangle: &Triangle,
    p0: Vector,
    p1: Vector,
    radius: f32,
    dir: Vector,
    limit: f32,
) -> bool {
    let origin = triangle.a;
    let (a, b, c) = (Vector::ZERO, triangle.b - origin, triangle.c - origin);
    let points = [p0 - origin, p1 - origin];
    // `triangle_cast` accepts a hit up to CAST_ACCEPT past the radius.
    let reach = radius + CAST_ACCEPT + CULL_SLACK;
    let speed = sqrt(dir.x * dir.x + dir.z * dir.z);
    if footprint_gap(a, b, c, &points) > reach + speed * limit {
        return true;
    }
    let Some(n) = unit(up_cross(a, b, c)) else {
        return false;
    };
    let height = plane_gap(a, n, &points);
    if height <= reach {
        return false;
    }
    let closing = -dir.dot(n);
    closing <= 0.0 || (height - reach) / closing > limit
}

/// How deep segment `q0..q1` goes under `abc` within its xz footprint (not merely under its plane,
/// which a neighbouring slope extends over), the deepest point and the face's unit upward normal.
fn buried(
    a: Vector,
    b: Vector,
    c: Vector,
    q0: Vector,
    q1: Vector,
) -> Option<(f32, Vector, Vector)> {
    let up = up_cross(a, b, c);
    if (q0 - a).dot(up).min((q1 - a).dot(up)) > 0.0 {
        return None;
    }
    let area = side(a, b, c);
    if area == 0.0 {
        return None;
    }
    let (mut enter, mut leave) = (0.0f32, 1.0f32);
    for (from, to) in [(a, b), (b, c), (c, a)] {
        let f0 = side(from, to, q0) * area.signum();
        let f1 = side(from, to, q1) * area.signum();
        if f0 < 0.0 && f1 < 0.0 {
            return None;
        }
        if f0 < 0.0 {
            enter = enter.max(f0 / (f0 - f1));
        } else if f1 < 0.0 {
            leave = leave.min(f0 / (f0 - f1));
        }
    }
    if enter > leave {
        return None;
    }
    let (first, last) = (q0.lerp(q1, enter), q0.lerp(q1, leave));
    let n = unit(up)?;
    let (low, high) = ((first - a).dot(n), (last - a).dot(n));
    if low.min(high) > 0.0 {
        return None;
    }
    let deepest = if (low - high).abs() <= SEPARATED {
        (first + last) * 0.5
    } else if low < high {
        first
    } else {
        last
    };
    Some(((-low.min(high)).max(0.0), deepest, n))
}

/// The contact of the capsule `p0..p1` of `radius` with one triangle, whatever its gap.
fn triangle_contact(triangle: &Triangle, p0: Vector, p1: Vector, radius: f32) -> LocalContact {
    let origin = triangle.a;
    let (a, b, c) = (Vector::ZERO, triangle.b - origin, triangle.c - origin);
    let (q0, q1) = (p0 - origin, p1 - origin);
    let mut contact = if let Some((depth, deepest, n)) = buried(a, b, c, q0, q1) {
        LocalContact {
            dist: -(depth + radius),
            point: closest_on_triangle(deepest, a, b, c),
            normal: n,
        }
    } else {
        let (on_segment, on_triangle) = segment_triangle_closest(a, b, c, q0, q1);
        let gap = on_segment - on_triangle;
        let d = sqrt(gap.dot(gap));
        if d > SEPARATED {
            LocalContact {
                dist: d - radius,
                point: on_triangle,
                normal: gap / d,
            }
        } else {
            // Touching at a footprint edge the clip rounded away.
            LocalContact {
                dist: -radius,
                point: on_triangle,
                normal: unit(up_cross(a, b, c)).unwrap_or(Vector::Y),
            }
        }
    };
    contact.point += origin;
    contact
}

/// The box of the capsule `p0..p1` of `radius`.
fn capsule_aabb(p0: Vector, p1: Vector, radius: f32) -> Aabb {
    Aabb::new(p0.min(p1), p0.max(p1)).loosened(radius)
}

/// The deepest contact of the capsule `p0..p1` of `radius` with the triangles of `field` near it,
/// or `None` when every gap is over `prediction`.
pub(crate) fn contact(
    field: &HeightField,
    p0: Vector,
    p1: Vector,
    radius: f32,
    prediction: f32,
) -> Option<LocalContact> {
    let aabb = capsule_aabb(p0, p1, radius).loosened(prediction.max(0.0));
    let mut best = None::<LocalContact>;
    field.map_elements_in_local_aabb(&aabb, &mut |_, triangle| {
        count(QueryKind::GridContactTriangle);
        let threshold = best.map_or(prediction, |best| best.dist);
        if contact_beyond(triangle, p0, p1, radius, threshold) {
            count(QueryKind::GridContactCulled);
            return;
        }
        let found = triangle_contact(triangle, p0, p1, radius);
        if found.dist <= prediction && best.is_none_or(|best| found.dist < best.dist) {
            best = Some(found);
        }
    });
    best
}

/// The first time of impact within `max_toi` of the capsule `p0..p1` of `radius` moving along unit
/// `dir` against one triangle; a start already touching is a hit at 0 whatever the direction. The
/// hit comes with the signed gap it ends at, negative the depth of a touching start.
fn triangle_cast(
    triangle: &Triangle,
    p0: Vector,
    p1: Vector,
    radius: f32,
    dir: Vector,
    max_toi: f32,
) -> Option<(LocalHit, f32)> {
    let origin = triangle.a;
    let (a, b, c) = (Vector::ZERO, triangle.b - origin, triangle.c - origin);
    let (q0, q1) = (p0 - origin, p1 - origin);
    let (on_segment, mut on_triangle) = segment_triangle_closest(a, b, c, q0, q1);
    let mut gap = on_segment - on_triangle;
    let mut d = sqrt(gap.dot(gap));
    if d - radius <= 0.0 || buried(a, b, c, q0, q1).is_some() {
        let touch = triangle_contact(triangle, p0, p1, radius);
        let hit = LocalHit {
            toi: 0.0,
            witness: touch.point,
            normal: touch.normal,
        };
        return Some((hit, touch.dist));
    }
    let mut normal = gap / d;
    let mut t = 0.0f32;
    let mut steps = 0;
    // The gap minus the radius is convex in t, so Newton from t = 0 approaches the first root
    // from below and never steps past it.
    while steps < CAST_ITERATIONS && d - radius > CAST_TOLERANCE {
        let slope = normal.dot(dir);
        if slope >= -1e-12 {
            return None;
        }
        let next = t - (d - radius) / slope;
        if next > max_toi {
            return None;
        }
        if next == t {
            break;
        }
        t = next;
        steps += 1;
        count(QueryKind::GridNewtonStep);
        let shift = dir * t;
        let (on_segment, closest) = segment_triangle_closest(a, b, c, q0 + shift, q1 + shift);
        on_triangle = closest;
        gap = on_segment - on_triangle;
        d = sqrt(gap.dot(gap));
        // Under SEPARATED the difference is rounding, not a direction: keep the last good normal.
        if d > SEPARATED {
            normal = gap / d;
        }
    }
    let hit = LocalHit {
        toi: t,
        witness: on_triangle + origin,
        normal,
    };
    (d - radius <= CAST_ACCEPT).then_some((hit, d - radius))
}

/// The earliest hit within `max_toi` of the capsule `p0..p1` of `radius` moving along unit `dir`
/// against the triangles of `field`, or [`GridCast::Wide`] over [`MAX_CAST_CELLS`] swept cells. A
/// start already touching is a hit at 0 even past [`MAX_CAST_CELLS`]. Of several hits at 0 the
/// deepest wins: a neighbour touched only at its edge has a tilted normal that would read as a wall
/// on flat ground.
pub(crate) fn cast(
    field: &HeightField,
    p0: Vector,
    p1: Vector,
    radius: f32,
    dir: Vector,
    max_toi: f32,
) -> GridCast {
    let shift = dir * max_toi;
    let swept = capsule_aabb(p0, p1, radius)
        .merged(&capsule_aabb(p0 + shift, p1 + shift, radius))
        .loosened(CAST_ACCEPT);
    let (rows, cols) = field.unclamped_elements_range_in_local_aabb(&swept);
    let cells = rows
        .end
        .saturating_sub(rows.start)
        .saturating_mul(cols.end.saturating_sub(cols.start));
    if cells > MAX_CAST_CELLS {
        // Parry would push a buried start sideways or down.
        return match contact(field, p0, p1, radius, 0.0) {
            Some(touch) => GridCast::Hit(Some(LocalHit {
                toi: 0.0,
                witness: touch.point,
                normal: touch.normal,
            })),
            None => {
                count(QueryKind::GridCastWide);
                GridCast::Wide
            }
        };
    }
    let mut best = None::<(LocalHit, f32)>;
    field.map_elements_in_local_aabb(&swept, &mut |_, triangle| {
        count(QueryKind::GridCastTriangle);
        let low = triangle.a.min(triangle.b).min(triangle.c);
        let high = triangle.a.max(triangle.b).max(triangle.c);
        // A triangle wholly above the sweep can still bury its start.
        let over = low.x > swept.maxs.x || low.z > swept.maxs.z;
        if over || high.cmplt(swept.mins).any() {
            return;
        }
        let limit = best.map_or(max_toi, |(hit, _)| hit.toi);
        if cast_beyond(triangle, p0, p1, radius, dir, limit) {
            count(QueryKind::GridCastCulled);
            return;
        }
        if let Some((hit, gap)) = triangle_cast(triangle, p0, p1, radius, dir, limit)
            && best.is_none_or(|(best, best_gap)| {
                hit.toi < best.toi || (hit.toi == 0.0 && best.toi == 0.0 && gap < best_gap)
            })
        {
            best = Some((hit, gap));
        }
    });
    GridCast::Hit(best.map(|(hit, _)| hit))
}

#[cfg(test)]
mod tests {
    use rapier3d::parry::query::{
        DefaultQueryDispatcher, PointQuery, QueryDispatcher, ShapeCastOptions,
    };
    use rapier3d::parry::shape::HeightFieldCellStatus;
    use rapier3d::parry::utils::Array2;
    use rapier3d::prelude::{Pose, Rotation, SharedShape};

    use super::*;
    use crate::motor::capsule_box::QuerySegment;

    /// A tiny deterministic generator, so the property cases are fixed.
    struct Lcg(u64);

    impl Lcg {
        fn next(&mut self) -> f32 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (self.0 >> 40) as f32 / (1u64 << 24) as f32
        }

        fn range(&mut self, lo: f32, hi: f32) -> f32 {
            lo + (hi - lo) * self.next()
        }

        fn below(&mut self, n: usize) -> usize {
            ((self.next() * n as f32) as usize).min(n - 1)
        }

        fn rotation(&mut self) -> Rotation {
            loop {
                let q = [(); 4].map(|_| self.range(-1.0, 1.0));
                let length2 = q.iter().map(|c| c * c).sum::<f32>();
                if length2 > 0.01 && length2 <= 1.0 {
                    let q = q.map(|c| c / sqrt(length2));
                    return Rotation::from_xyzw(q[0], q[1], q[2], q[3]);
                }
            }
        }
    }

    /// A field of `rows` x `cols` points `spacing` apart, centred on the origin, `height` in metres
    /// whatever the vertical scale.
    fn field(
        rows: usize,
        cols: usize,
        spacing: f32,
        scale_y: f32,
        mut height: impl FnMut(usize) -> f32,
    ) -> HeightField {
        let heights = (0..rows * cols).map(|k| height(k) / scale_y).collect();
        HeightField::new(
            Array2::new(rows, cols, heights),
            Vector::new(
                spacing * (cols - 1) as f32,
                scale_y,
                spacing * (rows - 1) as f32,
            ),
        )
    }

    /// Zigzags a quarter of the grids and punches holes in a sixth, never in the cell `keep`.
    fn vary_cells(rng: &mut Lcg, field: &mut HeightField, keep: (usize, usize)) {
        let (zigzag, holes) = (rng.next() < 0.25, rng.next() < 1.0 / 6.0);
        let all = rng.next() < 0.5;
        let (rows, cols) = (field.nrows(), field.ncols());
        for i in 0..rows {
            for j in 0..cols {
                let mut status = HeightFieldCellStatus::empty();
                if zigzag && (all || rng.next() < 0.5) {
                    status |= HeightFieldCellStatus::ZIGZAG_SUBDIVISION;
                }
                if holes && (i, j) != keep && rng.next() < 0.25 {
                    status |= [
                        HeightFieldCellStatus::LEFT_TRIANGLE_REMOVED,
                        HeightFieldCellStatus::RIGHT_TRIANGLE_REMOVED,
                        HeightFieldCellStatus::CELL_REMOVED,
                    ][rng.below(3)];
                }
                field.set_cell_status(i, j, status);
            }
        }
    }

    /// Where a case's capsule is placed.
    const PLACES: [&str; 6] = ["face", "diagonal", "edge", "vertex", "ridge/pit", "beyond"];

    struct Case {
        field: HeightField,
        shape: SharedShape,
        segment: QuerySegment,
        pos12: Pose,
        place: usize,
        /// The point of the surface the capsule was placed by.
        anchor: Vector,
    }

    /// One random capsule (or ball) over a random grid, often overlapping it. Every eighth grid is
    /// 2 km long with its capsule near one end.
    fn case(rng: &mut Lcg, index: usize) -> Case {
        let place = index % PLACES.len();
        let far = index / PLACES.len() % 8 == 7;
        let rows = 3 + rng.below(7);
        let cols = if far { 2001 } else { 3 + rng.below(7) };
        let spacing = if far { 1.0 } else { rng.range(0.5, 4.0) };
        let crest = rng.range(0.3, 3.0);
        let scale_y = rng.range(0.25, 4.0);
        let mut field = field(rows, cols, spacing, scale_y, |k| {
            // Column-major: a sawtooth across the columns makes every vertex line a ridge or a pit.
            if place == 4 {
                let sign = if (k / rows).is_multiple_of(2) {
                    1.0
                } else {
                    -1.0
                };
                sign * crest + rng.range(-0.1, 0.1)
            } else {
                rng.range(-3.0, 3.0)
            }
        });
        let i = rng.below(rows - 1);
        let j = if far {
            let end = rng.below(8);
            if rng.next() < 0.5 {
                end
            } else {
                cols - 2 - end
            }
        } else {
            rng.below(cols - 1)
        };
        vary_cells(rng, &mut field, (i, j));
        let zigzag =
            field.cells_statuses()[(i, j)].contains(HeightFieldCellStatus::ZIGZAG_SUBDIVISION);
        let (left, right) = field.triangles_at(i, j);
        let tri = if rng.next() < 0.5 { left } else { right }.unwrap();
        let anchor = match place {
            0 | 5 => {
                let (mut u, mut v) = (rng.next(), rng.next());
                if u + v > 1.0 {
                    (u, v) = (1.0 - u, 1.0 - v);
                }
                tri.a + (tri.b - tri.a) * u + (tri.c - tri.a) * v
            }
            1 => {
                let first = left.unwrap();
                let from = if zigzag { first.a } else { first.b };
                from.lerp(first.c, rng.next())
            }
            2 => {
                let first = left.unwrap();
                let (from, to) = match (rng.next() < 0.5, zigzag) {
                    (true, _) => (first.a, first.b),
                    (false, true) => (first.b, first.c),
                    (false, false) => (first.a, first.c),
                };
                from.lerp(to, rng.next())
            }
            3 => [tri.a, tri.b, tri.c][rng.below(3)],
            _ => {
                let first = left.unwrap();
                first.a.lerp(first.b, rng.next())
            }
        };
        let radius = rng.range(0.1, 0.5);
        let shape = if rng.next() < 0.15 {
            SharedShape::ball(radius)
        } else {
            SharedShape::capsule_y(rng.range(0.0, 1.0), radius)
        };
        let segment = QuerySegment::of(&*shape).unwrap();
        let rotation = if rng.next() < 0.7 {
            Rotation::IDENTITY
        } else {
            rng.rotation()
        };
        let axis = rotation * segment.b;
        let lift = if index / PLACES.len() % 3 == 2 {
            rng.range(-(2.0 * radius + axis.y.abs() + 0.6), 0.0)
        } else {
            rng.range(-0.4, 0.5)
        };
        let mut centre = anchor
            + Vector::new(
                rng.range(-0.1, 0.1),
                lift + radius + axis.y.abs(),
                rng.range(-0.1, 0.1),
            );
        if place == 5 {
            let half = field.scale() * 0.5;
            let past = rng.range(0.0, 1.5);
            let side = if rng.next() < 0.5 { -1.0 } else { 1.0 };
            if rng.next() < 0.5 && !far {
                centre.x = side * (half.x + past);
            } else {
                centre.z = side * (half.z + past);
            }
        }
        Case {
            field,
            shape,
            segment,
            pos12: Pose::from_parts(centre, rotation),
            place,
            anchor,
        }
    }

    /// The triangles of `field` within `margin` of the segment `p0..p1`, horizontally and
    /// vertically.
    fn near_triangles(field: &HeightField, p0: Vector, p1: Vector, margin: f32) -> Vec<Triangle> {
        let mut found = Vec::new();
        let aabb = capsule_aabb(p0, p1, margin);
        field.map_elements_in_local_aabb(&aabb, &mut |_, triangle| found.push(*triangle));
        found
    }

    /// The segment-to-triangle gap and its normal by brute force: parry's point projection over
    /// samples of the segment. The gap is convex in the segment parameter, so the least of 101
    /// samples is refined by 101 more over the two cells beside it.
    fn sampled(triangle: &Triangle, p0: Vector, p1: Vector) -> (f32, Vector) {
        let origin = triangle.a;
        let local = Triangle::new(Vector::ZERO, triangle.b - origin, triangle.c - origin);
        let (q0, q1) = (p0 - origin, p1 - origin);
        let least = |lo: f32, hi: f32| {
            let mut best = (f32::INFINITY, Vector::ZERO, 0.0f32);
            for k in 0..=100 {
                let t = lo + (hi - lo) * (k as f32 / 100.0);
                let p = q0.lerp(q1, t);
                let gap = p - local.project_local_point(p, true).point;
                let length = gap.length();
                if length < best.0 {
                    best = (length, gap, t);
                }
            }
            best
        };
        let (.., t) = least(0.0, 1.0);
        let (length, gap, _) = least((t - 0.01).max(0.0), (t + 0.01).min(1.0));
        let normal = if length > 0.0 {
            gap / length
        } else {
            Vector::ZERO
        };
        (length, normal)
    }

    /// The brute-force gap and normal over `triangles`.
    fn reference(triangles: &[Triangle], p0: Vector, p1: Vector) -> (f32, Vector) {
        let mut best = (f32::INFINITY, Vector::ZERO);
        for triangle in triangles {
            let low = triangle.a.min(triangle.b).min(triangle.c);
            let high = triangle.a.max(triangle.b).max(triangle.c);
            let apart = (low - p0.max(p1)).max(p0.min(p1) - high).max(Vector::ZERO);
            if apart.length() >= best.0 {
                continue;
            }
            let found = sampled(triangle, p0, p1);
            if found.0 < best.0 {
                best = found;
            }
        }
        best
    }

    fn normals_agree(a: Vector, b: Vector) -> bool {
        (a - b).abs().max_element() < 2e-2
    }

    /// Whether the segment touches `triangle`, so its depth direction comes from the overlap test.
    fn crosses(triangle: &Triangle, p0: Vector, p1: Vector) -> bool {
        let origin = triangle.a;
        let (on_segment, on_triangle) = segment_triangle_closest(
            Vector::ZERO,
            triangle.b - origin,
            triangle.c - origin,
            p0 - origin,
            p1 - origin,
        );
        (on_segment - on_triangle).length_squared() <= 1e-12
    }

    /// A segment under a triangle's face, by brute force.
    #[derive(Clone, Copy)]
    struct Buried {
        dist: f32,
        normal: Vector,
        wholly_under: bool,
    }

    /// The burial of segment `p0..p1` by `triangle`: samples of the segment inside its xz footprint
    /// (barycentric, in f64), each crossing of the footprint's rim refined by bisection.
    fn buried_reference(
        triangle: &Triangle,
        p0: Vector,
        p1: Vector,
        radius: f32,
    ) -> Option<Buried> {
        let low = triangle.a.min(triangle.b).min(triangle.c);
        let high = triangle.a.max(triangle.b).max(triangle.c);
        let (least_p, most_p) = (p0.min(p1), p0.max(p1));
        if low.x > most_p.x || low.z > most_p.z || high.x < least_p.x || high.z < least_p.z {
            return None;
        }
        let origin = triangle.a;
        let local = Triangle::new(Vector::ZERO, triangle.b - origin, triangle.c - origin);
        let mut n = local.normal()?;
        if n.y < 0.0 {
            n = -n;
        }
        let (q0, q1) = (p0 - origin, p1 - origin);
        let (b, c) = (local.b, local.c);
        let det = f64::from(b.x) * f64::from(c.z) - f64::from(c.x) * f64::from(b.z);
        let inside = |t: f64| {
            let along = |from: f32, to: f32| f64::from(from) + f64::from(to - from) * t;
            let (x, z) = (along(q0.x, q1.x), along(q0.z, q1.z));
            let u = (x * f64::from(c.z) - f64::from(c.x) * z) / det;
            let v = (f64::from(b.x) * z - x * f64::from(b.z)) / det;
            u >= 0.0 && v >= 0.0 && u + v <= 1.0
        };
        let mut least = f32::INFINITY;
        let mut consider = |t: f64| least = least.min(q0.lerp(q1, t as f32).dot(n));
        let (mut last, mut was) = (0.0, inside(0.0));
        for k in 0..=2000 {
            let t = f64::from(k) / 2000.0;
            let is = inside(t);
            if is {
                consider(t);
            }
            if is != was {
                let (mut lo, mut hi) = (last, t);
                for _ in 0..40 {
                    let mid = (lo + hi) * 0.5;
                    if inside(mid) == was {
                        lo = mid;
                    } else {
                        hi = mid;
                    }
                }
                consider(if is { hi } else { lo });
            }
            (last, was) = (t, is);
        }
        (least <= 0.0).then(|| Buried {
            dist: least - radius,
            normal: n,
            wholly_under: q0.dot(n).max(q1.dot(n)) < 0.0,
        })
    }

    /// The truth over `triangles` when one of them buries the segment: the deepest of the burials and
    /// of the other triangles' gaps.
    fn buried_truth(triangles: &[Triangle], p0: Vector, p1: Vector, radius: f32) -> Option<Buried> {
        let burials: Vec<_> = triangles
            .iter()
            .map(|t| buried_reference(t, p0, p1, radius))
            .collect();
        let mut best = burials
            .iter()
            .flatten()
            .copied()
            .reduce(|best, found| if found.dist < best.dist { found } else { best })?;
        for (triangle, burial) in triangles.iter().zip(&burials) {
            if burial.is_none() {
                let (gap, normal) = sampled(triangle, p0, p1);
                if gap - radius < best.dist {
                    best = Buried {
                        dist: gap - radius,
                        normal,
                        wholly_under: false,
                    };
                }
            }
        }
        Some(best)
    }

    /// Whether two answers within 1e-3 of the deepest point different ways, between triangles:
    /// neither side settles such a tie.
    fn tied(
        triangles: &[Triangle],
        p0: Vector,
        p1: Vector,
        radius: f32,
        won: LocalContact,
    ) -> bool {
        triangles.iter().any(|triangle| {
            let other = triangle_contact(triangle, p0, p1, radius);
            (other.dist - won.dist).abs() < 1e-3 && !normals_agree(other.normal, won.normal)
        })
    }

    /// [`contact`] giving every triangle its exact answer, which culling must not change.
    fn contact_unculled(
        field: &HeightField,
        p0: Vector,
        p1: Vector,
        radius: f32,
        prediction: f32,
    ) -> Option<LocalContact> {
        let aabb = capsule_aabb(p0, p1, radius).loosened(prediction.max(0.0));
        let mut best = None::<LocalContact>;
        field.map_elements_in_local_aabb(&aabb, &mut |_, triangle| {
            let found = triangle_contact(triangle, p0, p1, radius);
            if found.dist <= prediction && best.is_none_or(|best| found.dist < best.dist) {
                best = Some(found);
            }
        });
        best
    }

    /// [`cast`] giving every triangle its exact answer, which culling must not change.
    fn cast_unculled(
        field: &HeightField,
        p0: Vector,
        p1: Vector,
        radius: f32,
        dir: Vector,
        max_toi: f32,
    ) -> GridCast {
        let shift = dir * max_toi;
        let swept = capsule_aabb(p0, p1, radius)
            .merged(&capsule_aabb(p0 + shift, p1 + shift, radius))
            .loosened(CAST_ACCEPT);
        let (rows, cols) = field.unclamped_elements_range_in_local_aabb(&swept);
        let cells = rows
            .end
            .saturating_sub(rows.start)
            .saturating_mul(cols.end.saturating_sub(cols.start));
        if cells > MAX_CAST_CELLS {
            return match contact_unculled(field, p0, p1, radius, 0.0) {
                Some(touch) => GridCast::Hit(Some(LocalHit {
                    toi: 0.0,
                    witness: touch.point,
                    normal: touch.normal,
                })),
                None => GridCast::Wide,
            };
        }
        let mut best = None::<(LocalHit, f32)>;
        field.map_elements_in_local_aabb(&swept, &mut |_, triangle| {
            let low = triangle.a.min(triangle.b).min(triangle.c);
            let high = triangle.a.max(triangle.b).max(triangle.c);
            let over = low.x > swept.maxs.x || low.z > swept.maxs.z;
            if over || high.cmplt(swept.mins).any() {
                return;
            }
            let limit = best.map_or(max_toi, |(hit, _)| hit.toi);
            if let Some((hit, gap)) = triangle_cast(triangle, p0, p1, radius, dir, limit)
                && best.is_none_or(|(best, best_gap)| {
                    hit.toi < best.toi || (hit.toi == 0.0 && best.toi == 0.0 && gap < best_gap)
                })
            {
                best = Some((hit, gap));
            }
        });
        GridCast::Hit(best.map(|(hit, _)| hit))
    }

    /// A lying capsule under both faces of one cell, the shallower face visited first: culling by a
    /// distance bound alone would drop the deeper one.
    #[test]
    fn a_deeper_burial_visited_second_is_not_culled() {
        let ground = field(2, 2, 1.0, 1.0, |k| if k == 3 { 0.4 } else { 0.0 });
        let radius = 0.3;
        let (p0, p1) = (
            Vector::new(-0.25, -0.05, -0.25),
            Vector::new(0.25, -0.05, 0.25),
        );
        let depths: Vec<f32> = near_triangles(&ground, p0, p1, radius)
            .iter()
            .map(|t| triangle_contact(t, p0, p1, radius).dist)
            .collect();
        assert!(
            depths.len() == 2 && depths[1] < depths[0] && depths[0] < -radius,
            "{depths:?}"
        );
        let got = contact(&ground, p0, p1, radius, 0.0);
        assert_eq!(got, contact_unculled(&ground, p0, p1, radius, 0.0));
        assert_eq!(got.unwrap().dist, depths[1]);
    }

    #[test]
    fn the_culling_bounds_never_exceed_the_true_distance() {
        let mut rng = Lcg(10_000);
        // [wholly above the plane, not], and cases with a positive footprint bound.
        let (mut heights, mut outside) = ([0usize; 2], 0usize);
        for index in 0..10_000 {
            let mut point = |reach: f32| {
                Vector::new(
                    rng.range(-reach, reach),
                    rng.range(-reach, reach),
                    rng.range(-reach, reach),
                )
            };
            let (a, b, c) = (Vector::ZERO, point(2.0), point(2.0));
            let Some(n) = unit(up_cross(a, b, c)) else {
                continue;
            };
            let p0 = point(3.0);
            let mut p1 = p0 + point(1.0);
            match index % 3 {
                1 => p1.y = p0.y,
                2 => (p1.x, p1.z) = (p0.x, p0.z),
                _ => {}
            }
            let points = [p0, p1];
            let footprint = footprint_gap(a, b, c, &points);
            let plane = plane_gap(a, n, &points);
            let (gap, _) = sampled(&Triangle::new(a, b, c), p0, p1);
            heights[usize::from(plane <= 0.0)] += 1;
            assert!(
                footprint <= gap + 1e-6,
                "{index}: footprint {footprint} over {gap}: {b:?} {c:?} {p0:?} {p1:?}"
            );
            assert!(
                plane <= 0.0 || plane <= gap + 1e-6,
                "{index}: plane {plane} over {gap}: {b:?} {c:?} {p0:?} {p1:?}"
            );
            if footprint > 0.0 {
                outside += 1;
                assert!(buried(a, b, c, p0, p1).is_none(), "{index}");
            }
        }
        assert!(
            heights.iter().all(|&k| k >= 1000) && outside >= 1000,
            "{heights:?}, {outside} outside"
        );
    }

    #[cfg(feature = "profiler")]
    #[test]
    fn a_capsule_standing_on_a_face_skips_most_of_what_it_visits() {
        use crate::motor::query_stats::{MotorQueryStats, drain_counts};

        let radius = 0.3;
        let (p0, p1) = standing(Vector::new(5.25, radius - 1e-3, 0.5));
        drain_counts(None);
        assert!(contact(&strip(), p0, p1, radius, 0.0).is_some());
        let mut stats = MotorQueryStats::default();
        drain_counts(Some(&mut stats));
        let calls = |name: &str| stats.rows.iter().find(|r| r.name == name).unwrap().calls;
        let visited = calls("grid contact triangles");
        let evaluated = visited - calls("grid contact culled");
        assert!(
            visited >= 4 && evaluated <= 3,
            "{evaluated} of {visited} evaluated"
        );
    }

    #[test]
    fn exact_contacts_agree_with_parry() {
        let mut rng = Lcg(2026);
        let (mut places, mut inside_count, mut skipped, mut misses) =
            ([0usize; PLACES.len()], 0, 0, 0);
        let mut beyond_missed = 0;
        let (mut buried_count, mut under_count) = (0, 0);
        let (mut failures, mut parry_off) = (Vec::new(), 0usize);
        const CASES: usize = 4800;
        for index in 0..CASES {
            let c = case(&mut rng, index);
            let prediction = rng.range(0.0, 0.1);
            let (p0, p1) = c.segment.posed(&c.pos12);
            let radius = c.segment.radius;
            let ours = contact(&c.field, p0, p1, radius, prediction);
            assert_eq!(
                ours,
                contact_unculled(&c.field, p0, p1, radius, prediction),
                "{index}"
            );
            let parry = DefaultQueryDispatcher
                .contact(&c.pos12, &c.field, &*c.shape, prediction)
                .unwrap()
                .map(LocalContact::from);
            let triangles = near_triangles(&c.field, p0, p1, radius + prediction);
            if let Some(truth) = buried_truth(&triangles, p0, p1, radius) {
                buried_count += 1;
                under_count += usize::from(truth.wholly_under);
                places[c.place] += 1;
                inside_count += usize::from(triangles.iter().any(|t| crosses(t, p0, p1)));
                match ours {
                    Some(a) if (a.dist - truth.dist).abs() < 1e-4 => {
                        if (a.normal - truth.normal).abs().max_element() >= 1e-3 {
                            if tied(&triangles, p0, p1, radius, a) {
                                skipped += 1;
                            } else {
                                failures.push(format!(
                                    "{index} ({}): buried normal {a:?} truth {:?}",
                                    PLACES[c.place], truth.normal
                                ));
                            }
                        }
                    }
                    _ => failures.push(format!(
                        "{index} ({}): buried {ours:?} truth {} {:?}",
                        PLACES[c.place], truth.dist, truth.normal
                    )),
                }
                continue;
            }
            match (ours, parry) {
                (None, None) => {
                    misses += 1;
                    beyond_missed += usize::from(c.place == 5 && triangles.is_empty());
                }
                (Some(one), None) | (None, Some(one)) => {
                    if (one.dist - prediction).abs() >= 1e-3 {
                        failures.push(format!("{index}: only one found {one:?}, ours {ours:?}"));
                    }
                }
                (Some(a), Some(b)) => {
                    let inside = triangles.iter().any(|t| crosses(t, p0, p1));
                    places[c.place] += 1;
                    inside_count += usize::from(inside);
                    if (a.dist - b.dist).abs() < 1e-3 && normals_agree(a.normal, b.normal) {
                        continue;
                    }
                    if tied(&triangles, p0, p1, radius, a) {
                        skipped += 1;
                        continue;
                    }
                    let (gap, normal) = reference(&triangles, p0, p1);
                    let truth = gap - radius;
                    let exact = (a.dist - truth).abs() < 1e-4
                        && (a.normal - normal).abs().max_element() < 1e-3;
                    if !inside && exact {
                        parry_off += 1;
                    } else {
                        failures.push(format!(
                            "{index} ({}): ours {a:?} parry {b:?} truth {truth} inside {inside}",
                            PLACES[c.place]
                        ));
                    }
                }
            }
        }
        println!(
            "places {places:?}, {inside_count} inside, {misses} misses ({beyond_missed} off the \
             grid), {skipped} skipped, parry off the reference in {parry_off} of {CASES}, \
             {buried_count} buried ({under_count} wholly under)"
        );
        assert!(
            failures.is_empty(),
            "{} disagree: {:#?}",
            failures.len(),
            &failures[..failures.len().min(8)]
        );
        assert!(skipped * 20 < CASES, "skipped {skipped}");
        assert!(parry_off * 20 < CASES, "parry off in {parry_off}");
        assert!(
            buried_count >= 400 && under_count >= 100,
            "{buried_count} buried, {under_count} wholly under"
        );
        assert!(
            places.iter().all(|&k| k >= 50) && inside_count >= 50 && beyond_missed >= 50,
            "{places:?}, {inside_count} inside, {beyond_missed} off the grid"
        );
    }

    #[test]
    fn exact_casts_agree_with_parry() {
        let mut rng = Lcg(4049);
        // [hit at the start, hit after moving] per place
        let (mut kinds, mut skipped, mut misses) = ([[0usize; 2]; PLACES.len()], 0, 0);
        let (mut failures, mut parry_off) = (Vec::new(), 0usize);
        let (mut buried_starts, mut under_reach) = (0, 0);
        const CASES: usize = 4800;
        for index in 0..CASES {
            let c = case(&mut rng, index);
            let (p0, p1) = c.segment.posed(&c.pos12);
            let radius = c.segment.radius;
            let toward = (c.anchor - c.pos12.translation).normalize_or_zero();
            let wander = Vector::new(
                rng.range(-1.0, 1.0),
                rng.range(-1.0, 1.0),
                rng.range(-1.0, 1.0),
            );
            let dir = if rng.next() < 0.7 {
                toward + wander * 0.5
            } else {
                wander
            }
            .try_normalize()
            .unwrap_or(Vector::X);
            let max_toi = rng.range(0.0, 3.0);
            let culled = cast(&c.field, p0, p1, radius, dir, max_toi);
            assert_eq!(
                culled,
                cast_unculled(&c.field, p0, p1, radius, dir, max_toi),
                "{index}"
            );
            let GridCast::Hit(ours) = culled else {
                panic!("{index}: a short cast is not wide");
            };
            let parry = DefaultQueryDispatcher
                .cast_shapes(
                    &c.pos12,
                    dir,
                    &c.field,
                    &*c.shape,
                    ShapeCastOptions::with_max_time_of_impact(max_toi),
                )
                .unwrap()
                .map(LocalHit::from);
            // The ground the sweep reaches, which under it holds cells `contact` never visits.
            let shift = dir * max_toi;
            let swept =
                capsule_aabb(p0, p1, radius).merged(&capsule_aabb(p0 + shift, p1 + shift, radius));
            let mut reached = Vec::new();
            c.field
                .map_elements_in_local_aabb(&swept, &mut |_, triangle| reached.push(*triangle));
            if let Some(truth) = buried_truth(&reached, p0, p1, radius) {
                let deep = contact(&c.field, p0, p1, radius, 0.0);
                let faces = |normal: Vector| (normal - truth.normal).abs().max_element() < 1e-3;
                let right = match (ours, deep) {
                    (Some(a), Some(d)) if (d.dist - truth.dist).abs() < 1e-4 => {
                        buried_starts += 1;
                        a.toi == 0.0
                            && (a.normal, a.witness) == (d.normal, d.point)
                            && (faces(d.normal) || tied(&reached, p0, p1, radius, d))
                    }
                    (Some(a), _) => {
                        under_reach += 1;
                        let won = LocalContact {
                            dist: truth.dist,
                            point: a.witness,
                            normal: a.normal,
                        };
                        a.toi == 0.0 && (faces(a.normal) || tied(&reached, p0, p1, radius, won))
                    }
                    (None, _) => false,
                };
                if !right {
                    failures.push(format!(
                        "{index} ({}): buried start {ours:?} contact {deep:?} truth {} {:?}",
                        PLACES[c.place], truth.dist, truth.normal
                    ));
                }
                continue;
            }
            let triangles = near_triangles(&c.field, p0, p1, radius + max_toi + 0.5);
            let gap_at = |t: f32| reference(&triangles, p0 + dir * t, p1 + dir * t);
            let touching_at_start = triangles.iter().any(|t| crosses(t, p0, p1));
            // Whether the closed form's hit is the brute-force reference's: the gap is the radius
            // there and not yet just before.
            let exact = |hit: &LocalHit| {
                if touching_at_start {
                    return false;
                }
                let (gap, normal) = gap_at(hit.toi);
                let reached = if hit.toi > 0.0 {
                    (gap - radius).abs() < 2e-4 && gap_at((hit.toi - 1e-3).max(0.0)).0 > radius
                } else {
                    gap <= radius
                };
                reached && (hit.normal - normal).abs().max_element() < 2e-3
            };
            match (ours, parry) {
                (None, None) => misses += 1,
                (Some(a), None) => {
                    if exact(&a) {
                        parry_off += 1;
                    } else if (a.toi - max_toi).abs() >= 1e-3 {
                        failures.push(format!(
                            "{index}: only ours {a:?} dir {dir:?} max {max_toi}"
                        ));
                    }
                }
                (None, Some(b)) => {
                    let clear = (0..=100).all(|k| gap_at(max_toi * k as f32 / 100.0).0 > radius);
                    if clear {
                        parry_off += 1;
                    } else if (b.toi - max_toi).abs() >= 1e-3 {
                        failures.push(format!(
                            "{index}: only parry {b:?} dir {dir:?} max {max_toi}"
                        ));
                    }
                }
                (Some(a), Some(b)) => {
                    kinds[c.place][usize::from(a.toi > 0.0)] += 1;
                    if (a.toi - b.toi).abs() < 1e-3 && normals_agree(a.normal, b.normal) {
                        continue;
                    }
                    if a.toi == 0.0 && b.toi == 0.0 {
                        // Parry's cast keeps the first triangle it visits at 0 and the closed form
                        // the deepest, so parry's own deepest contact judges the start.
                        let deep = contact(&c.field, p0, p1, radius, 0.0).unwrap();
                        assert_eq!((a.normal, a.witness), (deep.normal, deep.point), "{index}");
                        let parry_deep = DefaultQueryDispatcher
                            .contact(&c.pos12, &c.field, &*c.shape, 0.0)
                            .unwrap();
                        if parry_deep.is_some_and(|c| normals_agree(deep.normal, c.normal1)) {
                            continue;
                        }
                        if tied(&triangles, p0, p1, radius, deep) {
                            skipped += 1;
                            continue;
                        }
                        let (gap, normal) = gap_at(0.0);
                        if !touching_at_start
                            && (deep.dist - (gap - radius)).abs() < 1e-4
                            && (deep.normal - normal).abs().max_element() < 1e-3
                        {
                            parry_off += 1;
                            continue;
                        }
                    } else if exact(&a) {
                        parry_off += 1;
                        continue;
                    }
                    failures.push(format!(
                        "{index} ({}): ours {a:?} parry {b:?} dir {dir:?}",
                        PLACES[c.place]
                    ));
                }
            }
        }
        println!(
            "kinds {kinds:?}, {misses} misses, {skipped} tied at the start, parry off the \
             reference in {parry_off} of {CASES}, {buried_starts} buried starts ({under_reach} more under ground only the sweep reaches)"
        );
        assert!(
            failures.is_empty(),
            "{} disagree: {:#?}",
            failures.len(),
            &failures[..failures.len().min(8)]
        );
        assert!(skipped * 20 < CASES, "skipped {skipped}");
        assert!(parry_off * 20 < CASES, "parry off in {parry_off}");
        assert!(buried_starts >= 200, "{buried_starts} buried starts");
        assert!(
            kinds[..5].iter().all(|k| k[0] >= 50 && k[1] >= 50),
            "{kinds:?}, {misses} misses"
        );
    }

    /// A 2 km strip of flat ground, 1 m cells.
    fn strip() -> HeightField {
        field(3, 2001, 1.0, 1.0, |_| 0.0)
    }

    /// A standing capsule whose lower sphere centre is `foot`.
    fn standing(foot: Vector) -> (Vector, Vector) {
        (foot, foot + Vector::new(0.0, 1.04, 0.0))
    }

    #[test]
    fn resting_on_a_flat_grid_far_from_its_centre_is_exact() {
        let radius = 0.29;
        let (p0, p1) = standing(Vector::new(987.371, radius - 1e-3, 0.215));
        let got = contact(&strip(), p0, p1, radius, 0.0).unwrap();
        assert_eq!(got.normal, Vector::Y);
        assert!((got.dist + 1e-3).abs() < 1e-6, "{got:?}");
    }

    #[test]
    fn a_cast_straight_down_onto_a_face_is_exact() {
        let radius = 0.28;
        let (p0, p1) = standing(Vector::new(-873.25, radius + 0.375, 0.5));
        let GridCast::Hit(Some(hit)) = cast(&strip(), p0, p1, radius, -Vector::Y, 1.0) else {
            panic!("no hit");
        };
        assert!((hit.toi - 0.375).abs() < 1e-6, "{hit:?}");
        assert_eq!(hit.normal, Vector::Y);
    }

    #[test]
    fn a_cast_along_a_face_misses() {
        let radius = 0.3;
        let (p0, p1) = standing(Vector::new(5.0, radius + 0.01, 0.3));
        assert_eq!(
            cast(&strip(), p0, p1, radius, Vector::X, 5.0),
            GridCast::Hit(None)
        );
    }

    #[test]
    fn a_cast_starting_inside_hits_at_zero_even_moving_away() {
        let radius = 0.3;
        let (p0, p1) = standing(Vector::new(5.3, 0.1, 0.2));
        let GridCast::Hit(Some(hit)) = cast(&strip(), p0, p1, radius, Vector::Y, 1.0) else {
            panic!("no hit");
        };
        assert_eq!(hit.toi, 0.0);
        assert_eq!(hit.normal, Vector::Y);
    }

    /// Sunk below its radius near a cell's diagonal and side edge, in either triangle of the cell:
    /// the neighbours touched at their edges must not answer for the face under the foot.
    #[test]
    fn a_sunk_capsule_casting_toward_a_neighbour_gets_the_face_under_it() {
        let radius = 0.3;
        for (x, z, toward) in [
            (5.1, 0.8, Vector::X),
            (5.1, 0.8, -Vector::X),
            (5.9, 0.2, Vector::X),
            (5.9, 0.2, -Vector::X),
        ] {
            let (p0, p1) = standing(Vector::new(x, 0.6 * radius, z));
            let GridCast::Hit(Some(hit)) = cast(&strip(), p0, p1, radius, toward, 0.1) else {
                panic!("no hit at {x} {z}");
            };
            assert_eq!(hit.toi, 0.0);
            assert_eq!(hit.normal, Vector::Y, "at {x} {z} toward {toward:?}");
        }
    }

    /// Segment 5 cm under flat ground, a centimetre from the cell's diagonal (either triangle) and
    /// from a side edge: the neighbour's edge must not turn the push sideways.
    #[test]
    fn a_segment_under_the_face_beside_a_seam_is_pushed_up() {
        let radius = 0.3;
        // 1 cm across the diagonal x + z = 6 of the cell at x 5..6, z 0..1.
        let off = 0.01 * std::f32::consts::FRAC_1_SQRT_2;
        for (x, z) in [
            (5.4 + off, 0.6 + off),
            (5.4 - off, 0.6 - off),
            (5.01, 0.4),
            (4.99, 0.4),
            (5.3, 0.01),
        ] {
            let (p0, p1) = standing(Vector::new(x, -0.05, z));
            let got = contact(&strip(), p0, p1, radius, 0.0).unwrap();
            assert_eq!(got.normal, Vector::Y, "at {x} {z}");
            assert!(
                (got.dist + 0.05 + radius).abs() < 1e-6,
                "at {x} {z}: {got:?}"
            );
        }
    }

    #[test]
    fn a_segment_mostly_or_wholly_under_a_face_is_pushed_out_upward() {
        let radius = 0.3;
        let (sin, cos) = ludion_core::math::sin_cos(30f32.to_radians());
        for rise in [0.0, sin / cos] {
            let ground = field(3, 7, 1.0, 1.0, |k| ((k / 3) as f32 - 3.0) * rise);
            let (up, across) = if rise == 0.0 {
                (Vector::Y, 1.0)
            } else {
                (Vector::new(-sin, cos, 0.0), cos)
            };
            let check = |p0: Vector, p1: Vector, depth: f32| {
                let got = contact(&ground, p0, p1, radius, 0.0).unwrap();
                assert!(
                    (got.normal - up).abs().max_element() < 1e-6,
                    "rise {rise} {p0:?} {p1:?}: {got:?}"
                );
                assert!(
                    (got.dist + depth + radius).abs() < 1e-5,
                    "rise {rise} {p0:?} {p1:?}: {got:?}, depth {depth}"
                );
            };
            let (x, z) = (0.3, 0.45);
            // Standing: the midpoint under the face, then the whole segment.
            for below in [0.8, 1.3] {
                let (p0, p1) = standing(Vector::new(x, x * rise - below, z));
                check(p0, p1, below * across);
            }
            // Lying along x: crossing at the midpoint's height, then wholly under.
            let rotation = Rotation::from_rotation_z(std::f32::consts::FRAC_PI_2);
            let half = rotation * Vector::new(0.0, 0.52, 0.0);
            for y in [x * rise - 0.05, (x - 0.52) * rise - 0.05] {
                let centre = Vector::new(x, y, z);
                let depth = ((x + 0.52) * rise - y) * across;
                check(centre - half, centre + half, depth);
            }
        }
    }

    /// Resting on one flank of a sharp ridge, under the other flank's plane carried past the ridge.
    #[test]
    fn a_ridge_does_not_bury_what_rests_on_its_other_flank() {
        let radius = 0.3;
        let ridge = field(3, 5, 1.0, 1.0, |k| -1.5 * ((k / 3) as f32 - 2.0).abs());
        let up = Vector::new(1.5, 1.0, 0.0).normalize();
        let foot = Vector::new(0.1, -0.15, 0.45) + up * (radius - 1e-3);
        assert!(foot.y < 1.5 * foot.x);
        let (p0, p1) = standing(foot);
        let got = contact(&ridge, p0, p1, radius, 0.0).unwrap();
        assert!((got.normal - up).abs().max_element() < 1e-5, "{got:?}");
        assert!((got.dist + 1e-3).abs() < 1e-5, "{got:?}");
    }

    #[test]
    fn a_cast_from_a_buried_start_hits_at_zero_facing_up() {
        let radius = 0.3;
        for (below, dirs) in [
            (0.5, &[Vector::Y, -Vector::Y, Vector::X][..]),
            // Wholly under by less than the radius.
            (1.3, &[Vector::Y, -Vector::Y, Vector::X][..]),
            // Further under than the radius: only an upward sweep reaches the ground's cells.
            (1.5, &[Vector::Y][..]),
        ] {
            let (p0, p1) = standing(Vector::new(5.3, -below, 0.2));
            for &dir in dirs {
                let GridCast::Hit(Some(hit)) = cast(&strip(), p0, p1, radius, dir, 1.0) else {
                    panic!("no hit {below} under, toward {dir:?}");
                };
                assert_eq!(hit.toi, 0.0, "{below} {dir:?}");
                assert_eq!(hit.normal, Vector::Y, "{below} {dir:?}");
            }
        }
    }

    /// A cast too wide for the cells from `foot` and the same cast cut short both hit at 0.
    fn wide_matches_narrow(foot: Vector) {
        let radius = 0.3;
        let (p0, p1) = standing(foot);
        let wide = cast(&strip(), p0, p1, radius, Vector::X, 300.0);
        let GridCast::Hit(Some(hit)) = wide else {
            panic!("{wide:?}");
        };
        assert_eq!(hit.toi, 0.0);
        assert_eq!(hit.normal, Vector::Y);
        assert_eq!(wide, cast(&strip(), p0, p1, radius, Vector::X, 0.5));
    }

    #[test]
    fn a_wide_cast_from_a_buried_start_hits_at_zero_like_a_narrow_one() {
        wide_matches_narrow(Vector::new(5.3, -1.3, 0.2));
    }

    #[test]
    fn a_wide_cast_from_a_touching_start_hits_at_zero_like_a_narrow_one() {
        wide_matches_narrow(Vector::new(5.3, 0.3 - 1e-3, 0.2));
    }

    #[test]
    fn a_wide_cast_is_left_to_parry() {
        let (p0, p1) = standing(Vector::new(0.0, 1.0, 0.0));
        assert_eq!(
            cast(&strip(), p0, p1, 0.3, Vector::X, 300.0),
            GridCast::Wide
        );
    }
}
