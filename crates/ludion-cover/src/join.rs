//! From runs to chains: ordered by value, the covered ones absorbed, the rest linked end to end
//! and cut into straight groups. All in f64 world positions, subtracted before anything else, so
//! that the answer keeps its bits far from the origin.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use ludion_core::ids::EntityId;
use ludion_core::math::f64::{atan2, sqrt};

use crate::places::{TURN_REACH, turns_into};
use crate::{CoverConfig, EDGE, End, Run, Sample};

/// A horizontal position or direction, `[x, z]`.
pub(crate) type P = [f64; 2];

/// Slack in asking whether one run lies within another.
const ABSORB_SLACK: f64 = 0.01;
/// The widest gap a body has no room in that a blocked end still links over.
const BLOCKED_GAP: f64 = 0.02;
/// The side of the integer cells run ends are looked up in.
const CELL_SIZE: f64 = 1.0;
/// Slack on a limit, against the rounding of an f32 input.
pub(crate) const SLACK: f64 = 1e-6;

pub(crate) fn add(a: P, b: P, k: f64) -> P {
    [a[0] + b[0] * k, a[1] + b[1] * k]
}
pub(crate) fn sub(a: P, b: P) -> P {
    [a[0] - b[0], a[1] - b[1]]
}
pub(crate) fn dot(a: P, b: P) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}
pub(crate) fn length(v: P) -> f64 {
    sqrt(dot(v, v))
}
fn unit(v: P) -> P {
    let l = length(v);
    if l > 0.0 {
        [v[0] / l, v[1] / l]
    } else {
        [0.0; 2]
    }
}
/// The normal to the left of `u`: out of the solid when `u` runs from `a` to `b`.
pub(crate) fn outward_of(u: P) -> P {
    [-u[1], u[0]]
}
/// The angle between two directions, in degrees.
pub(crate) fn angle_between(u: P, v: P) -> f64 {
    atan2((u[0] * v[1] - u[1] * v[0]).abs(), dot(u, v)).to_degrees()
}

/// A run in world positions.
pub(crate) struct Side<'a> {
    pub(crate) run: &'a Run,
    /// Which of the runs it was made of.
    pub(crate) index: usize,
    /// Where `s = 0` is.
    start: P,
    /// From `a` towards `b`.
    pub(crate) along: P,
    pub(crate) out: P,
    /// The side's ends: a run stops [`EDGE`] short of a corner.
    pub(crate) a: P,
    pub(crate) b: P,
    /// Its solid and those of the runs absorbed into it, each with the ends of its own run.
    pub(crate) sources: Vec<(EntityId, P, P)>,
}

impl<'a> Side<'a> {
    pub(crate) fn new(index: usize, run: &'a Run) -> Self {
        let world = |p: [f32; 2]| {
            [
                f64::from(run.origin[0]) + f64::from(p[0]),
                f64::from(run.origin[2]) + f64::from(p[1]),
            ]
        };
        let (start, end) = (world(run.a), world(run.b));
        let out = unit(run.outward.map(f64::from));
        let along = [out[1], -out[0]];
        let edge = |i: usize| {
            if run.ends[i] == End::Corner {
                f64::from(EDGE)
            } else {
                0.0
            }
        };
        let (a, b) = (add(start, along, -edge(0)), add(end, along, edge(1)));
        Side {
            run,
            index,
            start,
            along,
            out,
            a,
            b,
            sources: vec![(run.entity, a, b)],
        }
    }

    /// The side point at `s`.
    pub(crate) fn point(&self, s: f32) -> P {
        add(self.start, self.along, f64::from(s))
    }

    /// A sample's floor, in the world.
    pub(crate) fn floor(&self, sample: &Sample) -> f64 {
        f64::from(self.run.origin[1]) + f64::from(sample.floor)
    }

    /// The floor of the sample nearest `p` along the side.
    fn floor_near(&self, p: P) -> f64 {
        let s = dot(sub(p, self.start), self.along);
        self.run
            .samples
            .iter()
            .min_by(|x, y| {
                (f64::from(x.s) - s)
                    .abs()
                    .total_cmp(&(f64::from(y.s) - s).abs())
            })
            .map_or(0.0, |sample| self.floor(sample))
    }

    fn length(&self) -> f64 {
        length(sub(self.b, self.a))
    }
}

