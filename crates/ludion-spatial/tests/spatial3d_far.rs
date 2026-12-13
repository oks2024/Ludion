//! `Index3d` at ±50 km: rays, overlaps and frusta equal a brute force over the stored values, and
//! equal the origin's answers. Every input lies on a 1/256 m grid, the `f32` spacing at 50 km, so
//! each place holds the same scene bit for bit and any difference is the query's own arithmetic.

use ludion_spatial::spatial3d::{Filter, Frustum, Handle, Index3d, Item, Volume};

/// The origin first: every place is compared with it.
const PLACES: [[f32; 3]; 9] = [
    [0.0, 0.0, 0.0],
    [49_999.713, 0.0, 0.0],
    [-49_999.713, 0.0, 0.0],
    [0.0, 49_999.713, 0.0],
    [0.0, -49_999.713, 0.0],
    [0.0, 0.0, 49_999.713],
    [0.0, 0.0, -49_999.713],
    [49_999.713, 10_000.37, -49_999.713],
    [-49_152.0, -10_000.37, 49_152.0],
];

const ITEMS: u32 = 2_000;
const QUERIES: usize = 400;
const GRID: f32 = 256.0;

fn snap(v: f32) -> f32 {
    (v * GRID).round() / GRID
}

struct Rng(u64);

impl Rng {
    fn unit(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 40) as f32 / (1u64 << 24) as f32
    }
    fn vec(&mut self, half: f32) -> [f32; 3] {
        [0; 3].map(|_| snap((self.unit() * 2.0 - 1.0) * half))
    }
    fn length(&mut self, lo: f32, hi: f32) -> f32 {
        snap(lo + self.unit() * (hi - lo))
    }
}

fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

