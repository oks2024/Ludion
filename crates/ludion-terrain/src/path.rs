//! Path geometry: nearest-point queries, water level and the reference line of a path step.

use crate::document::{PathProfile, TerrainPath};
use crate::grid::HeightGrid;
use ludion_core::math::sqrt;

/// A polyline with cumulative arc length.
pub(crate) struct PathGeom {
    points: Vec<[f32; 2]>,
    arc: Vec<f32>,
    /// The full core width in metres.
    pub width: f32,
    /// The falloff beyond the core in metres.
    pub bank: f32,
    pub profile: PathProfile,
    water: Option<Vec<f32>>,
    buckets: Option<Buckets>,
}

/// The fewest grid spacings a bucket spans.
const MIN_BUCKET_SPACINGS: f32 = 8.0;

/// A uniform grid over the terrain listing, per cell, the segments within `far` of it.
struct Buckets {
    origin: [f32; 2],
    side: f32,
    count: [u32; 2],
    far: f32,
    /// `cell << 32 | segment`, sorted: only occupied cells cost memory.
    entries: Vec<u64>,
}

impl Buckets {
    fn new(points: &[[f32; 2]], reach: f32, extent: [f32; 2], spacing: f32) -> Self {
        // The margin keeps every distance a consumer can tell apart strictly inside `far`.
        let far = reach + (reach * 1e-3).max(spacing);
        let side = far.max(MIN_BUCKET_SPACINGS * spacing);
        let origin = [-extent[0] / 2.0, -extent[1] / 2.0];
        let count = extent.map(|e| (e / side) as u32 + 1);
        let mut entries = Vec::new();
        for (i, pair) in points.windows(2).enumerate() {
            let (a, b) = (pair[0], pair[1]);
            let (ex, ez) = (b[0] - a[0], b[1] - a[1]);
            // Pieces no longer than a cell, so a long diagonal does not fill its bounding box.
            let pieces = (sqrt(ex * ex + ez * ez) / side).ceil().max(1.0) as u32;
            let at = |k: u32| {
                let t = k as f32 / pieces as f32;
                [a[0] + t * ex, a[1] + t * ez]
            };
            for k in 0..pieces {
                let (p, q) = (at(k), at(k + 1));
                let cells = |axis: usize| {
                    let lo = (p[axis].min(q[axis]) - far - origin[axis]) / side;
                    let hi = (p[axis].max(q[axis]) + far - origin[axis]) / side;
                    let last = count[axis] - 1;
                    (hi >= 0.0 && lo <= count[axis] as f32)
                        .then(|| (lo.max(0.0) as u32).min(last)..=(hi as u32).min(last))
                };
                let (Some(xs), Some(zs)) = (cells(0), cells(1)) else {
                    continue;
                };
                for z in zs {
                    for x in xs.clone() {
                        entries.push(u64::from(z * count[0] + x) << 32 | i as u64);
                    }
                }
            }
        }
        entries.sort_unstable();
        entries.dedup();
        Self {
            origin,
            side,
            count,
            far,
            entries,
        }
    }

    /// The segments that may lie within `far` of `(x, z)`, in ascending order.
    fn segments(&self, x: f32, z: f32) -> impl Iterator<Item = usize> + '_ {
        let cell = |v: f32, axis: usize| {
            (((v - self.origin[axis]) / self.side).max(0.0) as u32).min(self.count[axis] - 1)
        };
        let key = u64::from(cell(z, 1) * self.count[0] + cell(x, 0));
        let start = self.entries.partition_point(|&e| e >> 32 < key);
        self.entries[start..]
            .iter()
            .take_while(move |&&e| e >> 32 == key)
            .map(|&e| e as u32 as usize)
    }
}

