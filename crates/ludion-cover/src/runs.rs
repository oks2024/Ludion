//! From solids to runs: the units, their neighbourhoods, the stations along each piece.

use ludion_core::ids::EntityId;
use ludion_core::math::{cos, sin_cos, tan};
use ludion_core::par;

use crate::sides::pieces;
use crate::station::{Stand, Station, clearance};
use crate::{CoverConfig, CoverSolid, CoverWorld, SideSegment, SolidSource};

/// The side of the square cells a large solid is cut into, on world lines at its multiples.
///
/// # Example
/// ```
/// assert_eq!(ludion_cover::CELL, 16.0);
/// ```
pub const CELL: f32 = 16.0;
/// Solids are sliced at heights that are multiples of this.
///
/// # Example
/// ```
/// use ludion_cover::{CELL, SLICE_STEP};
///
/// // A cell is a whole number of slices, so a world moved by cells is sliced at the same places.
/// assert_eq!(CELL % SLICE_STEP, 0.0);
/// ```
pub const SLICE_STEP: f32 = 0.25;
/// How near the end of a side a station comes: one on the end itself would only graze it.
///
/// # Example
/// ```
/// assert_eq!(ludion_cover::EDGE, 0.005);
/// ```
pub const EDGE: f32 = 0.005;
/// How closely the place where a run's profile changes is found.
pub(crate) const BISECT: f32 = 1e-3;
/// How far past a radius a tail looks.
const TAIL_OVER: f32 = 2.0 * BISECT;
/// A change of `floor + height`, or of an opening's top, worth a sample on both sides.
pub(crate) const TOP_STEP: f32 = 0.05;
/// The farthest a floor may lie from the plane of the floor next to it and still be the same
/// surface: an even ramp costs no extra station, and every step or crease is found.
pub(crate) const FLOOR_STEP: f32 = 0.01;
/// Slack in deciding whether a slice has a floor to serve.
const FLOOR_SLACK: f32 = 1e-3;

/// One piece of work: a whole solid, or one cell of a large one.
///
/// # Example
/// ```
/// use ludion_cover::Unit;
///
/// let whole = Unit { solid: 0, cell: None };
/// assert!(whole.cell.is_none());
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unit {
    /// Index into [`CoverWorld::solids`].
    pub solid: usize,
    /// The cell `[x, z]`, which covers `CELL * cell .. CELL * (cell + 1)`; `None` for the whole
    /// solid.
    pub cell: Option<[i32; 2]>,
}

/// An opening in the protection, in metres above the local floor.
///
/// # Example
/// ```
/// use ludion_cover::Gap;
///
/// let window = Gap { bottom: 1.0, top: Some(2.0) };
/// assert!(window.top.is_some());
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Gap {
    /// Where it starts.
    pub bottom: f32,
    /// Where it ends, or `None` when it is open to the top of the scan.
    pub top: Option<f32>,
}

/// What one station of a run found.
///
/// # Example
/// ```
/// use ludion_cover::Sample;
///
/// let sample = Sample { s: 0.0, floor: 0.0, rise: 0.0, offset: 0.4, height: 1.0, opening: None };
/// assert_eq!(sample.floor + sample.height, 1.0);
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    /// Metres from the run's `a` towards its `b`.
    pub s: f32,
    /// The floor's height, in the run's frame.
    pub floor: f32,
    /// How much the floor there climbs per metre away from the side, from its normal.
    pub rise: f32,
    /// How far out from the side the body stands.
    pub offset: f32,
    /// How high above the floor the protection goes.
    pub height: f32,
    /// The opening that ends it, `None` when it reaches the top of the scan.
    pub opening: Option<Gap>,
}

/// The protection a little past a run's end, along its line. It says nothing about standing there.
///
/// # Example
/// ```
/// use ludion_cover::Tail;
///
/// let past = Tail { distance: 0.4, height: 0.0 };
/// assert!(past.height < 0.8);
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tail {
    /// Metres past the end's sample.
    pub distance: f32,
    /// How high the protection goes there, above that sample's floor.
    pub height: f32,
}