/// `p - base` in f64, exact for f32 inputs.
fn rel(p: [f32; 3], base: [f32; 3]) -> [f64; 3] {
    [0, 1, 2].map(|i| f64::from(p[i]) - f64::from(base[i]))
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// The `f32` spacing at the farthest coordinate of `base`.
fn ulp(base: [f32; 3]) -> f64 {
    let far = base.map(f32::abs).into_iter().fold(1.0, f32::max);
    f64::from(far.next_up()) - f64::from(far)
}

fn scene(base: [f32; 3], rng: &mut Rng) -> Vec<Item> {
    (0..ITEMS)
        .map(|i| {
            let at = add(base, rng.vec(20.0));
            let volume = if i % 2 == 0 {
                Volume::Sphere {
                    center: at,
                    radius: rng.length(0.0625, 1.0),
                }
            } else {
                let half = [0; 3].map(|_| rng.length(0.0625, 1.0));
                Volume::Aabb {
                    min: add(at, half.map(|h| -h)),
                    max: add(at, half),
                }
            };
            Item {
                handle: Handle::slot(i, 0),
                volume,
                layers: 1,
            }
        })
        .collect()
}

/// Whether the item reaches within `r` of `p`, which is relative to `base`.
fn overlaps_sphere(item: &Item, base: [f32; 3], p: [f64; 3], r: f64) -> bool {
    match item.volume {
        Volume::Sphere { center, radius } => {
            let c = rel(center, base);
            let d = [0, 1, 2].map(|i| p[i] - c[i]);
            let reach = r + f64::from(radius);
            dot(d, d) <= reach * reach
        }
        Volume::Aabb { min, max } => {
            let (min, max) = (rel(min, base), rel(max, base));
            let d = [0, 1, 2].map(|i| p[i] - p[i].clamp(min[i], max[i]));
            dot(d, d) <= r * r
        }
    }
}

fn overlaps_box(item: &Item, base: [f32; 3], lo: [f64; 3], hi: [f64; 3]) -> bool {
    match item.volume {
        Volume::Sphere { center, radius } => {
            let c = rel(center, base);
            let d = [0, 1, 2].map(|i| c[i] - c[i].clamp(lo[i], hi[i]));
            dot(d, d) <= f64::from(radius) * f64::from(radius)
        }
        Volume::Aabb { min, max } => {
            let (min, max) = (rel(min, base), rel(max, base));
            (0..3).all(|i| min[i] <= hi[i] && max[i] >= lo[i])
        }
    }
}

/// The fraction of `d` at which the segment from `o` first touches the item.
fn segment_hit(item: &Item, base: [f32; 3], o: [f64; 3], d: [f64; 3]) -> Option<f64> {
    let t = match item.volume {
        Volume::Sphere { center, radius } => {
            let c = rel(center, base);
            let m = [0, 1, 2].map(|i| o[i] - c[i]);
            let (a, b) = (dot(d, d), dot(m, d));
            let q = dot(m, m) - f64::from(radius) * f64::from(radius);
            if q <= 0.0 {
                0.0
            } else if b > 0.0 || b * b < a * q {
                return None;
            } else {
                (-b - (b * b - a * q).sqrt()) / a
            }
        }
        Volume::Aabb { min, max } => {
            let (min, max) = (rel(min, base), rel(max, base));
            let (mut enter, mut leave) = (0.0f64, f64::INFINITY);
            for i in 0..3 {
                if d[i] == 0.0 {
                    if o[i] < min[i] || o[i] > max[i] {
                        return None;
                    }
                    continue;
                }
                let (a, b) = ((min[i] - o[i]) / d[i], (max[i] - o[i]) / d[i]);
                enter = enter.max(a.min(b));
                leave = leave.min(a.max(b));
            }
            if enter > leave {
                return None;
            }
            enter
        }
    };
    (t <= 1.0).then_some(t)
}

/// One place's answers: overlap and frustum sets, and each ray's handle and hit distance.
struct Answers {
    sets: Vec<Vec<Handle>>,
    casts: Vec<Option<(Handle, f64)>>,
}

/// Runs every query at `base`, asserting each against the brute force.
fn run(base: [f32; 3]) -> (Answers, f64) {
    let mut rng = Rng(0x1234_5678);
    let items = scene(base, &mut rng);
    let mut index = Index3d::new();
    for item in &items {
        index.push(*item);
    }
    index.build();
    let filter = Filter::new(1);
    let brute = |keep: &dyn Fn(&Item) -> bool| -> Vec<Handle> {
        items.iter().filter(|i| keep(i)).map(|i| i.handle).collect()
    };
    let mut answers = Answers {
        sets: Vec::new(),
        casts: Vec::new(),
    };
    let mut worst = 0.0f64;
    let mut found = Vec::new();
    for n in 0..QUERIES {
        let q = add(base, rng.vec(20.0));
        let r = rng.length(0.0625, 3.0);
        index.overlap_sphere(q, r, &filter, &mut found);
        let want = brute(&|i| overlaps_sphere(i, base, rel(q, base), f64::from(r)));
        assert_eq!(found, want, "{base:?}: sphere overlap {n}");
        answers.sets.push(found.clone());

        let half = [0; 3].map(|_| rng.length(0.0625, 3.0));
        let (lo, hi) = (add(q, half.map(|h| -h)), add(q, half));
        index.overlap_aabb(lo, hi, &filter, &mut found);
        let want = brute(&|i| overlaps_box(i, base, rel(lo, base), rel(hi, base)));
        assert_eq!(found, want, "{base:?}: box overlap {n}");
        answers.sets.push(found.clone());

        let from = add(base, rng.vec(20.0));
        let delta = rng.vec(40.0);
        let got = index.cast(from, delta, 0.0, &filter);
        let (o, d) = (rel(from, base), delta.map(f64::from));
        let best = items
            .iter()
            .filter_map(|i| Some((segment_hit(i, base, o, d)?, i.handle)))
            .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        let length = dot(d, d).sqrt();
        match (got, best) {
            (Some(hit), Some((t, handle))) => {
                let off = (f64::from(hit.t) - t).abs() * length;
                // Two items entered at the same distance may trade places.
                assert!(
                    hit.handle == handle || off <= ulp(base),
                    "{base:?}: ray {n} hit {:?}, brute force {handle:?}, {off} m apart",
                    hit.handle
                );
                worst = worst.max(off);
            }
            (None, None) => {}
            _ => panic!("{base:?}: ray {n} got {got:?}, brute force {best:?}"),
        }
        answers
            .casts
            .push(got.map(|h| (h.handle, f64::from(h.t) * length)));
    }

    // Slanted frusta: a box of half width `half` turned 45 degrees about y.
    let s = std::f32::consts::FRAC_1_SQRT_2;
    let normals = [
        [s, 0.0, s],
        [-s, 0.0, -s],
        [0.0, 1.0, 0.0],
        [0.0, -1.0, 0.0],
        [s, 0.0, -s],
        [-s, 0.0, s],
    ];
    for n in 0..100 {
        let mid = add(base, rng.vec(20.0));
        let half = rng.length(1.0, 8.0);
        let planes: Vec<[f32; 4]> = normals
            .iter()
            .map(|p| {
                let along = p[0] * mid[0] + p[1] * mid[1] + p[2] * mid[2];
                [p[0], p[1], p[2], half - along]
            })
            .collect();
        let frustum = Frustum::new(&planes).unwrap();
        // The stored planes are the truth for the brute force, so their own rounding is in it.
        let inside = |item: &Item| {
            let c = item.volume.center().map(f64::from);
            planes.iter().all(|p| {
                let p = p.map(f64::from);
                p[0] * c[0] + p[1] * c[1] + p[2] * c[2] + p[3] >= 0.0
            })
        };
        index.centers_in_frustum(&frustum, &filter, inside, &mut found);
        assert_eq!(found, brute(&inside), "{base:?}: frustum {n}");
        // Against the origin: only what is clear of every plane by more than the planes round.
        let m = rel(mid, base);
        let slack = 4.0 * ulp(base);
        let clear: Vec<Handle> = brute(&|item| {
            let c = rel(item.volume.center(), base);
            let d = [0, 1, 2].map(|i| c[i] - m[i]);
            let limit = f64::from(half) - slack;
            ((d[0] + d[2]) * f64::from(s)).abs() < limit
                && d[1].abs() < limit
                && ((d[0] - d[2]) * f64::from(s)).abs() < limit
        });
        for handle in &clear {
            assert!(
                found.contains(handle),
                "{base:?}: frustum {n} lost {handle:?}"
            );
        }
    }
    (answers, worst)
}

#[test]
fn queries_equal_brute_force_and_the_origin_at_every_place() {
    let (origin, _) = run(PLACES[0]);
    let hits = origin.casts.iter().flatten().count();
    let members: usize = origin.sets.iter().map(Vec::len).sum();
    assert!(
        hits > QUERIES / 4 && members > QUERIES,
        "too little to mean anything: {hits} hits, {members} members"
    );
    for base in PLACES {
        let (answers, worst) = run(base);
        assert!(answers.sets == origin.sets, "{base:?}: overlaps differ");
        let mut apart = 0.0f64;
        for (n, pair) in answers.casts.iter().zip(&origin.casts).enumerate() {
            match pair {
                (Some(a), Some(b)) => {
                    let off = (a.1 - b.1).abs();
                    assert!(
                        a.0 == b.0 || off <= ulp(base),
                        "{base:?}: ray {n} hits another item {off} m away"
                    );
                    apart = apart.max(off);
                }
                (None, None) => {}
                _ => panic!("{base:?}: ray {n} {pair:?}"),
            }
        }
        println!(
            "spatial3d {base:?} | ray vs brute {:.4} mm | ray vs origin {:.4} mm",
            worst * 1000.0,
            apart * 1000.0
        );
        // A grazing hit is ill-conditioned in `f32` at any place, the origin included.
        assert!(worst <= 0.001, "{base:?}: ray off by {worst} m");
        assert!(apart <= 0.000_05, "{base:?}: ray differs by {apart} m");
    }
}