/// The order of two runs by what they are, never by whose: runs equal here make the same place
/// whichever comes first.
fn by_value(p: &Side<'_>, q: &Side<'_>) -> Ordering {
    let pair = |x: P, y: P| x[0].total_cmp(&y[0]).then(x[1].total_cmp(&y[1]));
    let floor = |s: &Side<'_>| s.run.samples.first().map_or(0.0, |first| s.floor(first));
    let gap = |s: &Sample| {
        s.opening
            .map(|g| (g.bottom, g.top.unwrap_or(f32::INFINITY)))
    };
    let samples = || {
        p.run
            .samples
            .iter()
            .zip(&q.run.samples)
            .map(|(x, y)| {
                x.s.total_cmp(&y.s)
                    .then(p.floor(x).total_cmp(&q.floor(y)))
                    .then(x.offset.total_cmp(&y.offset))
                    .then(x.height.total_cmp(&y.height))
                    .then(x.rise.total_cmp(&y.rise))
                    .then_with(|| match (gap(x), gap(y)) {
                        (Some(g), Some(h)) => g.0.total_cmp(&h.0).then(g.1.total_cmp(&h.1)),
                        (g, h) => g.is_some().cmp(&h.is_some()),
                    })
            })
            .find(|o| o.is_ne())
            .unwrap_or_else(|| p.run.samples.len().cmp(&q.run.samples.len()))
    };
    floor(p)
        .total_cmp(&floor(q))
        .then_with(|| pair(p.a, q.a))
        .then_with(|| pair(p.b, q.b))
        .then_with(|| pair(p.out, q.out))
        .then_with(samples)
        .then_with(|| {
            p.run
                .ends
                .map(|e| e as u8)
                .cmp(&q.run.ends.map(|e| e as u8))
        })
        .then_with(|| {
            let tails = |s: &Side<'_>| {
                let points = s.run.tails.iter().flatten();
                points
                    .map(|t| [t.distance.to_bits(), t.height.to_bits()])
                    .collect::<Vec<_>>()
            };
            tails(p).cmp(&tails(q))
        })
}

/// Items by the integer cell of a point.
#[derive(Default)]
pub(crate) struct Grid(BTreeMap<(i64, i64), Vec<usize>>);

impl Grid {
    fn cell(c: f64) -> i64 {
        (c / CELL_SIZE).floor() as i64
    }

    pub(crate) fn insert(&mut self, at: P, item: usize) {
        let key = (Self::cell(at[0]), Self::cell(at[1]));
        self.0.entry(key).or_default().push(item);
    }

    /// Puts `item` in every cell the box meets.
    fn cover(&mut self, min: P, max: P, item: usize) {
        for x in Self::cell(min[0])..=Self::cell(max[0]) {
            for z in Self::cell(min[1])..=Self::cell(max[1]) {
                self.0.entry((x, z)).or_default().push(item);
            }
        }
    }

    /// The items of every cell the box meets.
    pub(crate) fn within(&self, min: P, max: P) -> impl Iterator<Item = usize> {
        (Self::cell(min[0])..=Self::cell(max[0])).flat_map(move |x| {
            self.0
                .range((x, Self::cell(min[1]))..=(x, Self::cell(max[1])))
                .flat_map(|(_, items)| items.iter().copied())
        })
    }

    fn at(&self, p: P) -> &[usize] {
        self.0
            .get(&(Self::cell(p[0]), Self::cell(p[1])))
            .map_or(&[], Vec::as_slice)
    }
}

/// The box of two points, `margin` wider all round.
pub(crate) fn around(p: P, q: P, margin: f64) -> (P, P) {
    (
        [p[0].min(q[0]) - margin, p[1].min(q[1]) - margin],
        [p[0].max(q[0]) + margin, p[1].max(q[1]) + margin],
    )
}

/// Whether `run` lies within `keeper`, on the same line.
fn covers(keeper: &Side<'_>, run: &Side<'_>, config: &CoverConfig) -> bool {
    let long = keeper.length();
    angle_between(keeper.out, run.out) <= f64::from(config.join_angle_deg) + SLACK
        && [run.a, run.b].into_iter().all(|p| {
            let d = sub(p, keeper.a);
            let t = dot(d, keeper.along);
            t >= -ABSORB_SLACK
                && t <= long + ABSORB_SLACK
                && dot(d, keeper.out).abs() <= f64::from(config.join_offset) + SLACK
                && (keeper.floor_near(p) - run.floor_near(p)).abs()
                    <= f64::from(config.step_height) + SLACK
        })
}