/// Why a run ends.
///
/// # Example
/// ```
/// use ludion_cover::End;
///
/// assert_ne!(End::Corner, End::Cut);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// The side ends.
    Corner,
    /// The side goes on but protects too little.
    Exposed,
    /// Something leaves no room for the body.
    Blocked,
    /// There is no floor, or one too steep.
    Ledge,
    /// The floor moves to another slice's heights, or the distance a body stands at would spread
    /// over more than `join_offset` along the run. The next run goes on from there.
    Band,
    /// The unit's border, not a real end.
    Cut,
}

/// A straight stretch of one solid's side where a body can stand and is protected.
///
/// # Example
/// ```
/// use ludion_cover::{CoverConfig, End, all_runs};
/// // `Wall` is a world of one 4 m wall on a flat floor (`doc/wall.rs`).
/// # include!(concat!(env!("CARGO_MANIFEST_DIR"), "/doc/wall.rs"));
/// # fn main() {
/// let runs = all_runs(&Wall([wall([0.0; 3])]), &CoverConfig::default());
/// let front = runs.iter().find(|r| r.outward == [0.0, 1.0]).unwrap();
/// // In the world, `a` is at `origin + a`; the body stands `offset` out from there.
/// assert!((front.origin[0] + front.a[0] + 1.995).abs() < 1e-4);
/// assert!((front.samples[0].offset - 0.4).abs() < 1e-4);
/// assert_eq!(front.ends, [End::Corner; 2]);
/// # }
/// ```
#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    /// The solid's entity.
    pub entity: EntityId,
    /// What `a`, `b` and each sample's floor are measured from.
    pub origin: [f32; 3],
    /// The left end of the side, `[x, z]`, seen by a body facing the solid.
    pub a: [f32; 2],
    /// The right end.
    pub b: [f32; 2],
    /// Horizontal unit normal out of the solid.
    pub outward: [f32; 2],
    /// The profile, by ascending `s`, the two ends included.
    pub samples: Vec<Sample>,
    /// Why it ends at `a` and at `b`.
    pub ends: [End; 2],
    /// Past an end that is [`Ledge`](End::Ledge) or [`Blocked`](End::Blocked), the protection out
    /// to one [`radius`](CoverConfig::radius) past its sample (and 2 mm more), by ascending
    /// distance, a change found as between stations. Empty at any other end.
    pub tails: [Vec<Tail>; 2],
}

/// How far beyond a unit's box, along `x`, `y` and `z`, anything it looks at can be.
///
/// A unit's runs depend on the config, the posed geometry of its solid, and the posed geometry of
/// the solids whose box meets the unit's box widened by this. Nothing else.
///
/// Sideways it is the farthest a probe goes from a side (a body standing clear of the most
/// overhanging one, or [`depth`](CoverConfig::depth) behind it), plus a radius and 5 cm; up and
/// down, the scan height plus the lowest level and one slice. A run's [`tails`](Run::tails) go one
/// radius along the side and stay within it.
///
/// # Example
/// ```
/// use ludion_cover::{CoverConfig, reach};
///
/// let [x, y, z] = reach(&CoverConfig::default());
/// assert!(x == z && x > 2.0 && y > 3.0);
/// ```
pub fn reach(config: &CoverConfig) -> [f32; 3] {
    let tilt = config.max_face_tilt_deg.to_radians();
    let (sin, cos) = (sin_cos(tilt).0, cos(tilt));
    // The farthest a standing point is from its side: under an overhang, or, with tall levels,
    // off the foot of a face that leans back.
    let overhang = clearance(config, -tilt, f32::INFINITY);
    let slope =
        (config.lowest() * 0.5 + SLICE_STEP * 0.5) * tan(tilt) + config.radius * (1.0 - sin) / cos;
    let stand = overhang.max(slope);
    let side =
        (stand + 2.0 * config.join_offset + config.radius).max(config.depth) + config.radius + 0.05;
    let up = config.scan_height() + config.lowest() + SLICE_STEP;
    [side, up, side]
}

