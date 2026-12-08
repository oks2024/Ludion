//! Exact capsule-versus-cuboid contact and cast for the motor's queries, in the box's own frame
//! (the box centred at the origin, axis-aligned): parry answers this pair with GJK/EPA, whose
//! error grows with the box's size.

use ludion_core::math::sqrt;
use rapier3d::parry::query::{Contact, ShapeCastHit};
use rapier3d::parry::shape::Shape as ParryShape;
use rapier3d::prelude::{Pose, Vector};

/// The closest-point gap under which the segment counts as touching the box.
pub(crate) const SEPARATED: f32 = 1e-6;

/// How close to the radius a cast's final gap must come to stop iterating.
pub(crate) const CAST_TOLERANCE: f32 = 1e-6;

/// The gap a cast still accepts as a hit when it stops short of [`CAST_TOLERANCE`]: f32 positions
/// far from the box's centre cannot resolve a finer one.
pub(crate) const CAST_ACCEPT: f32 = 1e-4;

pub(crate) const CAST_ITERATIONS: usize = 32;

/// How much shallower than the best face an edge axis must be to win the overlap test, so a face
/// keeps an exact normal when an edge ties it within rounding; per metre of the box's largest
/// half-extent, since overlap rounding grows with the coordinates.
const EDGE_MARGIN: f32 = 1e-5;

/// A capsule (or a ball: a capsule whose segment is one point) in its own frame.
#[derive(Clone, Copy, Debug)]
pub(crate) struct QuerySegment {
    pub a: Vector,
    pub b: Vector,
    pub radius: f32,
}

impl QuerySegment {
    /// The segment and radius of `shape` when it is a capsule or a ball.
    pub(crate) fn of(shape: &dyn ParryShape) -> Option<QuerySegment> {
        if let Some(capsule) = shape.as_capsule() {
            return Some(QuerySegment {
                a: capsule.segment.a,
                b: capsule.segment.b,
                radius: capsule.radius,
            });
        }
        shape.as_ball().map(|ball| QuerySegment {
            a: Vector::ZERO,
            b: Vector::ZERO,
            radius: ball.radius,
        })
    }

    /// The endpoints in the box's frame, given the shape's pose `pos12` there.
    pub(crate) fn posed(&self, pos12: &Pose) -> (Vector, Vector) {
        (*pos12 * self.a, *pos12 * self.b)
    }
}

/// One contact in the box's frame, with parry's conventions: `dist` negative is depth, `point` on
/// the box, `normal` out of the box.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LocalContact {
    pub dist: f32,
    pub point: Vector,
    pub normal: Vector,
}

impl From<Contact> for LocalContact {
    fn from(contact: Contact) -> Self {
        LocalContact {
            dist: contact.dist,
            point: contact.point1,
            normal: contact.normal1,
        }
    }
}

/// One cast hit in the box's frame: `witness` on the box, `normal` out of it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LocalHit {
    pub toi: f32,
    pub witness: Vector,
    pub normal: Vector,
}

impl From<ShapeCastHit> for LocalHit {
    fn from(hit: ShapeCastHit) -> Self {
        LocalHit {
            toi: hit.time_of_impact,
            witness: hit.witness1,
            normal: hit.normal1,
        }
    }
}

