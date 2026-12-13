//! From groups to places: each group's profile along its line, split by level.

use std::cmp::Ordering;

use ludion_core::ids::EntityId;
use ludion_core::math::sqrt;
use ludion_core::par;
use xxhash_rust::xxh3::xxh3_64;

use crate::join::{Grid, Group, P, SLACK, Side, add, angle_between, dot, groups, length, sub};
use crate::runs::{BISECT, FLOOR_STEP, TOP_STEP};
use crate::{CoverConfig, CoverWorld, EDGE, End, Moves, Run, all_runs, join, place_moves};

/// How near another side's end has to come for the side to go on around a curve.
pub(crate) const TURN_REACH: f64 = 0.07;
/// The most a side turns there.
const TURN_DEG: f64 = 35.0;
/// Far enough apart to order the two copies at a joint, and far less than [`EDGE`].
const JOINT: f64 = 1e-4;
/// How much of a place a solid's run has to lie along for the place to name it.
const SOURCE_OVERLAP: f64 = 0.01;
/// The farthest a place's floor strays from the floor between its points.
const FLOOR_ERROR: f64 = 0.02;

/// An opening above a place.
///
/// # Example
/// ```
/// use ludion_cover::Opening;
///
/// let window = Opening { from: 0.5, to: 1.5, bottom: 1.0, top: 2.0 };
/// assert_eq!(window.to - window.from, 1.0);
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Opening {
    /// Where it starts, in metres from the place's `a`, as [`Place::extent`].
    pub from: f32,
    /// Where it ends.
    pub to: f32,
    /// The world height it starts at, clear over its whole width.
    pub bottom: f32,
    /// The world height it ends at.
    pub top: f32,
}

/// Why a place ends.
///
/// # Example
/// ```
/// use ludion_cover::PlaceEnd;
///
/// assert_ne!(PlaceEnd::Corner, PlaceEnd::Turn);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaceEnd {
    /// The side ends, or protection falls off, also just past where the room or the floor ends.
    /// The place stops one radius short.
    Corner,
    /// The side goes on, around a curve or in another straight stretch.
    Turn,
    /// Something leaves no room for the body, and the side protects one radius past it.
    Blocked,
    /// There is no floor, or one too steep, and the side protects one radius past it.
    Ledge,
    /// A higher level goes on next to it.
    Level,
}

/// One straight stretch of a side where a body can stand, protected to one level.
///
/// # Example
/// ```
/// use ludion_cover::{CoverConfig, PlaceEnd, places};
/// // `Wall` is a world of one 4 m wall on a flat floor (`doc/wall.rs`).
/// # include!(concat!(env!("CARGO_MANIFEST_DIR"), "/doc/wall.rs"));
/// # fn main() {
/// let found = places(&Wall([wall([0.0; 3])]), &CoverConfig::default());
/// let front = found.iter().find(|p| p.facing == [0.0, -1.0]).unwrap();
/// // The wall is 1 m high: the `low` level. A body stands one radius in from each corner.
/// assert_eq!(front.level, 0);
/// assert_eq!(front.ends, [PlaceEnd::Corner; 2]);
/// assert!((front.a[0] + 1.6).abs() < 1e-4 && (front.b[0] - 1.6).abs() < 1e-4);
/// assert!((front.extent[0] + 0.4).abs() < 1e-4);
/// # }
/// ```
#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    /// Says where the place is: a hash of `a`, `b` and `facing`, and of nothing else, so a floor
    /// or an opening that changes in the middle leaves it the same place. Compare the whole
    /// `Place` to see a change.
    pub id: u64,
    /// The left end, facing the side: in the world, on the floor, where a body's centre stands.
    pub a: [f32; 3],
    /// The right end.
    pub b: [f32; 3],
    /// Unit, `[x, z]`, toward the side.
    pub facing: [f32; 2],
    /// Index into [`CoverConfig::levels`].
    pub level: usize,
    /// The lowest protected height above the local floor, over all of [`extent`](Self::extent).
    pub height: f32,
    /// Why it ends at `a` and at `b`.
    pub ends: [PlaceEnd; 2],
    /// The protected side, in metres from `a` along `a..b` (seen from above); it reaches past `a`
    /// and `b` at a corner, and by up to a radius at a ledge or a blocked end.
    pub extent: [f32; 2],
    /// The openings above it, by ascending `from`.
    pub openings: Vec<Opening>,
    /// `[along from a, world height]` where the floor leaves the straight line from `a` to `b`,
    /// empty when it does not. Two points with one `along` are a vertical step. Over a closed gap
    /// the floor is interpolated, not probed, and an edge running along the place within
    /// `join_offset` of it may be on either side.
    pub floor: Vec<[f32; 2]>,
    /// The solids behind it, ascending, each once: those with a run whose span, seen along the
    /// place, overlaps [`extent`](Self::extent) by more than 1 cm.
    pub sources: Vec<EntityId>,
    /// What a body can do from it, which [`id`](Self::id) does not cover. [`join_runs`] leaves
    /// it empty; [`places`] fills it with [`place_moves`](crate::place_moves).
    pub moves: Moves,
}