fn cell_of(c: f32) -> i32 {
    (c / CELL).floor() as i32
}

/// The units of solid `solid`: one, or, for a solid wider than [`CELL`] in `x` or `z`, one for
/// each cell of its box that a face of it no flatter than the tilt limit can meet
/// ([`CoverWorld::side_cells`]), by `x` then `z`.
///
/// # Panics
/// If `solid` is not an index of the world's solids.
///
/// # Example
/// ```
/// use ludion_cover::{CoverConfig, units};
/// // `Wall` is a world of one 4 m wall on a flat floor (`doc/wall.rs`).
/// # include!(concat!(env!("CARGO_MANIFEST_DIR"), "/doc/wall.rs"));
/// # fn main() {
/// let found = units(&Wall([wall([0.0; 3])]), 0, &CoverConfig::default());
/// assert_eq!(found.len(), 1);
/// assert!(found[0].cell.is_none());
/// # }
/// ```
pub fn units<W: CoverWorld>(world: &W, solid: usize, config: &CoverConfig) -> Vec<Unit> {
    let CoverSolid { min, max, .. } = world.solids()[solid];
    if max[0] - min[0] <= CELL && max[2] - min[2] <= CELL {
        return vec![Unit { solid, cell: None }];
    }
    let spans = [(min[0], max[0]), (min[2], max[2])].map(|(a, b)| cell_of(a)..=cell_of(b));
    let cells = match world.side_cells(solid, config.max_face_tilt_deg) {
        Some(cells) => cells
            .into_iter()
            .filter(|cell| (0..2).all(|k| spans[k].contains(&cell[k])))
            .collect(),
        None => spans[0]
            .clone()
            .flat_map(|x| spans[1].clone().map(move |z| [x, z]))
            .collect::<Vec<_>>(),
    };
    cells
        .into_iter()
        .map(|cell| Unit {
            solid,
            cell: Some(cell),
        })
        .collect()
}

/// The multiple of [`CELL`] nearest `c`, halves up so that a shift by a cell shifts the answer.
pub(crate) fn to_cell(c: f32) -> f32 {
    (c / CELL + 0.5).floor() * CELL
}

/// The origin of a unit's frame, from the geometry alone.
fn origin_of(solid: &CoverSolid, cell: Option<[i32; 2]>) -> [f32; 3] {
    let centre: [f32; 3] = std::array::from_fn(|i| to_cell((solid.min[i] + solid.max[i]) * 0.5));
    match cell {
        Some([x, z]) => [x as f32 * CELL, centre[1], z as f32 * CELL],
        None => centre,
    }
}

/// The box of a unit: its solid's, cut to its cell.
pub(crate) fn unit_box(solid: &CoverSolid, cell: Option<[i32; 2]>) -> ([f32; 3], [f32; 3]) {
    let (mut min, mut max) = (solid.min, solid.max);
    if let Some([x, z]) = cell {
        for (axis, cell) in [(0, x), (2, z)] {
            min[axis] = min[axis].max(cell as f32 * CELL);
            max[axis] = max[axis].min((cell + 1) as f32 * CELL);
        }
    }
    (min, max)
}

/// Whether the box of `solid` meets the box `min..max` widened by `reach`.
pub(crate) fn meets(min: [f32; 3], max: [f32; 3], reach: [f32; 3], solid: &CoverSolid) -> bool {
    (0..3).all(|k| solid.min[k] <= max[k] + reach[k] && solid.max[k] >= min[k] - reach[k])
}

