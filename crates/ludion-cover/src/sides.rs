//! The straight pieces of one solid's outline at one height: cut to a cell, chained, merged.

use std::cmp::Reverse;
use std::collections::BTreeMap;

use ludion_core::math::{atan2, cos, sqrt};

use crate::{CoverConfig, SideSegment};

/// The turn between neighbouring facets past which they are not one curve.
const CURVE_TURN_DEG: f32 = 35.0;
/// The most one piece of a curve turns.
const PIECE_TURN_DEG: f32 = 60.0;
/// The farthest a piece of a curve strays from its chord.
const PIECE_SAG: f32 = 0.15;
/// A clipped segment shorter than this only touched the border.
const SLIVER: f32 = 1e-5;

type P = [f32; 2];

fn sub(a: P, b: P) -> P {
    [a[0] - b[0], a[1] - b[1]]
}
fn dot(a: P, b: P) -> f32 {
    a[0] * b[0] + a[1] * b[1]
}
fn length(v: P) -> f32 {
    sqrt(dot(v, v))
}
/// The unit vector from `a` to `b`, or zero when they coincide.
fn heading(a: P, b: P) -> P {
    let d = sub(b, a);
    let l = length(d);
    if l > 0.0 {
        [d[0] / l, d[1] / l]
    } else {
        [0.0; 2]
    }
}
/// The unit normal to the left of the direction `u`, out of the solid.
fn outward_of(u: P) -> P {
    [-u[1], u[0]]
}
/// How far `p` is from the line through `a` along the unit `u`, positive outward.
fn across(p: P, a: P, u: P) -> f32 {
    dot(sub(p, a), outward_of(u))
}
/// The angle between two directions, in degrees.
fn angle_between(u: P, v: P) -> f32 {
    atan2((u[0] * v[1] - u[1] * v[0]).abs(), dot(u, v)).to_degrees()
}
fn bits(p: P) -> [u32; 2] {
    p.map(f32::to_bits)
}

/// A straight stretch of a side: `length` metres from `a`, its left end seen from outside, along
/// the unit `along`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Piece {
    pub(crate) a: P,
    pub(crate) along: P,
    pub(crate) outward: P,
    pub(crate) length: f32,
    pub(crate) tilt_deg: f32,
    /// Whether each end is the cell's border and not the side's own end.
    pub(crate) cut: [bool; 2],
}

impl Piece {
    pub(crate) fn point(&self, s: f32) -> P {
        [self.a[0] + self.along[0] * s, self.a[1] + self.along[1] * s]
    }
}

#[derive(Clone, Copy, Debug)]
struct Facet {
    a: P,
    b: P,
    tilt: f32,
    cut: [bool; 2],
}

impl Facet {
    fn heading(&self) -> P {
        heading(self.a, self.b)
    }
}

/// `a..b` cut to the cell, `None` when it is not the cell's. Every crossing is interpolated from
/// the end with the lower coordinate, so two cells get the same point. A segment lying on a border
/// is the next cell's when the border is this one's maximum.
fn clip(mut facet: Facet, min: P, max: P) -> Option<Facet> {
    for k in 0..2 {
        if facet.a[k] == facet.b[k] && !(facet.a[k] >= min[k] && facet.a[k] < max[k]) {
            return None;
        }
        for (bound, side) in [(min[k], -1.0f32), (max[k], 1.0)] {
            let beyond = |p: P| side * (p[k] - bound) > 0.0;
            let (a_out, b_out) = (beyond(facet.a), beyond(facet.b));
            if a_out && b_out {
                return None;
            }
            if !(a_out || b_out) {
                continue;
            }
            let (low, high) = if facet.a[k] < facet.b[k] {
                (facet.a, facet.b)
            } else {
                (facet.b, facet.a)
            };
            let t = (bound - low[k]) / (high[k] - low[k]);
            let mut on = [0.0; 2];
            on[k] = bound;
            on[1 - k] = low[1 - k] + (high[1 - k] - low[1 - k]) * t;
            if a_out {
                (facet.a, facet.cut[0]) = (on, true);
            } else {
                (facet.b, facet.cut[1]) = (on, true);
            }
        }
    }
    let cut = facet.cut[0] || facet.cut[1];
    (!cut || length(sub(facet.b, facet.a)) > SLIVER).then_some(facet)
}