impl Place {
    /// The standing point `along` metres from `a` toward `b`, seen from above, clamped to the
    /// place. Exactly at a vertical step it is on the higher side: a body centred on the edge
    /// rests on the upper tread.
    ///
    /// # Example
    /// ```
    /// use ludion_cover::{CoverConfig, places};
    /// // `Wall` is a world of one 4 m wall on a flat floor (`doc/wall.rs`).
    /// # include!(concat!(env!("CARGO_MANIFEST_DIR"), "/doc/wall.rs"));
    /// # fn main() {
    /// let found = places(&Wall([wall([0.0; 3])]), &CoverConfig::default());
    /// let place = &found[0];
    /// assert_eq!(place.at(-1.0), place.a);
    /// assert_eq!(place.at(100.0), place.b);
    /// # }
    /// ```
    pub fn at(&self, along: f32) -> [f32; 3] {
        let [dx, dz] = [self.b[0] - self.a[0], self.b[2] - self.a[2]];
        let long = sqrt(dx * dx + dz * dz);
        if along <= 0.0 || long <= 0.0 {
            return self.a;
        }
        if along >= long {
            return self.b;
        }
        let points = || {
            [[0.0, self.a[1]]]
                .into_iter()
                .chain(self.floor.iter().copied())
                .chain([[long, self.b[1]]])
        };
        let here = points()
            .filter(|p| p[0] == along)
            .map(|p| p[1])
            .reduce(f32::max);
        let y = here.unwrap_or_else(|| {
            let before = points().take_while(|p| p[0] < along).reduce(|_, p| p);
            let after = points().find(|p| p[0] > along);
            match (before, after) {
                (Some([x0, y0]), Some([x1, y1])) => y0 + (y1 - y0) * ((along - x0) / (x1 - x0)),
                _ => self.a[1],
            }
        });
        let k = along / long;
        [self.a[0] + dx * k, y, self.a[2] + dz * k]
    }
}

/// One station of a group, seen along its line.
struct Mark {
    t: f64,
    /// The floor on the line, in the world.
    floor: f64,
    height: f32,
    /// The bottom and top of an opening that has a top, in the world.
    opening: Option<[f64; 2]>,
    /// False for the copy of an end station moved out onto its corner.
    probed: bool,
    /// What it sorts by: at a joint of two sides, where both have a copy, the earlier side's
    /// comes first.
    order: f64,
    side: usize,
}