/// The indices of the solids a unit's runs depend on, ascending.
fn neighbourhood(solids: &[CoverSolid], unit: Unit, config: &CoverConfig) -> Vec<usize> {
    let (min, max) = unit_box(&solids[unit.solid], unit.cell);
    let reach = reach(config);
    (0..solids.len())
        .filter(|&i| meets(min, max, reach, &solids[i]))
        .collect()
}

/// Whether `point` is inside the closed mesh `solid`: in all four level directions the nearest
/// side exists and faces away. One open direction, or a sheet seen from its front, is enough to be
/// outside.
fn inside<S: SolidSource>(source: &S, solid: usize, point: [f32; 3]) -> bool {
    let CoverSolid { min, max, .. } = source.solid(solid);
    if !(0..3).all(|k| point[k] >= min[k] && point[k] <= max[k]) {
        return false;
    }
    let at = [point[0], point[2]];
    let mut segments: Vec<SideSegment> = Vec::new();
    [(0, 1.0), (0, -1.0), (1, 1.0), (1, -1.0f32)]
        .into_iter()
        .all(|(axis, sign)| {
            let other = 1 - axis;
            // Past the solid's own edge: `axis` 0 is `x`, 1 is `z`.
            let edge = if sign > 0.0 { max } else { min }[axis * 2] + sign;
            let mut low = at;
            let mut high = at;
            low[axis] = at[axis].min(edge);
            high[axis] = at[axis].max(edge);
            source.slice(solid, point[1], low, high, &mut segments);
            let mut nearest: Option<(f32, f32)> = None;
            for s in &segments {
                let span = s.b[other] - s.a[other];
                if span == 0.0 {
                    continue;
                }
                let t = (at[other] - s.a[other]) / span;
                if !(0.0..=1.0).contains(&t) {
                    continue;
                }
                let distance = (s.a[axis] + (s.b[axis] - s.a[axis]) * t - at[axis]) * sign;
                if distance >= 0.0 && nearest.is_none_or(|(d, _)| distance < d) {
                    nearest = Some((distance, s.outward[axis] * sign));
                }
            }
            nearest.is_some_and(|(_, facing)| facing > 0.0)
        })
}

type Tested = (f32, Result<Stand, End>);

/// Whether the plane of the floor under `a` misses the floor under `b`.
fn off_plane(a: &Stand, b: &Stand) -> bool {
    let [dx, dz] = [b.ground[0] - a.ground[0], b.ground[1] - a.ground[1]];
    let plane = a.floor - (a.normal[0] * dx + a.normal[2] * dz) / a.normal[1];
    (plane - b.floor).abs() > FLOOR_STEP
}

/// Whether a body stands so differently at two stations that there must be one between them.
fn far_apart(config: &CoverConfig, a: &Stand, b: &Stand) -> bool {
    (a.offset - b.offset).abs() > config.join_offset * 0.5
}

/// Whether two protected heights over one floor differ enough that the place between matters.
fn heights_differ(config: &CoverConfig, a: f32, b: f32) -> bool {
    (a - b).abs() > TOP_STEP
        || config.levels.iter().any(|l| {
            let least = config.least(l);
            (a >= least) != (b >= least)
        })
}

/// Pushes the points between `a` and `b` that find every change there, in order.
fn bisect_tail(
    config: &CoverConfig,
    at: &impl Fn(f32) -> Tail,
    a: Tail,
    b: Tail,
    out: &mut Vec<Tail>,
) {
    if b.distance - a.distance <= BISECT || !heights_differ(config, a.height, b.height) {
        return;
    }
    let middle = at((a.distance + b.distance) * 0.5);
    bisect_tail(config, at, a, middle, out);
    out.push(middle);
    bisect_tail(config, at, middle, b, out);
}