/// The runs as sides in value order, without those that lie within another.
pub(crate) fn absorb<'a>(runs: &[&'a Run], config: &CoverConfig) -> Vec<Side<'a>> {
    let mut sides: Vec<Side<'a>> = runs
        .iter()
        .enumerate()
        .map(|(i, &run)| Side::new(i, run))
        .collect();
    sides.sort_by(by_value);
    let mut longest: Vec<usize> = (0..sides.len()).collect();
    longest.sort_by(|&i, &j| {
        sides[j]
            .length()
            .total_cmp(&sides[i].length())
            .then(i.cmp(&j))
    });
    let mut kept = Grid::default();
    let mut dropped = vec![false; sides.len()];
    for i in longest {
        let keeper = kept
            .at(sides[i].a)
            .iter()
            .copied()
            .find(|&k| covers(&sides[k], &sides[i], config));
        if let Some(k) = keeper {
            // The longest go first, so nothing was absorbed into this one: it brings its own.
            let own = std::mem::take(&mut sides[i].sources);
            sides[k].sources.extend(own);
            dropped[i] = true;
        } else {
            let margin = f64::from(config.join_offset) + ABSORB_SLACK;
            let (min, max) = around(sides[i].a, sides[i].b, margin);
            kept.cover(min, max, i);
        }
    }
    let mut dropped = dropped.into_iter();
    sides.retain(|_| !dropped.next().unwrap_or(false));
    sides
}

/// How well `next` continues `run` at its right end: `(|gap|, out of line, angle)`, or `None`.
fn continuation(run: &Side<'_>, next: &Side<'_>, config: &CoverConfig) -> Option<(f64, f64, f64)> {
    let angle = angle_between(run.out, next.out);
    if angle > f64::from(config.join_angle_deg) + SLACK {
        return None;
    }
    let mean = unit(add(run.along, next.along, 1.0));
    let normal = outward_of(mean);
    if dot(sub(next.a, run.a), mean) <= 0.0 || dot(sub(next.b, run.b), mean) <= 0.0 {
        return None;
    }
    let d = sub(next.a, run.b);
    let gap = dot(d, mean);
    if gap > f64::from(config.join_gap) + SLACK {
        return None;
    }
    let blocked = run.run.ends[1] == End::Blocked || next.run.ends[0] == End::Blocked;
    if blocked && gap > BLOCKED_GAP {
        return None;
    }
    // The two lines, compared half way across the gap or the overlap.
    let half = gap * 0.5;
    let slope = |s: &Side<'_>| dot(s.along, normal) / dot(s.along, mean);
    let apart = (dot(d, normal) + (half - gap) * slope(next) - half * slope(run)).abs();
    if apart > f64::from(config.join_offset) + SLACK {
        return None;
    }
    let joint = add(run.b, mean, half);
    let step = (run.floor_near(joint) - next.floor_near(joint)).abs();
    (step <= f64::from(config.step_height) + SLACK).then_some((gap.abs(), apart, angle))
}

/// Whether two sides can act on each other in the join: one covers the other, one continues the
/// other, or one has an end near enough the other's for the side to go on around a curve.
pub(crate) fn related(p: &Side<'_>, q: &Side<'_>, config: &CoverConfig) -> bool {
    [(p, q), (q, p)].into_iter().any(|(a, b)| {
        covers(a, b, config)
            || continuation(a, b, config).is_some()
            || turns_into(a, b, 0, config)
            || turns_into(a, b, 1, config)
    })
}

/// How far from a side's left end [`link`] looks for the next one.
fn link_margin(side: &Side<'_>, config: &CoverConfig) -> f64 {
    // How far a side may drift off its neighbour per metre of overlap.
    let drift = f64::from(config.join_angle_deg).to_radians();
    f64::from(config.join_gap) + f64::from(config.join_offset) + drift * side.length()
}

/// The box of a side such that those of two [`related`] sides meet. A side is found by its left
/// end through whole cells, so it may lie up to a cell outside the other's margin.
pub(crate) fn index_box(side: &Side<'_>, config: &CoverConfig) -> (P, P) {
    let margin = link_margin(side, config)
        .max(f64::from(config.join_offset) + ABSORB_SLACK)
        .max(TURN_REACH);
    // The added cell is spare: the pair tests already need the two runs that near.
    around(side.a, side.b, margin + CELL_SIZE)
}