/// The segments of a slice that are the cell's and not too tilted.
fn facets(segments: &[SideSegment], cell: Option<(P, P)>, config: &CoverConfig) -> Vec<Facet> {
    let straight = cos(config.join_angle_deg.to_radians()) - 1e-6;
    let mut kept = Vec::new();
    let mut dropped = Vec::new();
    for segment in segments {
        let whole = Facet {
            a: segment.a,
            b: segment.b,
            tilt: segment.tilt_deg,
            cut: [false; 2],
        };
        match cell.map_or(Some(whole), |(min, max)| clip(whole, min, max)) {
            Some(facet) => kept.push(facet),
            None => dropped.push(whole),
        }
    }
    // A side that goes straight on from a point of the border is cut there too.
    if let Some((min, max)) = cell {
        let border = |p: P| (0..2).any(|k| p[k] == min[k] || p[k] == max[k]);
        for facet in &mut kept {
            let u = facet.heading();
            let (a, b) = (facet.a, facet.b);
            let on = |end: P| dropped.iter().filter(move |d| d.a == end || d.b == end);
            if border(a) {
                facet.cut[0] |= on(a).any(|d| d.b == a && dot(d.heading(), u) >= straight);
            }
            if border(b) {
                facet.cut[1] |= on(b).any(|d| d.a == b && dot(d.heading(), u) >= straight);
            }
        }
    }
    kept.retain(|f| f.tilt.abs() <= config.max_face_tilt_deg + 1e-3 && f.a != f.b);
    kept
}

/// The facets in outline order: each chain, and whether it closes. Two facets are neighbours when
/// the end of one is bit for bit the start of the other; where several are, the straightest wins.
fn chains(facets: &[Facet]) -> Vec<(Vec<Facet>, bool)> {
    let mut starts: BTreeMap<[u32; 2], Vec<usize>> = BTreeMap::new();
    for (i, facet) in facets.iter().enumerate() {
        starts.entry(bits(facet.a)).or_default().push(i);
    }
    let mut links = Vec::new();
    for (i, facet) in facets.iter().enumerate() {
        for &j in starts.get(&bits(facet.b)).into_iter().flatten() {
            if i != j {
                links.push((dot(facet.heading(), facets[j].heading()), i, j));
            }
        }
    }
    links.sort_by(|p, q| q.0.total_cmp(&p.0).then(p.1.cmp(&q.1)).then(p.2.cmp(&q.2)));
    let mut next = vec![None; facets.len()];
    let mut led = vec![false; facets.len()];
    for (_, i, j) in links {
        if next[i].is_none() && !led[j] {
            next[i] = Some(j);
            led[j] = true;
        }
    }
    let mut seen = vec![false; facets.len()];
    let mut chains = Vec::new();
    // Open chains from their heads, then what is left, which are loops.
    for closed in [false, true] {
        for head in 0..facets.len() {
            if seen[head] || (!closed && led[head]) {
                continue;
            }
            let mut chain = Vec::new();
            let mut at = Some(head);
            while let Some(i) = at.filter(|&i| !seen[i]) {
                seen[i] = true;
                chain.push(facets[i]);
                at = next[i];
            }
            chains.push((chain, closed));
        }
    }
    chains
}

fn chord(facets: &[Facet]) -> (P, P, P) {
    let a = facets[0].a;
    let b = facets[facets.len() - 1].b;
    (a, b, heading(a, b))
}

/// The length-weighted tilt.
fn tilt_of(facets: &[Facet]) -> f32 {
    let (mut sum, mut total) = (0.0, 0.0);
    for f in facets {
        let l = length(sub(f.b, f.a));
        sum += f.tilt * l;
        total += l;
    }
    if total > 0.0 { sum / total } else { 0.0 }
}

/// Whether every vertex is within `limit` of the chord's line.
fn near_chord(facets: &[Facet], limit: f32) -> bool {
    let (a, _, u) = chord(facets);
    facets.iter().all(|f| across(f.b, a, u).abs() <= limit)
}