/// The stations of a group by their place along its line.
fn profile(sides: &[Side<'_>], group: &Group) -> Vec<Mark> {
    let line = &group.line;
    let mut marks = Vec::new();
    for &i in &group.sides {
        let side = &sides[i];
        let last = side.run.samples.len().saturating_sub(1);
        for (k, sample) in side.run.samples.iter().enumerate() {
            let stand = add(side.point(sample.s), side.out, f64::from(sample.offset));
            let d = sub(stand, line.origin);
            let floor = side.floor(sample);
            let opening = sample.opening.and_then(|g| {
                g.top
                    .map(|top| [floor + f64::from(g.bottom), floor + f64::from(top)])
            });
            let mark = |t: f64, probed: bool, nudge: f64| Mark {
                t,
                floor: floor + f64::from(sample.rise) * (line.stand - dot(d, line.out)),
                height: sample.height,
                opening,
                probed,
                order: t + nudge,
                side: i,
            };
            let corner = |end: usize, sign: f64| {
                (side.run.ends[end] == End::Corner)
                    .then(|| dot(add(d, side.along, sign * f64::from(EDGE)), line.along))
            };
            if k == 0
                && let Some(t) = corner(0, -1.0)
            {
                marks.push(mark(t, false, JOINT));
            }
            marks.push(mark(dot(d, line.along), true, 0.0));
            if k == last
                && let Some(t) = corner(1, 1.0)
            {
                marks.push(mark(t, false, -JOINT));
            }
        }
    }
    marks.sort_by(|p, q| p.order.total_cmp(&q.order));
    marks
}

/// The marks `lo..=hi` of a group that make one place.
#[derive(Clone, Copy)]
struct Stretch {
    level: usize,
    lo: usize,
    hi: usize,
    height: f32,
}

/// How far a side goes on protecting past the mark that ends its group.
#[derive(Clone, Copy)]
struct Past {
    t: f64,
    /// Whether it does so for the whole radius.
    full: bool,
    /// The lowest it protects over that way, infinity when it protects nowhere past the mark.
    low: f32,
}

/// The protection at `level` past mark `edge` at the left (`end` 0) or right (`end` 1) of group
/// `group`, or `None` unless the group ends there on a side that goes on past standing room: a
/// ledge or something in the way.
fn past(
    sides: &[Side<'_>],
    group: &Group,
    marks: &[Mark],
    edge: usize,
    end: usize,
    level: usize,
    config: &CoverConfig,
) -> Option<Past> {
    let outermost = if end == 0 { 0 } else { marks.len() - 1 };
    if edge != outermost || [group.before, group.after][end].is_some() {
        return None;
    }
    let side = &sides[marks[edge].side];
    if !matches!(side.run.ends[end], End::Ledge | End::Blocked) {
        return None;
    }
    let least = config.least(&config.levels[level]);
    let (mut held, mut broken, mut low) = (0.0f32, false, f32::INFINITY);
    for point in &side.run.tails[end] {
        if point.height < least {
            broken = true;
        } else if broken && f64::from(point.distance - held) > f64::from(config.join_gap) + SLACK {
            break;
        } else {
            held = point.distance;
            broken = false;
            // The tail looks past the radius: what only starts there is outside the place.
            if point.distance < config.radius - 2.0 * BISECT {
                low = low.min(point.height);
            }
        }
    }
    let along = dot(side.along, group.line.along) * [-1.0, 1.0][end];
    Some(Past {
        t: marks[edge].t + f64::from(held.min(config.radius)) * along,
        full: held >= config.radius,
        low,
    })
}

/// Where a place stops at its left and right end. A body can stand over `room` and the side
/// protects over `reach`; a `corner` end stops one radius short of the reach, the others at the
/// last station.
fn stops(room: [f64; 2], reach: [f64; 2], corner: [bool; 2], radius: f64) -> [f64; 2] {
    let inset = |end: usize| reach[end] + [radius, -radius][end];
    let stop = [0, 1].map(|end| if corner[end] { inset(end) } else { room[end] });
    if stop[0] <= stop[1] {
        return stop;
    }
    let middle = match corner {
        [true, true] => ((inset(0) + inset(1)) * 0.5).max(room[0]).min(room[1]),
        [true, false] => stop[1],
        _ => stop[0],
    };
    [middle; 2]
}

/// What the stretches of a group are found from.
struct Profiles<'s, 'a> {
    sides: &'s [Side<'a>],
    groups: &'s [Group],
    marks: &'s [Vec<Mark>],
    /// The sides by their left end and by their right end.
    ends: &'s [Grid; 2],
    config: &'s CoverConfig,
}

/// How far the side goes on at `level` past the left (`end` 0) or right (`end` 1) of a stretch of
/// group `g` with room `lo..=hi`: without limit to a higher stretch of `higher` or around a curve,
/// and into the next straight group of its side as far as that protects at `level`.
fn goes_on(
    of: &Profiles<'_, '_>,
    g: usize,
    [lo, hi]: [usize; 2],
    end: usize,
    level: usize,
    higher: &[Stretch],
) -> f64 {
    let (marks, config) = (&of.marks[g], of.config);
    let without_limit = |on: bool| if on { f64::INFINITY } else { 0.0 };
    let edge = [lo, hi][end];
    let outermost = if end == 0 { 0 } else { marks.len() - 1 };
    if edge != outermost {
        return without_limit(higher_beside(marks, higher, edge, end, level, config));
    }
    let group = &of.groups[g];
    if let Some(next) = [group.before, group.after][end] {
        let theirs = &of.marks[next];
        let joint = theirs[if end == 0 { theirs.len() - 1 } else { 0 }].t;
        let least = config.least(&config.levels[level]);
        let mut last = joint;
        for k in 0..theirs.len() {
            let mark = &theirs[if end == 0 { theirs.len() - 1 - k } else { k }];
            if (mark.t - last).abs() > f64::from(config.join_gap) + SLACK {
                break;
            }
            if mark.height >= least {
                last = mark.t;
            }
        }
        return (last - joint).abs();
    }
    without_limit(turns(of.sides, of.ends, marks[edge].side, end, config))
}

/// Whether a stretch of `found` above `level` is next to mark `edge` on its `end`: from the very
/// next station, or within a gap.
fn higher_beside(
    marks: &[Mark],
    found: &[Stretch],
    edge: usize,
    end: usize,
    level: usize,
    config: &CoverConfig,
) -> bool {
    found.iter().any(|other| {
        let theirs = if end == 0 { other.hi } else { other.lo };
        let beyond = if end == 0 {
            theirs < edge
        } else {
            theirs > edge
        };
        other.level > level
            && beyond
            && (theirs.abs_diff(edge) == 1
                || (marks[theirs].t - marks[edge].t).abs() <= f64::from(config.join_gap) + SLACK)
    })
}

/// Whether the marks `lo..=hi` of group `g` make a place at `level`: the side is wide enough, and
/// at each standing point it protects at least half of that, or one radius, to each way the place
/// does not go on.
fn stands(
    of: &Profiles<'_, '_>,
    g: usize,
    [lo, hi]: [usize; 2],
    level: usize,
    higher: &[Stretch],
) -> bool {
    let (marks, config) = (&of.marks[g], of.config);
    let room = [marks[lo].t, marks[hi].t];
    let pasts = [(lo, 0), (hi, 1)]
        .map(|(edge, end)| past(of.sides, &of.groups[g], marks, edge, end, level, config));
    let reach = [0, 1].map(|end| pasts[end].map_or(room[end], |p| p.t));
    let least = f64::from(config.min_width);
    if reach[1] - reach[0] < least - SLACK {
        return false;
    }
    // Without a side going on past the room, a side that wide protects every point enough.
    if pasts.iter().all(Option::is_none) {
        return true;
    }
    let radius = f64::from(config.radius);
    let need = (least * 0.5).min(radius) - SLACK;
    let beyond = [0, 1].map(|end| match pasts[end] {
        Some(_) => 0.0,
        None => goes_on(of, g, [lo, hi], end, level, higher),
    });
    // A neighbour that protects less than a point needs does not count as the side going on.
    let on = beyond.map(|far| far > 0.0 && far >= need);
    let corner = [0, 1].map(|end| pasts[end].map_or(!on[end], |p| !p.full));
    let stop = stops(room, reach, corner, radius);
    (on[0] || stop[0] - reach[0] + beyond[0] >= need)
        && (on[1] || reach[1] - stop[1] + beyond[1] >= need)
}

/// The stretches of group `g`, the highest level first taking its marks, ordered along the line.
fn stretches(of: &Profiles<'_, '_>, g: usize) -> Vec<Stretch> {
    let (marks, config) = (&of.marks[g], of.config);
    let mut taken = vec![false; marks.len()];
    let mut found = Vec::new();
    for (level, wanted) in config.levels.iter().enumerate().rev() {
        let least = config.least(wanted);
        // First and last mark that qualify, and the lowest of those that do.
        let mut open: Option<(usize, usize, f32, bool)> = None;
        let mut broken = false;
        let mut new = Vec::new();
        let mut close = |open: &mut Option<(usize, usize, f32, bool)>| {
            if let Some((lo, hi, height, reached)) = open.take()
                && reached
                && stands(of, g, [lo, hi], level, &found)
            {
                new.push(Stretch {
                    level,
                    lo,
                    hi,
                    height,
                });
            }
        };
        for (i, mark) in marks.iter().enumerate() {
            if taken[i] {
                close(&mut open);
            } else if mark.height < least {
                broken = true;
            } else {
                let apart = open.is_some_and(|(_, hi, ..)| {
                    broken && mark.t - marks[hi].t > f64::from(config.join_gap) + SLACK
                });
                if apart {
                    close(&mut open);
                }
                broken = false;
                let reaches = mark.height >= wanted.height;
                open = Some(match open {
                    Some((lo, _, height, reached)) => {
                        (lo, i, height.min(mark.height), reached || reaches)
                    }
                    None => (i, i, mark.height, reaches),
                });
            }
        }
        close(&mut open);
        for stretch in &new {
            taken[stretch.lo..=stretch.hi].fill(true);
        }
        found.extend(new);
    }
    found.sort_by_key(|s| s.lo);
    found
}

/// Every group with its profile and stretches, and every side's ends for [`turns`].
struct Survey<'a> {
    sides: Vec<Side<'a>>,
    groups: Vec<Group>,
    marks: Vec<Vec<Mark>>,
    stretches: Vec<Vec<Stretch>>,
    /// The sides by their left end and by their right end.
    ends: [Grid; 2],
}