/// The protection from `from` out to one radius along `sign`, over the floor of the end's sample.
/// It looks [`TAIL_OVER`] farther, so that a solid which leaves the body no room, and therefore
/// stands one radius from the last station to within a millimetre or two, is met and not grazed.
fn tail<S: SolidSource>(station: &Station<'_, S>, from: f32, sign: f32, end: &Sample) -> Vec<Tail> {
    let config = station.config;
    let at = |distance: f32| Tail {
        distance,
        height: station
            .protection(from + sign * distance, end.offset, end.floor)
            .0,
    };
    let count = (config.radius / config.station_spacing).ceil().max(1.0) as u32;
    let mut out = Vec::new();
    let mut last = Tail {
        distance: 0.0,
        height: end.height,
    };
    for k in 1..=count {
        let next = at((config.radius + TAIL_OVER) * (k as f32 / count as f32));
        bisect_tail(config, &at, last, next, &mut out);
        out.push(next);
        last = next;
    }
    out
}

/// Whether two neighbouring stations differ enough that the place between them matters.
fn differ(config: &CoverConfig, a: &Result<Stand, End>, b: &Result<Stand, End>) -> bool {
    match (a, b) {
        (Ok(a), Ok(b)) => {
            let opening = |s: &Stand| s.opening.map(|g| g.top.is_some());
            let top = |s: &Stand| s.opening.and_then(|g| g.top).map(|top| s.floor + top);
            off_plane(a, b)
                || off_plane(b, a)
                || (a.floor + a.height - (b.floor + b.height)).abs() > TOP_STEP
                || opening(a) != opening(b)
                || config.levels.iter().any(|l| {
                    let least = config.least(l);
                    (a.height >= least) != (b.height >= least)
                })
                || far_apart(config, a, b)
                || top(a)
                    .zip(top(b))
                    .is_some_and(|(a, b)| (a - b).abs() > TOP_STEP)
        }
        (Err(_), Err(_)) => false,
        _ => true,
    }
}

/// Pushes the two sides of every change between `a` and `b`, in order.
fn bisect<S: SolidSource>(station: &Station<'_, S>, a: Tested, b: Tested, out: &mut Vec<Tested>) {
    if !differ(station.config, &a.1, &b.1) {
        return;
    }
    if b.0 - a.0 <= BISECT {
        out.push(a);
        out.push(b);
        return;
    }
    let s = (a.0 + b.0) * 0.5;
    let middle = (s, station.test(s));
    // An offset that changes evenly differs between `a` and `b` and nowhere finer, so the
    // middle is kept for its own sake.
    if let (Ok(a), Ok(b)) = (&a.1, &b.1)
        && far_apart(station.config, a, b)
    {
        out.push(middle);
    }
    bisect(station, a, middle, out);
    bisect(station, middle, b, out);
}

/// Every station of a piece: the even ones and those about each change.
fn stations<S: SolidSource>(station: &Station<'_, S>) -> Vec<Tested> {
    let piece = station.piece;
    let first = if piece.cut[0] { 0.0 } else { EDGE };
    let last = piece.length - if piece.cut[1] { 0.0 } else { EDGE };
    if last <= first {
        return Vec::new();
    }
    let count = ((last - first) / station.config.station_spacing)
        .ceil()
        .max(1.0) as u32;
    let even: Vec<Tested> = (0..=count)
        .map(|i| {
            let s = first + (last - first) * (i as f32 / count as f32);
            (s, station.test(s))
        })
        .collect();
    let mut all = Vec::with_capacity(even.len());
    for pair in even.windows(2) {
        all.push(pair[0]);
        bisect(station, pair[0], pair[1], &mut all);
    }
    all.extend(even.last().copied());
    all.sort_by(|a, b| a.0.total_cmp(&b.0));
    all.dedup_by(|a, b| a.0 == b.0);
    all
}