/// The segment parameter `t` of the point of `p0..p1` closest to the box of `half` extents, that
/// point, and the box point closest to it.
pub(crate) fn segment_box_closest(half: Vector, p0: Vector, p1: Vector) -> (f32, Vector, Vector) {
    let d = p1 - p0;
    let at = |t: f32| if t >= 1.0 { p1 } else { p0 + d * t };
    let gap2 = |t: f32| {
        let p = at(t);
        let gap = p - p.clamp(-half, half);
        gap.dot(gap)
    };
    // The squared distance is one quadratic in t between the parameters where a coordinate
    // crosses a slab face.
    let mut breaks = [1.0f32; 8];
    breaks[0] = 0.0;
    let mut n = 2;
    for i in 0..3 {
        if d[i] == 0.0 {
            continue;
        }
        for face in [-half[i], half[i]] {
            let t = (face - p0[i]) / d[i];
            if t > 0.0 && t < 1.0 {
                breaks[n] = t;
                n += 1;
            }
        }
    }
    breaks.sort_unstable_by(f32::total_cmp);
    let (mut best, mut best_t) = (f32::INFINITY, 0.0);
    for pair in breaks.windows(2) {
        let (lo, hi) = (pair[0], pair[1]);
        let mid = 0.5 * (lo + hi);
        let (mut a, mut b) = (0.0f32, 0.0f32);
        for i in 0..3 {
            let x = p0[i] + mid * d[i];
            let face = if x < -half[i] {
                -half[i]
            } else if x > half[i] {
                half[i]
            } else {
                continue;
            };
            a += d[i] * d[i];
            b += 2.0 * d[i] * (p0[i] - face);
        }
        let vertex = if a > 0.0 { -b / (2.0 * a) } else { f32::NAN };
        let t = if vertex > lo && vertex < hi {
            vertex
        } else if gap2(hi) < gap2(lo) {
            hi
        } else {
            lo
        };
        let e = gap2(t);
        if e < best {
            (best, best_t) = (e, t);
        }
    }
    let on_segment = at(best_t);
    (best_t, on_segment, on_segment.clamp(-half, half))
}

/// The contact of the capsule `p0..p1` of `radius` with the box of `half` extents, or `None` when
/// its gap is over `prediction`.
pub(crate) fn contact(
    half: Vector,
    p0: Vector,
    p1: Vector,
    radius: f32,
    prediction: f32,
) -> Option<LocalContact> {
    let (_, on_segment, on_box) = segment_box_closest(half, p0, p1);
    let gap = on_segment - on_box;
    let d = sqrt(gap.dot(gap));
    // Under SEPARATED the closest-point difference is rounding, so its direction is no normal: the
    // overlap test gives it.
    let contact = if d > SEPARATED {
        LocalContact {
            dist: d - radius,
            point: on_box,
            normal: gap / d,
        }
    } else {
        penetration(half, p0, p1, radius)
    };
    (contact.dist <= prediction).then_some(contact)
}

/// One separating-axis candidate: its overlap, its unit axis, and the box axis it is (a face) or
/// is built from (an edge, crossed with the segment).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Axis {
    pub overlap: f32,
    pub axis: Vector,
    pub base: usize,
}

/// The separating-axis overlaps of the segment `p0..p1` with the box: the three face axes first,
/// then each edge axis the segment's direction makes.
pub(crate) fn sat_axes(half: Vector, p0: Vector, p1: Vector) -> ([Axis; 6], usize) {
    let seg = p1 - p0;
    let mid = (p0 + p1) * 0.5;
    let overlap =
        |axis: Vector| half.dot(axis.abs()) + 0.5 * axis.dot(seg).abs() - axis.dot(mid).abs();
    let unit = [Vector::X, Vector::Y, Vector::Z];
    let mut axes = [Axis {
        overlap: 0.0,
        axis: Vector::ZERO,
        base: 0,
    }; 6];
    for (i, e) in unit.iter().enumerate() {
        axes[i] = Axis {
            overlap: overlap(*e),
            axis: *e,
            base: i,
        };
    }
    let mut n = 3;
    let length = sqrt(seg.dot(seg));
    if length > SEPARATED {
        let dir = seg / length;
        for (i, e) in unit.iter().enumerate() {
            let cross = e.cross(dir);
            let norm = sqrt(cross.dot(cross));
            if norm > SEPARATED {
                let axis = cross / norm;
                axes[n] = Axis {
                    overlap: overlap(axis),
                    axis,
                    base: i,
                };
                n += 1;
            }
        }
    }
    (axes, n)
}