impl PathGeom {
    /// `reach` is the farthest distance [`nearest`](Self::nearest) must resolve over a terrain of
    /// `extent`; `None` for a path no query will read.
    pub fn new(path: &TerrainPath, reach: Option<f32>, extent: [f32; 2], spacing: f32) -> Self {
        let mut arc = Vec::with_capacity(path.points.len());
        let mut total = 0.0f32;
        for (i, p) in path.points.iter().enumerate() {
            if i > 0 {
                let q = path.points[i - 1];
                let (dx, dz) = (p[0] - q[0], p[1] - q[1]);
                total += sqrt(dx * dx + dz * dz);
            }
            arc.push(total);
        }
        Self {
            points: path.points.clone(),
            arc,
            width: path.width,
            bank: path.bank(),
            profile: path.profile(),
            water: path.water.clone(),
            buckets: reach.map(|reach| Buckets::new(&path.points, reach, extent, spacing)),
        }
    }

    /// The centreline's length in metres.
    pub fn length(&self) -> f32 {
        self.arc.last().copied().unwrap_or(0.0)
    }

    /// The distance to the centreline and the arc position of the nearest point, ties to the lower
    /// segment. `(x, z)` is on the terrain; farther than the reach the distance is infinite.
    pub fn nearest(&self, x: f32, z: f32) -> (f32, f32) {
        let Some(buckets) = &self.buckets else {
            return (f32::INFINITY, 0.0);
        };
        let (d, at) = self.nearest_of(buckets.segments(x, z), x, z);
        if d > buckets.far {
            (f32::INFINITY, 0.0)
        } else {
            (d, at)
        }
    }