/// The maximal rows of passing stations of one piece, as runs.
fn runs_of<S: SolidSource>(
    station: &Station<'_, S>,
    entity: EntityId,
    origin: [f32; 3],
    out: &mut Vec<Run>,
) {
    let config = station.config;
    let piece = station.piece;
    let tested = stations(station);
    let joined = |a: &Tested, b: &Tested| match (&a.1, &b.1) {
        (Ok(a), Ok(b)) => (a.floor - b.floor).abs() <= config.step_height,
        _ => false,
    };
    let offset = |t: &Tested| t.1.map_or(0.0, |stand| stand.offset);
    let mut start = 0;
    // Whether the row before this one was cut for how far its offsets spread.
    let mut split = false;
    while start < tested.len() {
        if tested[start].1.is_err() {
            start += 1;
            continue;
        }
        let mut end = start + 1;
        let (mut low, mut high) = (offset(&tested[start]), offset(&tested[start]));
        let mut spread = false;
        while end < tested.len() && joined(&tested[end - 1], &tested[end]) {
            let next = offset(&tested[end]);
            (low, high) = (low.min(next), high.max(next));
            if high - low > config.join_offset {
                spread = true;
                break;
            }
            end += 1;
        }
        let (first, last) = (tested[start].0, tested[end - 1].0);
        let samples: Vec<Sample> = tested[start..end]
            .iter()
            .filter_map(|(s, stand)| stand.ok().map(|stand| (s, stand)))
            .map(|(s, stand)| Sample {
                s: s - first,
                floor: stand.floor,
                rise: -(stand.normal[0] * piece.outward[0] + stand.normal[2] * piece.outward[1])
                    / stand.normal[1],
                offset: stand.offset,
                height: stand.height,
                opening: stand.opening,
            })
            .collect();
        // At the end of the piece it is the piece's own end; inside, what failed next to it, or
        // the drop or rise that split two passing rows.
        let reason = |neighbour: Option<&Tested>, cut: bool| match neighbour {
            Some((_, Err(why))) => *why,
            Some((_, Ok(_))) => End::Ledge,
            None if cut => End::Cut,
            None => End::Corner,
        };
        let ends = [
            if split {
                End::Band
            } else {
                reason(start.checked_sub(1).map(|i| &tested[i]), piece.cut[0])
            },
            if spread {
                End::Band
            } else {
                reason(tested.get(end), piece.cut[1])
            },
        ];
        // A row cut for its spread shares its last station with the next, so that no hole opens,
        // unless the two sides of the cut are as good as one place.
        let shares = spread && end - 1 > start && tested[end].0 - last > 2.0 * BISECT;
        start = if shares { end - 1 } else { end };
        split = spread;
        if last - first < BISECT {
            continue;
        }
        let middle = samples[samples.len() / 2];
        let body = station.point(
            first + middle.s,
            middle.offset + config.join_offset,
            middle.floor + (config.step_height + config.height) * 0.5,
        );
        let source = station.source;
        let buried =
            (0..source.solid_count()).any(|i| source.solid(i).hollow && inside(source, i, body));
        if !buried {
            let past = |end: usize, from: f32, sign: f32, sample: Option<&Sample>| match sample {
                Some(sample) if matches!(ends[end], End::Ledge | End::Blocked) => {
                    tail(station, from, sign, sample)
                }
                _ => Vec::new(),
            };
            let tails = [
                past(0, first, -1.0, samples.first()),
                past(1, last, 1.0, samples.last()),
            ];
            out.push(Run {
                entity,
                origin,
                a: piece.point(first),
                b: piece.point(last),
                outward: piece.outward,
                samples,
                ends,
                tails,
            });
        }
    }
}