/// For each side the one that continues it, the best pairs first.
fn link(sides: &[Side<'_>], config: &CoverConfig) -> Vec<Option<usize>> {
    let mut lefts = Grid::default();
    for (i, side) in sides.iter().enumerate() {
        lefts.insert(side.a, i);
    }
    let mut pairs = Vec::new();
    for (i, side) in sides.iter().enumerate() {
        let (min, max) = around(side.a, side.b, link_margin(side, config));
        for j in lefts.within(min, max) {
            if i == j {
                continue;
            }
            if let Some((gap, apart, angle)) = continuation(side, &sides[j], config) {
                pairs.push((gap, apart, angle, i, j));
            }
        }
    }
    pairs.sort_by(|p, q| {
        p.0.total_cmp(&q.0)
            .then(p.1.total_cmp(&q.1))
            .then(p.2.total_cmp(&q.2))
            .then(p.3.cmp(&q.3))
            .then(p.4.cmp(&q.4))
    });
    let mut next = vec![None; sides.len()];
    let mut led = vec![false; sides.len()];
    for (.., i, j) in pairs {
        if next[i].is_none() && !led[j] {
            next[i] = Some(j);
            led[j] = true;
        }
    }
    next
}

/// The line a group's places lie on.
pub(crate) struct Line {
    /// The first side's left end.
    pub(crate) origin: P,
    pub(crate) along: P,
    pub(crate) out: P,
    /// How far out from `origin` a body stands.
    pub(crate) stand: f64,
}

/// The line from the first left end of `group` to its last right end, and how far the standing
/// distances about it spread. `None` when a side is turned too far from it.
fn line_of(sides: &[Side<'_>], group: &[usize], config: &CoverConfig) -> Option<(Line, f64)> {
    let origin = sides[group[0]].a;
    let (along, out) = if let [only] = group {
        (sides[*only].along, sides[*only].out)
    } else {
        let along = unit(sub(sides[group[group.len() - 1]].b, origin));
        (along, outward_of(along))
    };
    let (mut low, mut high) = (f64::INFINITY, f64::NEG_INFINITY);
    for side in group.iter().map(|&i| &sides[i]) {
        if angle_between(side.along, along) > f64::from(config.join_angle_deg) + SLACK {
            return None;
        }
        for sample in &side.run.samples {
            let distance = dot(sub(side.point(sample.s), origin), out) + f64::from(sample.offset);
            low = low.min(distance);
            high = high.max(distance);
        }
    }
    let line = Line {
        origin,
        along,
        out,
        stand: high + f64::from(config.join_offset),
    };
    Some((line, high - low))
}

/// Consecutive sides of a chain that share one straight line.
pub(crate) struct Group {
    pub(crate) sides: Vec<usize>,
    pub(crate) line: Line,
    /// The group the chain comes from, and the one it goes on to.
    pub(crate) before: Option<usize>,
    pub(crate) after: Option<usize>,
}

/// Every chain, from its left end or a loop's lowest side, cut where it stops being straight.
pub(crate) fn groups(sides: &[Side<'_>], config: &CoverConfig) -> Vec<Group> {
    let next = link(sides, config);
    let mut led = vec![false; sides.len()];
    for &j in next.iter().flatten() {
        led[j] = true;
    }
    let mut seen = vec![false; sides.len()];
    let mut groups: Vec<Group> = Vec::new();
    for closed in [false, true] {
        for head in 0..sides.len() {
            if seen[head] || (!closed && led[head]) {
                continue;
            }
            let mut chain = Vec::new();
            let mut at = Some(head);
            while let Some(i) = at.filter(|&i| !seen[i]) {
                seen[i] = true;
                chain.push(i);
                at = next[i];
            }
            let first = groups.len();
            let mut start = 0;
            while start < chain.len() {
                let Some((mut line, _)) = line_of(sides, &chain[start..=start], config) else {
                    break;
                };
                let mut end = start + 1;
                while end < chain.len() {
                    match line_of(sides, &chain[start..=end], config) {
                        Some((longer, spread))
                            if spread <= f64::from(config.join_offset) + SLACK =>
                        {
                            line = longer;
                            end += 1;
                        }
                        _ => break,
                    }
                }
                groups.push(Group {
                    sides: chain[start..end].to_vec(),
                    line,
                    before: (groups.len() > first).then(|| groups.len() - 1),
                    after: None,
                });
                start = end;
            }
            let last = groups.len() - 1;
            for (i, group) in groups.iter_mut().enumerate().take(last).skip(first) {
                group.after = Some(i + 1);
            }
            if closed {
                groups[first].before = Some(last);
                groups[last].after = Some(first);
            }
        }
    }
    groups
}