fn one_straight_piece(facets: &[Facet], config: &CoverConfig) -> bool {
    let (a, b, u) = chord(facets);
    let turn = cos(config.join_angle_deg.to_radians()) - 1e-6;
    let tilt = tilt_of(facets);
    length(sub(b, a)) > 0.0
        && facets.iter().all(|f| {
            dot(f.heading(), u) >= turn && (f.tilt - tilt).abs() <= config.join_angle_deg + 1e-3
        })
        && near_chord(facets, config.join_offset + 1e-5)
}

/// `facets` as ranges, each grown while it stays one straight piece.
fn straight_merge(facets: &[Facet], config: &CoverConfig) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut start = 0;
    while start < facets.len() {
        let mut end = start + 1;
        while end < facets.len() && one_straight_piece(&facets[start..=end], config) {
            end += 1;
        }
        ranges.push((start, end));
        start = end;
    }
    ranges
}

/// The piece along the chord of `facets`, its line moved out to the outermost vertex.
fn piece(facets: &[Facet]) -> Option<Piece> {
    let (a, b, u) = chord(facets);
    let long = length(sub(b, a));
    if long <= 0.0 {
        return None;
    }
    let out = outward_of(u);
    let reach = facets.iter().fold(0.0f32, |m, f| m.max(across(f.b, a, u)));
    Some(Piece {
        a: [a[0] + out[0] * reach, a[1] + out[1] * reach],
        along: u,
        outward: out,
        length: long,
        tilt_deg: tilt_of(facets),
        cut: [facets[0].cut[0], facets[facets.len() - 1].cut[1]],
    })
}

/// Grows a piece of a curve to the chain's own extent along it, by at most `radius` an end and
/// never past a cut: a thin pillar hides more than one facet.
fn widen(piece: &mut Piece, chain: &[Facet], radius: f32) {
    let project = |p: P| dot(sub(p, piece.a), piece.along);
    let (mut low, mut high) = (0.0f32, piece.length);
    for f in chain {
        low = low.min(project(f.a)).min(project(f.b));
        high = high.max(project(f.a)).max(project(f.b));
    }
    low = low.max(-radius);
    high = high.min(piece.length + radius);
    for f in chain {
        for (end, cut) in [(f.a, f.cut[0]), (f.b, f.cut[1])] {
            if cut {
                let at = project(end);
                if at <= 0.0 {
                    low = low.max(at);
                } else if at >= piece.length {
                    high = high.min(at);
                }
            }
        }
    }
    if piece.cut[0] {
        low = 0.0;
    }
    if piece.cut[1] {
        high = piece.length;
    }
    piece.a = piece.point(low);
    piece.length = high - low;
}

/// Splits the facets `row` of `chain` into the fewest, then most even, groups that each turn and
/// stray little enough. `turns[i]` is the turn from facet `i` to the one after it.
fn curve_groups(chain: &[Facet], turns: &[f32], row: (usize, usize)) -> Vec<(usize, usize)> {
    let n = chain.len();
    // Half the turn at each end belongs to the group, when the curve goes on there.
    let half = |i: usize| {
        let turn = turns.get(i % n).copied().unwrap_or(180.0);
        if turn < CURVE_TURN_DEG {
            turn * 0.5
        } else {
            0.0
        }
    };
    let (first, end) = row;
    let count = end - first;
    let mut best: Vec<(usize, usize, usize)> = vec![(0, 0, 0)];
    // The ways to end a group at `i`, as (groups, sum of squares, where it starts, its turn).
    let mut ways: Vec<(usize, usize, Reverse<usize>, f32)> = Vec::new();
    for i in 1..=count {
        ways.clear();
        let mut inner = 0.0;
        for j in (0..i).rev() {
            let (from, to) = (first + j, first + i);
            if j + 1 < i {
                inner += turns[from];
            }
            if inner > PIECE_TURN_DEG {
                break;
            }
            let turn = inner + half(from + n - 1) + half(to - 1);
            let squares = best[j].1 + (i - j) * (i - j);
            ways.push((best[j].0 + 1, squares, Reverse(j), turn));
        }
        // How far a group strays is dear to ask, so the cheapest ways are asked first and the
        // first that fits wins. Of two that cost the same, the later start does.
        let found = loop {
            let cheapest = (0..ways.len()).min_by_key(|&k| (ways[k].0, ways[k].1, ways[k].2));
            let Some(k) = cheapest else {
                break (usize::MAX, usize::MAX, i - 1);
            };
            let (groups, squares, Reverse(j), turn) = ways.swap_remove(k);
            let fits = j + 1 == i
                || (turn <= PIECE_TURN_DEG + 1e-2
                    && near_chord(&chain[first + j..first + i], PIECE_SAG));
            if fits {
                break (groups, squares, j);
            }
        };
        best.push(found);
    }
    let mut groups = Vec::new();
    let mut i = count;
    while i > 0 {
        let j = best[i].2;
        groups.push((first + j, first + i));
        i = j;
    }
    groups.reverse();
    groups
}