/// The runs of one unit, by slice height and along the outline. Empty for a solid that offers
/// none. Everything in them is relative to their `origin`.
///
/// # Panics
/// If `unit.solid` is not an index of the world's solids.
///
/// # Example
/// ```
/// use ludion_cover::{CoverConfig, unit_runs, units};
/// // `Wall` is a world of one 4 m wall on a flat floor (`doc/wall.rs`).
/// # include!(concat!(env!("CARGO_MANIFEST_DIR"), "/doc/wall.rs"));
/// # fn main() {
/// let world = Wall([wall([0.0; 3])]);
/// let config = CoverConfig::default();
/// let unit = units(&world, 0, &config)[0];
/// let runs = unit_runs(&world, unit, &config);
/// assert_eq!(runs.len(), 4); // one along each side
/// # }
/// ```
pub fn unit_runs<W: CoverWorld>(world: &W, unit: Unit, config: &CoverConfig) -> Vec<Run> {
    let solids = world.solids();
    let mut runs = Vec::new();
    if !solids[unit.solid].offers {
        return runs;
    }
    let origin = origin_of(&solids[unit.solid], unit.cell);
    let picks = neighbourhood(solids, unit, config);
    let Ok(own) = picks.binary_search(&unit.solid) else {
        return runs;
    };
    let source = world.local(origin, &picks);
    // Every number from here on is the source's, so it does not depend on where the world is.
    let solid = source.solid(own);
    let cell = unit.cell.map(|_| ([0.0; 2], [CELL; 2]));
    let (mut min, mut max) = (solid.min, solid.max);
    if let Some((low, high)) = cell {
        for (axis, k) in [(0, 0), (2, 1)] {
            min[axis] = min[axis].max(low[k]);
            max[axis] = max[axis].min(high[k]);
        }
    }
    let reach = reach(config);
    let mut floors = Vec::new();
    source.floor_heights(
        std::array::from_fn(|i| min[i] - reach[i]),
        std::array::from_fn(|i| max[i] + reach[i]),
        config.max_slope_deg,
        &mut floors,
    );
    // The cell, or a whole solid's box and a centimetre over for the rounding between it and
    // its faces.
    let (low, high) = cell.unwrap_or((
        [solid.min[0] - 0.01, solid.min[2] - 0.01],
        [solid.max[0] + 0.01, solid.max[2] + 0.01],
    ));
    let mut segments = Vec::new();
    let first = (solid.min[1] / SLICE_STEP).ceil() as i32;
    let last = (solid.max[1] / SLICE_STEP).floor() as i32;
    for k in first..=last {
        let height = k as f32 * SLICE_STEP;
        let band = height - config.lowest() * 0.5 - SLICE_STEP * 0.5;
        let served = floors
            .iter()
            .any(|f| f[1] >= band - FLOOR_SLACK && f[0] <= band + SLICE_STEP + FLOOR_SLACK);
        if !served {
            continue;
        }
        source.slice(own, height, low, high, &mut segments);
        for piece in pieces(&segments, cell, config) {
            let station = Station {
                source: &source,
                config,
                piece,
                cut_at: height,
                top: solid.max[1],
            };
            runs_of(&station, solid.entity, origin, &mut runs);
        }
    }
    runs
}

/// The runs of every offering solid, in the order of the solids and then of their cells, worked on
/// [`ludion_core::par`]'s threads. The answer does not depend on how many there are.
///
/// # Example
/// ```
/// use ludion_cover::{CoverConfig, all_runs};
/// // `Wall` is a world of one 4 m wall on a flat floor (`doc/wall.rs`).
/// # include!(concat!(env!("CARGO_MANIFEST_DIR"), "/doc/wall.rs"));
/// # fn main() {
/// let runs = all_runs(&Wall([wall([0.0; 3])]), &CoverConfig::default());
/// let longest = runs.iter().map(|r| r.samples.last().unwrap().s).fold(0.0, f32::max);
/// assert!((longest - 3.99).abs() < 1e-4);
/// # }
/// ```
pub fn all_runs<W: CoverWorld>(world: &W, config: &CoverConfig) -> Vec<Run> {
    let solids = world.solids();
    let work: Vec<Unit> = (0..solids.len())
        .filter(|&i| solids[i].offers)
        .flat_map(|i| units(world, i, config))
        .collect();
    par::par_map_chunks(&work, 4, |_, chunk| {
        chunk
            .iter()
            .flat_map(|&unit| unit_runs(world, unit, config))
            .collect::<Vec<_>>()
    })
    .concat()
}