/// The left (`end` 0) or right (`end` 1) end of a side, and the floor there.
fn end_point(side: &Side<'_>, end: usize) -> (P, f64) {
    let (point, sample) = if end == 0 {
        (side.a, side.run.samples.first())
    } else {
        (side.b, side.run.samples.last())
    };
    (point, sample.map_or(0.0, |sample| side.floor(sample)))
}

/// Whether `other` starts where `own` ends (`end` 1), or ends where it starts (`end` 0), turned a
/// little.
pub(crate) fn turns_into(
    own: &Side<'_>,
    other: &Side<'_>,
    end: usize,
    config: &CoverConfig,
) -> bool {
    let (point, floor) = end_point(own, end);
    let (near, height) = end_point(other, 1 - end);
    let turn = angle_between(own.out, other.out);
    length(sub(near, point)) <= TURN_REACH
        && turn > f64::from(config.join_angle_deg) + SLACK
        && turn <= TURN_DEG
        && (height - floor).abs() <= f64::from(config.step_height)
}

/// Whether another side starts where `side` ends (`end` 1), or ends where it starts (`end` 0),
/// turned a little: the side goes on around a curve.
fn turns(
    sides: &[Side<'_>],
    ends: &[Grid; 2],
    side: usize,
    end: usize,
    config: &CoverConfig,
) -> bool {
    let own = &sides[side];
    let (point, _) = end_point(own, end);
    let reach = [TURN_REACH; 2];
    ends[1 - end]
        .within(sub(point, reach), add(point, reach, 1.0))
        .filter(|&i| i != side)
        .any(|i| turns_into(own, &sides[i], end, config))
}

/// Why a stretch of group `g` ends on its left (`end` 0) or its right (`end` 1).
fn end_of(
    survey: &Survey<'_>,
    g: usize,
    stretch: Stretch,
    end: usize,
    config: &CoverConfig,
) -> PlaceEnd {
    let marks = &survey.marks[g];
    let edge = if end == 0 { stretch.lo } else { stretch.hi };
    let outermost = if end == 0 { 0 } else { marks.len() - 1 };
    if edge != outermost {
        let higher = higher_beside(
            marks,
            &survey.stretches[g],
            edge,
            end,
            stretch.level,
            config,
        );
        return if higher {
            PlaceEnd::Level
        } else {
            PlaceEnd::Corner
        };
    }
    let group = &survey.groups[g];
    if let Some(next) = [group.before, group.after][end] {
        // What the next group of the chain has where it meets this one.
        let theirs = &survey.marks[next];
        let meeting = if end == 0 {
            survey.stretches[next].last().filter(|s| {
                theirs[theirs.len() - 1].t - theirs[s.hi].t <= f64::from(config.join_gap)
            })
        } else {
            survey.stretches[next]
                .first()
                .filter(|s| theirs[s.lo].t - theirs[0].t <= f64::from(config.join_gap))
        };
        return match meeting {
            Some(other) if other.level == stretch.level => PlaceEnd::Turn,
            Some(other) if other.level > stretch.level => PlaceEnd::Level,
            _ => PlaceEnd::Corner,
        };
    }
    let side = marks[edge].side;
    match survey.sides[side].run.ends[end] {
        End::Blocked => PlaceEnd::Blocked,
        End::Ledge => PlaceEnd::Ledge,
        _ if turns(&survey.sides, &survey.ends, side, end, config) => PlaceEnd::Turn,
        _ => PlaceEnd::Corner,
    }
}

/// The floor at `t` of `points`, `[t, height]` by ascending `t`; the higher side at a step.
fn floor_at(points: &[[f64; 2]], t: f64) -> f64 {
    let here = points
        .iter()
        .filter(|p| p[0] == t)
        .map(|p| p[1])
        .reduce(f64::max);
    if let Some(y) = here {
        return y;
    }
    let after = points.partition_point(|p| p[0] < t);
    match (after.checked_sub(1).map(|i| points[i]), points.get(after)) {
        (Some([t0, y0]), Some(&[t1, y1])) => y0 + (y1 - y0) * ((t - t0) / (t1 - t0)),
        (Some([_, y]), None) | (None, Some(&[_, y])) => y,
        (None, None) => 0.0,
    }
}

/// Keeps the point of `points[from + 1..to]` farthest off the line from `from` to `to`, while it
/// is more than [`FLOOR_ERROR`] off, and does the same on both sides of it.
fn simplify(points: &[[f64; 2]], from: usize, to: usize, kept: &mut Vec<[f64; 2]>) {
    let ([t0, y0], [t1, y1]) = (points[from], points[to]);
    let mut worst: Option<(usize, f64)> = None;
    for (i, &[t, y]) in points.iter().enumerate().take(to).skip(from + 1) {
        let line = if t1 > t0 {
            y0 + (y1 - y0) * ((t - t0) / (t1 - t0))
        } else {
            y0
        };
        let off = (y - line).abs();
        if off > FLOOR_ERROR && worst.is_none_or(|(_, most)| off > most) {
            worst = Some((i, off));
        }
    }
    if let Some((i, _)) = worst {
        simplify(points, from, i, kept);
        kept.push(points[i]);
        simplify(points, i, to, kept);
    }
}

/// The probed floor of a stretch, a vertical step put half way between its two stations.
fn floor_of(marks: &[Mark]) -> Vec<[f64; 2]> {
    let mut points: Vec<[f64; 2]> = marks
        .iter()
        .filter(|m| m.probed)
        .map(|m| [m.t, m.floor])
        .collect();
    let mut i = 1;
    while i < points.len() {
        let ([t0, y0], [t1, y1]) = (points[i - 1], points[i]);
        if t1 - t0 <= 2.0 * f64::from(BISECT) && (y1 - y0).abs() > f64::from(FLOOR_STEP) {
            let middle = (t0 + t1) * 0.5;
            points[i - 1][0] = middle;
            points[i][0] = middle;
            i += 1;
        }
        i += 1;
    }
    points
}

/// The openings over a stretch, `from` and `to` measured from `start`.
fn openings_of(marks: &[Mark], start: f64, config: &CoverConfig) -> Vec<Opening> {
    let alike = |a: &Mark, b: &Mark| match (a.opening, b.opening) {
        (Some(a), Some(b)) => (0..2).all(|i| (a[i] - b[i]).abs() <= f64::from(TOP_STEP)),
        _ => false,
    };
    marks
        .chunk_by(alike)
        .filter_map(|row| {
            let (first, last) = (&row[0], &row[row.len() - 1]);
            first.opening?;
            if last.t - first.t < f64::from(config.join_gap) {
                return None;
            }
            let heights = || row.iter().filter_map(|m| m.opening);
            Some(Opening {
                from: (first.t - start) as f32,
                to: (last.t - start) as f32,
                bottom: heights().map(|o| o[0]).fold(f64::NEG_INFINITY, f64::max) as f32,
                top: heights().map(|o| o[1]).fold(f64::INFINITY, f64::min) as f32,
            })
        })
        .collect()
}

/// Negative zero as zero.
fn plain(v: f32) -> f32 {
    v + 0.0
}

/// The id of a place standing there.
fn id_of(a: [f32; 3], b: [f32; 3], facing: [f32; 2]) -> u64 {
    let bytes: Vec<u8> = a
        .into_iter()
        .chain(b)
        .chain(facing)
        .flat_map(|v| plain(v).to_bits().to_le_bytes())
        .collect();
    xxh3_64(&bytes)
}

/// The place of one stretch of group `g`.
fn place(survey: &Survey<'_>, g: usize, stretch: Stretch, config: &CoverConfig) -> Place {
    let line = &survey.groups[g].line;
    let marks = &survey.marks[g][stretch.lo..=stretch.hi];
    let radius = f64::from(config.radius);
    let mut ends = [0, 1].map(|end| end_of(survey, g, stretch, end, config));
    // Where a body can stand, how far the side protects, and where the place stops.
    let room = [marks[0].t, marks[marks.len() - 1].t];
    let pasts = [(stretch.lo, 0), (stretch.hi, 1)].map(|(edge, end)| {
        let group = &survey.groups[g];
        past(
            &survey.sides,
            group,
            &survey.marks[g],
            edge,
            end,
            stretch.level,
            config,
        )
    });
    let reach = [0, 1].map(|end| pasts[end].map_or(room[end], |p| p.t));
    for end in 0..2 {
        if pasts[end].is_some_and(|p| !p.full) {
            ends[end] = PlaceEnd::Corner;
        }
    }
    let stop = stops(room, reach, ends.map(|end| end == PlaceEnd::Corner), radius);
    let height = pasts
        .iter()
        .flatten()
        .fold(stretch.height, |height, p| height.min(p.low));
    let floor = floor_of(marks);
    let at = |t: f64| {
        let p = add(add(line.origin, line.along, t), line.out, line.stand);
        [
            plain(p[0] as f32),
            plain(floor_at(&floor, t) as f32),
            plain(p[1] as f32),
        ]
    };
    let (a, b) = (at(stop[0]), at(stop[1]));
    let mut kept = Vec::new();
    if stop[1] > stop[0] {
        let ends = |i: usize| [stop[i], floor_at(&floor, stop[i])];
        let mut points = vec![ends(0)];
        points.extend(floor.iter().filter(|p| p[0] >= stop[0] && p[0] <= stop[1]));
        points.push(ends(1));
        simplify(&points, 0, points.len() - 1, &mut kept);
    }
    let facing = line.out.map(|v| plain(-v as f32));
    let mut sides: Vec<usize> = marks.iter().map(|m| m.side).collect();
    sides.sort_unstable();
    sides.dedup();
    let along_it = |a: P, b: P| {
        let [s, t] = [a, b].map(|p| dot(sub(p, line.origin), line.along));
        s.max(t).min(reach[1]) - s.min(t).max(reach[0]) > SOURCE_OVERLAP
    };
    let mut sources: Vec<EntityId> = sides
        .into_iter()
        .flat_map(|side| &survey.sides[side].sources)
        .filter(|&&(_, a, b)| along_it(a, b))
        .map(|&(entity, ..)| entity)
        .collect();
    sources.sort_unstable();
    sources.dedup();
    Place {
        id: id_of(a, b, facing),
        a,
        b,
        facing,
        level: stretch.level,
        height,
        ends,
        extent: [(reach[0] - stop[0]) as f32, (reach[1] - stop[0]) as f32],
        openings: openings_of(marks, stop[0], config),
        floor: kept
            .into_iter()
            .map(|[t, y]| [(t - stop[0]) as f32, y as f32])
            .collect(),
        sources,
        moves: Moves::default(),
    }
}

/// The places that runs make, ordered by `(a, b, facing, level)`: a pure function of the set of
/// runs and the config, whatever their order. Their [`moves`](Place::moves) are left at the
/// default: those come from the solids, which this does not see.
///
/// # Example
/// ```
/// use ludion_cover::{CoverConfig, all_runs, join_runs};
/// // `Wall` is a world of one 4 m wall on a flat floor (`doc/wall.rs`).
/// # include!(concat!(env!("CARGO_MANIFEST_DIR"), "/doc/wall.rs"));
/// # fn main() {
/// let config = CoverConfig::default();
/// let mut runs = all_runs(&Wall([wall([0.0; 3])]), &config);
/// let found = join_runs(&runs, &config);
/// runs.reverse();
/// assert_eq!(join_runs(&runs, &config), found);
/// # }
/// ```
pub fn join_runs(runs: &[Run], config: &CoverConfig) -> Vec<Place> {
    let runs: Vec<&Run> = runs.iter().collect();
    let mut places: Vec<Place> = join(&runs, config)
        .into_iter()
        .map(|(place, _)| place)
        .collect();
    places.sort_by(by_place);
    places
}

/// The places that runs make, in the order of their groups, each with the index of one run of its
/// group.
pub(crate) fn join(runs: &[&Run], config: &CoverConfig) -> Vec<(Place, usize)> {
    let sides = join::absorb(runs, config);
    let groups = groups(&sides, config);
    let marks: Vec<Vec<Mark>> = groups.iter().map(|g| profile(&sides, g)).collect();
    let mut ends = [Grid::default(), Grid::default()];
    for (i, side) in sides.iter().enumerate() {
        ends[0].insert(side.a, i);
        ends[1].insert(side.b, i);
    }
    let profiles = Profiles {
        sides: &sides,
        groups: &groups,
        marks: &marks,
        ends: &ends,
        config,
    };
    let stretches = (0..groups.len()).map(|g| stretches(&profiles, g)).collect();
    let survey = Survey {
        sides,
        groups,
        marks,
        stretches,
        ends,
    };
    let survey = &survey;
    survey
        .stretches
        .iter()
        .enumerate()
        .flat_map(|(g, found)| {
            let run = survey.sides[survey.groups[g].sides[0]].index;
            found
                .iter()
                .map(move |&s| (place(survey, g, s, config), run))
        })
        .collect()
}

/// The order of places: `(a, b, facing, level)`, and then all else they say but their moves, so
/// that the order of a list is a function of the set of its places.
pub(crate) fn by_place(p: &Place, q: &Place) -> Ordering {
    fn floats(x: &[f32], y: &[f32]) -> Ordering {
        x.iter()
            .zip(y)
            .map(|(x, y)| x.total_cmp(y))
            .find(|o| o.is_ne())
            .unwrap_or_else(|| x.len().cmp(&y.len()))
    }
    let openings = || {
        p.openings
            .iter()
            .zip(&q.openings)
            .map(|(x, y)| {
                floats(
                    &[x.from, x.to, x.bottom, x.top],
                    &[y.from, y.to, y.bottom, y.top],
                )
            })
            .find(|o| o.is_ne())
            .unwrap_or_else(|| p.openings.len().cmp(&q.openings.len()))
    };
    floats(&p.a, &q.a)
        .then_with(|| floats(&p.b, &q.b))
        .then_with(|| floats(&p.facing, &q.facing))
        .then_with(|| p.level.cmp(&q.level))
        .then_with(|| p.height.total_cmp(&q.height))
        .then_with(|| p.ends.map(|e| e as u8).cmp(&q.ends.map(|e| e as u8)))
        .then_with(|| floats(&p.extent, &q.extent))
        .then_with(openings)
        .then_with(|| floats(p.floor.as_flattened(), q.floor.as_flattened()))
        .then_with(|| p.sources.cmp(&q.sources))
}

/// The places of a world: [`join_runs`] of [`all_runs`], each with its
/// [`place_moves`](crate::place_moves), worked on [`ludion_core::par`]'s threads.
///
/// # Example
/// ```
/// use ludion_cover::{CoverConfig, places};
/// // `Wall` is a world of one 4 m wall on a flat floor (`doc/wall.rs`).
/// # include!(concat!(env!("CARGO_MANIFEST_DIR"), "/doc/wall.rs"));
/// # fn main() {
/// let found = places(&Wall([wall([0.0; 3])]), &CoverConfig::default());
/// assert_eq!(found.len(), 2); // the short sides are narrower than a body's cover
/// # }
/// ```
pub fn places<W: CoverWorld>(world: &W, config: &CoverConfig) -> Vec<Place> {
    let mut found = join_runs(&all_runs(world, config), config);
    let moves = par::par_map_chunks(&found, 4, |_, chunk| {
        chunk
            .iter()
            .map(|place| place_moves(world, place, config))
            .collect::<Vec<_>>()
    });
    for (place, moves) in found.iter_mut().zip(moves.into_iter().flatten()) {
        place.moves = moves;
    }
    found
}