/// Turns one chain into pieces: straight ones, then the short facets of a curve regrouped.
fn pieces_of(mut chain: Vec<Facet>, closed: bool, config: &CoverConfig, out: &mut Vec<Piece>) {
    let n = chain.len();
    let turn =
        |chain: &[Facet], i: usize| angle_between(chain[i].heading(), chain[(i + 1) % n].heading());
    if closed {
        // Start at the first break, so that no piece is split by where the loop was entered.
        let apart = |i: usize| {
            let j = (i + n - 1) % n;
            turn(&chain, j) > config.join_angle_deg
                || (chain[i].tilt - chain[j].tilt).abs() > config.join_angle_deg
        };
        if let Some(start) = (0..n).find(|&i| apart(i)) {
            chain.rotate_left(start);
        }
    }
    let mut ranges = straight_merge(&chain, config);
    let short = |chain: &[Facet], (i, j): (usize, usize)| {
        let (a, b, _) = chord(&chain[i..j]);
        length(sub(b, a)) < config.min_width
    };
    // Whether the piece at `k` and the one before it are one row of a curve.
    let linked = |chain: &[Facet], ranges: &[(usize, usize)], k: usize| {
        let before = ranges[(k + ranges.len() - 1) % ranges.len()];
        short(chain, before)
            && short(chain, ranges[k])
            && turn(chain, before.1 - 1) < CURVE_TURN_DEG
    };
    if closed && let Some(k) = (0..ranges.len()).find(|&k| !linked(&chain, &ranges, k)) {
        let shift = ranges[k].0;
        chain.rotate_left(shift);
        ranges.rotate_left(k);
        for range in &mut ranges {
            let size = range.1 - range.0;
            range.0 = (range.0 + n - shift) % n;
            range.1 = range.0 + size;
        }
    }
    let turns: Vec<f32> = (0..if closed { n } else { n - 1 })
        .map(|i| turn(&chain, i))
        .collect();
    let mut k = 0;
    while k < ranges.len() {
        let mut last = k + 1;
        while last < ranges.len() && linked(&chain, &ranges, last) {
            last += 1;
        }
        if last - k < 2 {
            let (i, j) = ranges[k];
            out.extend(piece(&chain[i..j]));
        } else {
            let row = (ranges[k].0, ranges[last - 1].1);
            for (i, j) in curve_groups(&chain, &turns, row) {
                let (a, b, _) = chord(&chain[i..j]);
                let kept =
                    piece(&chain[i..j]).filter(|_| length(sub(b, a)) >= config.min_width * 0.5);
                if let Some(mut grown) = kept {
                    widen(&mut grown, &chain, config.radius);
                    out.push(grown);
                } else {
                    let group = &chain[i..j];
                    let left = straight_merge(group, config);
                    out.extend(left.iter().filter_map(|&(i, j)| piece(&group[i..j])));
                }
            }
        }
        k = last;
    }
}

/// The pieces of one slice of a solid, cut to `cell` when the solid is cut.
pub(crate) fn pieces(
    segments: &[SideSegment],
    cell: Option<(P, P)>,
    config: &CoverConfig,
) -> Vec<Piece> {
    let mut out = Vec::new();
    for (chain, closed) in chains(&facets(segments, cell, config)) {
        pieces_of(chain, closed, config, &mut out);
    }
    out
}