/// The least-overlap axis among `axes[..n]`: the best face, unless an edge is shallower by
/// `margin`; ties go to the lower index.
pub(crate) fn sat_winner(axes: &[Axis; 6], n: usize, margin: f32) -> usize {
    let mut face = 0;
    for k in 1..3 {
        if axes[k].overlap < axes[face].overlap {
            face = k;
        }
    }
    let mut edge = None::<usize>;
    for k in 3..n {
        if edge.is_none_or(|e| axes[k].overlap < axes[e].overlap) {
            edge = Some(k);
        }
    }
    match edge {
        Some(e) if axes[e].overlap < axes[face].overlap - margin => e,
        _ => face,
    }
}

/// The contact of a segment that touches or enters the box: closest points no longer give a
/// direction, so the least-overlap separating axis does.
fn penetration(half: Vector, p0: Vector, p1: Vector, radius: f32) -> LocalContact {
    let (axes, n) = sat_axes(half, p0, p1);
    let margin = EDGE_MARGIN * half.max_element().max(1.0);
    let won = axes[sat_winner(&axes, n, margin)];
    let mid = (p0 + p1) * 0.5;
    let normal = if won.axis.dot(mid) >= 0.0 {
        won.axis
    } else {
        -won.axis
    };
    let i = won.base;
    let point = if won.axis[i] != 0.0 {
        let (a, b) = (p0.dot(normal), p1.dot(normal));
        let deeper = if (a - b).abs() <= SEPARATED {
            mid
        } else if a < b {
            p0
        } else {
            p1
        };
        let mut point = deeper.clamp(-half, half);
        point[i] = half[i] * normal[i];
        point
    } else {
        let mut corner = Vector::ZERO;
        for j in 0..3 {
            if j != i {
                corner[j] = if normal[j] >= 0.0 { half[j] } else { -half[j] };
            }
        }
        let mut along = Vector::ZERO;
        along[i] = half[i];
        closest_on_first(corner - along, corner + along, p0, p1)
    };
    LocalContact {
        dist: -(won.overlap + radius),
        point,
        normal,
    }
}