    /// [`nearest`](Self::nearest) over the given segments, which must be ascending.
    fn nearest_of(&self, segments: impl Iterator<Item = usize>, x: f32, z: f32) -> (f32, f32) {
        let mut best = f32::INFINITY;
        let mut at = 0.0f32;
        for i in segments {
            let (a, b) = (self.points[i], self.points[i + 1]);
            let (ex, ez) = (b[0] - a[0], b[1] - a[1]);
            let len2 = ex * ex + ez * ez;
            let (px, pz) = (x - a[0], z - a[1]);
            let t = if len2 > 0.0 {
                ((px * ex + pz * ez) / len2).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let (dx, dz) = (px - t * ex, pz - t * ez);
            let d2 = dx * dx + dz * dz;
            if d2 < best {
                best = d2;
                at = self.arc[i] + t * (self.arc[i + 1] - self.arc[i]);
            }
        }
        (sqrt(best), at)
    }

    /// The centreline point at arc position `s`.
    fn position(&self, s: f32) -> [f32; 2] {
        let last = self.points.len() - 1;
        let i = self.arc[1..].partition_point(|&end| end < s).min(last - 1);
        let span = self.arc[i + 1] - self.arc[i];
        let t = if span > 0.0 {
            ((s - self.arc[i]) / span).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let (a, b) = (self.points[i], self.points[i + 1]);
        [a[0] + t * (b[0] - a[0]), a[1] + t * (b[1] - a[1])]
    }

    /// Whether the path declares a water level.
    pub fn has_water(&self) -> bool {
        self.water.is_some()
    }

    /// The water level at arc position `s`: one value is constant, one per point is linear
    /// between the two points that bracket `s`.
    pub fn water_at(&self, s: f32) -> f32 {
        let Some(levels) = &self.water else {
            return 0.0;
        };
        if levels.len() < 2 || levels.len() != self.points.len() {
            return levels.first().copied().unwrap_or(0.0);
        }
        let last = levels.len() - 1;
        let i = self.arc[1..].partition_point(|&end| end < s).min(last - 1);
        let span = self.arc[i + 1] - self.arc[i];
        let t = if span > 0.0 {
            ((s - self.arc[i]) / span).clamp(0.0, 1.0)
        } else {
            0.0
        };
        levels[i] + t * (levels[i + 1] - levels[i])
    }

    /// The cross-section factor at distance `d` from the centreline, for `d <= width / 2`.
    pub fn cross_section(&self, d: f32) -> f32 {
        let half = self.width / 2.0;
        match self.profile {
            PathProfile::Flat => 1.0,
            PathProfile::Round => {
                let r = d / half;
                sqrt((1.0 - r * r).max(0.0))
            }
            PathProfile::V => 1.0 - d / half,
        }
    }
}

/// The ground height along a path, sampled every `spacing` metres and box-averaged along the arc.
pub(crate) struct Reference {
    spacing: f32,
    values: Vec<f32>,
}

impl Reference {
    /// Samples `ground` along `path`'s centreline.
    pub fn new(path: &PathGeom, ground: &HeightGrid) -> Self {
        let spacing = ground.spacing();
        let count = (path.length() / spacing).ceil() as usize + 1;
        let raw: Vec<f32> = (0..count)
            .map(|i| {
                let [x, z] = path.position((i as f32 * spacing).min(path.length()));
                ground.sample_clamped(x, z)
            })
            .collect();
        let radius = (path.width / 2.0 + path.bank) / spacing;
        let k = (radius.round() as usize).max(1);
        // Prefix sums make the average cost the same for any window.
        let mut total = 0.0f64;
        let prefix: Vec<f64> = std::iter::once(0.0)
            .chain(raw.iter().map(|&v| {
                total += f64::from(v);
                total
            }))
            .collect();
        let values = (0..count)
            .map(|i| {
                let (lo, hi) = (i.saturating_sub(k), i.saturating_add(k).min(count - 1));
                ((prefix[hi + 1] - prefix[lo]) / (hi - lo + 1) as f64) as f32
            })
            .collect();
        Self { spacing, values }
    }

    /// The reference height at arc position `s`.
    pub fn at(&self, s: f32) -> f32 {
        let f = s / self.spacing;
        let i = (f.floor() as usize).min(self.values.len() - 1);
        let j = (i + 1).min(self.values.len() - 1);
        let t = (f - i as f32).clamp(0.0, 1.0);
        self.values[i] + t * (self.values[j] - self.values[i])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ludion_texgen::hash::mix;

    /// A value in `[-1, 1]` from a seed and an index.
    fn random(seed: u64, i: u64) -> f32 {
        (mix(seed, i) >> 40) as f32 / (1u64 << 23) as f32 - 1.0
    }

    #[test]
    fn bucketed_queries_equal_the_brute_force_within_reach() {
        let extent = [128.0, 96.0];
        for (seed, reach) in [(1u64, 0.5f32), (2, 6.0), (3, 20.0), (4, 300.0)] {
            // Points run past the terrain's edge, and one is repeated (a zero-length segment).
            let mut points: Vec<[f32; 2]> = (0..40u64)
                .map(|i| [random(seed, 2 * i) * 90.0, random(seed, 2 * i + 1) * 70.0])
                .collect();
            points.insert(7, points[7]);
            let path = TerrainPath {
                name: "p".into(),
                points,
                width: 1.0,
                bank: None,
                profile: None,
                water: None,
            };
            let geom = PathGeom::new(&path, Some(reach), extent, 0.5);
            let (mut near, mut far) = (0, 0);
            for iz in 0..=192 {
                for ix in 0..=256 {
                    let (x, z) = (ix as f32 * 0.5 - 64.0, iz as f32 * 0.5 - 48.0);
                    let brute = geom.nearest_of(0..path.points.len() - 1, x, z);
                    let found = geom.nearest(x, z);
                    if brute.0 <= reach {
                        assert_eq!(found, brute, "seed {seed} at {x}, {z}");
                        near += 1;
                    } else {
                        assert!(found == brute || found.0 == f32::INFINITY);
                        far += 1;
                    }
                }
            }
            // Forty random segments leave nothing out of reach once it is large.
            assert!(near > 0 && (far > 0 || reach > 10.0), "seed {seed}");
        }
    }
}