/// The point of segment `a0..a1` (not degenerate) closest to segment `b0..b1`.
fn closest_on_first(a0: Vector, a1: Vector, b0: Vector, b1: Vector) -> Vector {
    let d1 = a1 - a0;
    let d2 = b1 - b0;
    let r = a0 - b0;
    let aa = d1.dot(d1);
    let e = d2.dot(d2);
    let c = d1.dot(r);
    if e <= 1e-12 {
        return a0 + d1 * (-c / aa).clamp(0.0, 1.0);
    }
    let f = d2.dot(r);
    let b = d1.dot(d2);
    let denom = aa * e - b * b;
    let mut s = if denom > 0.0 {
        ((b * f - c * e) / denom).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let t = (b * s + f) / e;
    if t < 0.0 {
        s = (-c / aa).clamp(0.0, 1.0);
    } else if t > 1.0 {
        s = ((b - c) / aa).clamp(0.0, 1.0);
    }
    a0 + d1 * s
}

/// The first time of impact within `max_toi` of the capsule `p0..p1` of `radius` moving along
/// unit `dir` against the box; a start already touching is a hit at 0 whatever the direction.
pub(crate) fn cast(
    half: Vector,
    p0: Vector,
    p1: Vector,
    radius: f32,
    dir: Vector,
    max_toi: f32,
) -> Option<LocalHit> {
    cast_counted(half, p0, p1, radius, dir, max_toi).0
}

/// [`cast`] and the number of Newton steps it took.
fn cast_counted(
    half: Vector,
    p0: Vector,
    p1: Vector,
    radius: f32,
    dir: Vector,
    max_toi: f32,
) -> (Option<LocalHit>, usize) {
    let (_, on_segment, mut on_box) = segment_box_closest(half, p0, p1);
    let mut gap = on_segment - on_box;
    let mut d = sqrt(gap.dot(gap));
    if d - radius <= 0.0 {
        let touch = contact(half, p0, p1, radius, f32::INFINITY).map(|touch| LocalHit {
            toi: 0.0,
            witness: touch.point,
            normal: touch.normal,
        });
        return (touch, 0);
    }
    let mut normal = gap / d;
    let mut t = 0.0f32;
    let mut steps = 0;
    // The gap minus the radius is convex in t, so Newton from t = 0 approaches the first root
    // from below and never steps past it.
    while steps < CAST_ITERATIONS && d - radius > CAST_TOLERANCE {
        let slope = normal.dot(dir);
        if slope >= -1e-12 {
            return (None, steps);
        }
        let next = t - (d - radius) / slope;
        if next > max_toi {
            return (None, steps);
        }
        if next == t {
            break;
        }
        t = next;
        steps += 1;
        let shift = dir * t;
        let (_, on_segment, closest) = segment_box_closest(half, p0 + shift, p1 + shift);
        on_box = closest;
        gap = on_segment - on_box;
        d = sqrt(gap.dot(gap));
        // Under SEPARATED the difference is rounding, not a direction: keep the last good normal.
        if d > SEPARATED {
            normal = gap / d;
        }
    }
    let hit = (d - radius <= CAST_ACCEPT).then_some(LocalHit {
        toi: t,
        witness: on_box,
        normal,
    });
    (hit, steps)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(got: Vector, want: Vector, tolerance: f32) -> bool {
        (got - want).abs().max_element() < tolerance
    }

    /// A standing capsule of `radius` whose lower sphere centre is `foot`.
    fn standing(foot: Vector) -> (Vector, Vector) {
        (foot, foot + Vector::new(0.0, 1.04, 0.0))
    }

    #[test]
    fn resting_on_a_large_floor_far_from_its_centre_is_exact() {
        let half = Vector::new(256.0, 0.5, 256.0);
        let radius = 0.29;
        let (p0, p1) = standing(Vector::new(73.67173, 0.5 + radius - 1e-3, 48.815166));
        let got = contact(half, p0, p1, radius, 0.0).unwrap();
        assert_eq!(got.normal, Vector::Y);
        assert!((got.dist + 1e-3).abs() < 1e-6, "{got:?}");
    }

    #[test]
    fn an_edge_and_a_corner_give_the_closest_point_normal() {
        let half = Vector::new(40.0, 0.5, 40.0);
        let radius = 0.29;
        for (foot, corner) in [
            (
                Vector::new(40.1, 0.46 + 0.28, 0.0),
                Vector::new(40.0, 0.5, 0.0),
            ),
            (
                Vector::new(40.1, 0.46 + 0.28, 40.1),
                Vector::new(40.0, 0.5, 40.0),
            ),
        ] {
            let (p0, p1) = standing(foot);
            let got = contact(half, p0, p1, radius, 0.0).unwrap();
            let towards = foot - corner;
            let length = sqrt(towards.dot(towards));
            assert!(near(got.normal, towards / length, 1e-5), "{got:?}");
            assert!((got.dist - (length - radius)).abs() < 1e-6, "{got:?}");
            assert!(near(got.point, corner, 1e-6), "{got:?}");
        }
    }

    #[test]
    fn a_segment_deep_in_a_thick_box_pushes_up_by_its_depth() {
        let half = Vector::new(32.0, 5.0, 32.0);
        let radius = 0.28;
        let (p0, p1) = standing(Vector::new(3.0, 3.28, 1.0));
        let got = contact(half, p0, p1, radius, 0.0).unwrap();
        assert_eq!(got.normal, Vector::Y);
        assert!((got.dist + (5.0 - 3.28 + radius)).abs() < 1e-5, "{got:?}");
        assert_eq!(got.point.y, 5.0);
    }

    /// A capsule lying flat over a face: its contact point and a downward cast's witness agree,
    /// which is how the motor matches the two.
    #[test]
    fn a_lying_capsule_contacts_and_casts_at_the_same_point() {
        let half = Vector::new(2.0, 0.5, 2.0);
        let radius = 0.3;
        let p0 = Vector::new(-0.5, 0.5 + radius + 0.01, 0.2);
        let p1 = Vector::new(0.5, 0.5 + radius + 0.01, 0.2);
        let touch = contact(half, p0, p1, radius, 0.1).unwrap();
        let hit = cast(half, p0, p1, radius, -Vector::Y, 1.0).unwrap();
        assert!(sqrt((touch.point - hit.witness).length_squared()) < radius / 4.0);
        assert!((hit.toi - 0.01).abs() < 1e-6, "{hit:?}");
        assert_eq!(hit.normal, Vector::Y);
    }

    #[test]
    fn a_cast_straight_onto_a_face_is_exact_in_two_steps() {
        let half = Vector::new(256.0, 0.5, 256.0);
        let radius = 0.28;
        let (p0, p1) = standing(Vector::new(-120.25, 0.5 + radius + 0.375, 33.5));
        let (hit, steps) = cast_counted(half, p0, p1, radius, -Vector::Y, 1.0);
        let hit = hit.unwrap();
        assert!(steps <= 2, "{steps} steps");
        assert!((hit.toi - 0.375).abs() < 1e-6, "{hit:?}");
        assert_eq!(hit.normal, Vector::Y);
    }

    #[test]
    fn a_cast_onto_an_edge_follows_the_curve() {
        let half = Vector::new(1.0, 1.0, 1.0);
        let radius = 0.5;
        let p = Vector::new(3.0, 1.2, 0.0);
        let hit = cast(half, p, p, radius, -Vector::X, 4.0).unwrap();
        let across = sqrt(radius * radius - 0.2 * 0.2);
        assert!((hit.toi - (2.0 - across)).abs() < 1e-5, "{hit:?}");
        assert!(
            near(hit.normal, Vector::new(across, 0.2, 0.0) / radius, 1e-5),
            "{hit:?}"
        );
        assert!(
            near(hit.witness, Vector::new(1.0, 1.0, 0.0), 1e-5),
            "{hit:?}"
        );
    }

    #[test]
    fn a_cast_along_or_away_from_a_face_misses() {
        let half = Vector::new(1.0, 1.0, 1.0);
        let radius = 0.3;
        let (p0, p1) = standing(Vector::new(0.0, 1.4, 0.0));
        assert_eq!(cast(half, p0, p1, radius, Vector::X, 5.0), None);
        assert_eq!(cast(half, p0, p1, radius, Vector::Y, 5.0), None);
        assert_eq!(cast(half, p0, p1, radius, -Vector::Y, 0.05), None);
    }

    #[test]
    fn a_cast_starting_inside_hits_at_zero_even_moving_away() {
        let half = Vector::new(1.0, 1.0, 1.0);
        let radius = 0.3;
        let (p0, p1) = standing(Vector::new(0.2, 1.1, 0.0));
        let touch = contact(half, p0, p1, radius, 0.0).unwrap();
        let hit = cast(half, p0, p1, radius, Vector::Y, 1.0).unwrap();
        assert_eq!(hit.toi, 0.0);
        assert_eq!(hit.normal, touch.normal);
        assert_eq!(hit.witness, touch.point);
        assert_eq!(hit.normal, Vector::Y);
    }

    #[test]
    fn a_ball_contacts_and_casts() {
        let half = Vector::new(1.0, 1.0, 1.0);
        let radius = 0.25;
        let p = Vector::new(0.3, 1.5, 0.2);
        let touch = contact(half, p, p, radius, 0.5).unwrap();
        assert_eq!(touch.normal, Vector::Y);
        assert!((touch.dist - 0.25).abs() < 1e-6, "{touch:?}");
        assert_eq!(touch.point, Vector::new(0.3, 1.0, 0.2));
        let hit = cast(half, p, p, radius, -Vector::Y, 1.0).unwrap();
        assert!((hit.toi - 0.25).abs() < 1e-6, "{hit:?}");
        assert_eq!(hit.normal, Vector::Y);
    }

    /// Times the closed-form contact and cast against parry's dispatcher on motor-shaped queries:
    /// `cargo test -p ludion-physics --release --lib capsule_box -- --ignored --nocapture`.
    #[test]
    #[ignore = "timing bench; run on demand in release"]
    #[allow(
        clippy::disallowed_methods,
        reason = "a wall-clock bench, off the sim path"
    )]
    fn capsule_box_bench() {
        use rapier3d::parry::query::{DefaultQueryDispatcher, QueryDispatcher, ShapeCastOptions};
        use rapier3d::parry::shape::{Capsule, Cuboid};
        use rapier3d::prelude::Rotation;
        use std::hint::black_box;
        use std::time::Instant;

        let mut seed = 7u64;
        let mut next = move || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 40) as f32 / (1u64 << 24) as f32
        };
        const QUERIES: usize = 100_000;
        let mut cases = Vec::with_capacity(QUERIES);
        for k in 0..QUERIES {
            let radius = 0.28 + 0.03 * next();
            let half_height = 0.8 - radius;
            let (half, centre) = if k % 2 == 0 {
                let half = Vector::new(256.0, 0.5, 256.0);
                let foot = Vector::new(
                    400.0 * next() - 200.0,
                    0.5 + radius + 0.07 * next() - 0.02,
                    400.0 * next() - 200.0,
                );
                (half, foot + Vector::new(0.0, half_height, 0.0))
            } else {
                let half = Vector::new(0.5 + 1.5 * next(), 0.5 + 1.5 * next(), 0.5 + 1.5 * next());
                let near = Vector::new(
                    (2.0 * next() - 1.0) * (half.x + 0.6),
                    (2.0 * next() - 1.0) * (half.y + 1.2),
                    (2.0 * next() - 1.0) * (half.z + 0.6),
                );
                (half, near)
            };
            let dir = Vector::new(2.0 * next() - 1.0, -next(), 2.0 * next() - 1.0).normalize();
            let length = 0.1 + 0.4 * next();
            let pose = Pose::from_parts(centre, Rotation::IDENTITY);
            cases.push((half, Capsule::new_y(half_height, radius), pose, dir, length));
        }
        let dispatcher = DefaultQueryDispatcher;
        let time = |label: &str, f: &dyn Fn(usize) -> bool| {
            let start = Instant::now();
            let mut found = [0; 2];
            for k in 0..QUERIES {
                found[k % 2] += usize::from(black_box(f(k)));
            }
            let ns = start.elapsed().as_nanos() as f64 / QUERIES as f64;
            println!(
                "{label}: {ns:.1} ns/query (found {} on the floor, {} on small boxes)",
                found[0], found[1]
            );
        };
        time("contact analytic", &|k| {
            let (half, capsule, pose, ..) = &cases[k];
            let (p0, p1) = (*pose * capsule.segment.a, *pose * capsule.segment.b);
            contact(*half, p0, p1, capsule.radius, 0.01).is_some()
        });
        time("contact parry   ", &|k| {
            let (half, capsule, pose, ..) = &cases[k];
            dispatcher
                .contact(pose, &Cuboid::new(*half), capsule, 0.01)
                .unwrap()
                .is_some()
        });
        time("cast analytic   ", &|k| {
            let (half, capsule, pose, dir, length) = &cases[k];
            let (p0, p1) = (*pose * capsule.segment.a, *pose * capsule.segment.b);
            cast(*half, p0, p1, capsule.radius, *dir, *length).is_some()
        });
        time("cast parry      ", &|k| {
            let (half, capsule, pose, dir, length) = &cases[k];
            dispatcher
                .cast_shapes(
                    pose,
                    *dir,
                    &Cuboid::new(*half),
                    capsule,
                    ShapeCastOptions::with_max_time_of_impact(*length),
                )
                .unwrap()
                .is_some()
        });
    }
}
