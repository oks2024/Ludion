//! The `centers_in_frustum` microbenchmark: a box selection over 2,000 soldiers under a perspective
//! camera, against projecting every centre.
//!
//! Ignored by default so CI stays fast; run it explicitly, in release:
//!
//! ```text
//! cargo test -p ludion-spatial --release --test spatial3d_frustum_bench -- --ignored --nocapture
//! ```
//!
//! There is deliberately no `budgets/*.toml` entry: those files gate `ProfileReport` keys produced
//! by `ludion profile` or a game's `--profile`, and a crate microbench produces none. The precedent
//! is `spatial3d_bench.rs`: an inline asserted sub-budget, [`FRUSTUM_BUDGET_MS`]. The wall-clock
//! spans are observation-only and never feed sim state.

use std::time::{Duration, Instant};

use ludion_core::rng::DeterministicRng;
use ludion_spatial::spatial3d::{Filter, Frustum, Handle, Index3d, Item, Volume};

/// Sub-budget, in milliseconds, for one full-screen `centers_in_frustum` over 2,000 items: about 3x
/// the release median (0.042 ms; brute force 0.023 ms, small rect 0.007 ms), rounded up.
/// Provisional — measured on an unpinned M5 laptop, 2026-12-04; pinned M4 / RTX 3090 figures owed.
const FRUSTUM_BUDGET_MS: f64 = 0.13;

const WARMUP: usize = 10;
const MEASURED: usize = 60;
const ITEMS: u32 = 2_000;
const ASPECT: f32 = 16.0 / 9.0;
const EYE: [f32; 3] = [100.0, 100.0, -20.0];
const TARGET: [f32; 3] = [100.0, 0.0, 100.0];
/// `1 / tan(25°)`: a 50° vertical field of view.
const COT_HALF_FOV: f32 = 2.144_507;

type M4 = [[f32; 4]; 4];

#[allow(clippy::disallowed_methods)]
fn now() -> Instant {
    Instant::now()
}

#[allow(clippy::disallowed_methods)]
fn lap(start: Instant) -> Duration {
    start.elapsed()
}

fn median_ms(samples: &mut [Duration]) -> f64 {
    samples.sort_unstable();
    let mid = samples.len() / 2;
    let ms = |d: Duration| d.as_secs_f64() * 1_000.0;
    if samples.len() % 2 == 1 {
        ms(samples[mid])
    } else {
        (ms(samples[mid - 1]) + ms(samples[mid])) / 2.0
    }
}

fn sub3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn normalize(a: [f32; 3]) -> [f32; 3] {
    let len = dot3(a, a).sqrt();
    [a[0] / len, a[1] / len, a[2] / len]
}

/// The perspective camera of `tests/spatial3d_frustum.rs`, column-major.
fn camera() -> M4 {
    let f = normalize(sub3(TARGET, EYE));
    let s = normalize(cross(f, [0.0, 1.0, 0.0]));
    let u = cross(s, f);
    let view = [
        [s[0], u[0], -f[0], 0.0],
        [s[1], u[1], -f[1], 0.0],
        [s[2], u[2], -f[2], 0.0],
        [-dot3(s, EYE), -dot3(u, EYE), dot3(f, EYE), 1.0],
    ];
    let (near, far) = (0.1, 1_000.0);
    let r = far / (near - far);
    let proj = [
        [COT_HALF_FOV / ASPECT, 0.0, 0.0, 0.0],
        [0.0, COT_HALF_FOV, 0.0, 0.0],
        [0.0, 0.0, r, -1.0],
        [0.0, 0.0, r * near, 0.0],
    ];
    let mut out = [[0.0; 4]; 4];
    for (j, col) in out.iter_mut().enumerate() {
        for (i, v) in col.iter_mut().enumerate() {
            *v = (0..4).map(|k| proj[k][i] * view[j][k]).sum();
        }
    }
    out
}

fn project_in(m: M4, c: [f32; 3], lo: [f32; 2], hi: [f32; 2]) -> bool {
    let v = [c[0], c[1], c[2], 1.0];
    let clip = |r: usize| (0..4).map(|k| m[k][r] * v[k]).sum::<f32>();
    let w = clip(3);
    if w <= 1e-6 {
        return false;
    }
    let p = [clip(0) / w, clip(1) / w];
    (0..2).all(|i| lo[i] <= p[i] && p[i] <= hi[i])
}

fn rf(rng: &mut DeterministicRng, lo: f32, hi: f32) -> f32 {
    lo + rng.next_f32() * (hi - lo)
}

fn build_index() -> Index3d {
    let mut rng = DeterministicRng::new(0x0018);
    let mut index = Index3d::new();
    for i in 0..ITEMS {
        let center = [
            rf(&mut rng, 0.0, 200.0),
            rf(&mut rng, 0.0, 4.0),
            rf(&mut rng, 0.0, 200.0),
        ];
        index.push(Item {
            handle: Handle::slot(i, 0),
            volume: Volume::Sphere {
                center,
                radius: 0.4,
            },
            layers: 1 << (i % 2),
        });
    }
    index.build();
    index
}

fn brute(
    index: &Index3d,
    m: M4,
    lo: [f32; 2],
    hi: [f32; 2],
    filter: &Filter,
    out: &mut Vec<Handle>,
) {
    out.clear();
    for item in index.items() {
        if item.layers & filter.layers != 0 && project_in(m, item.volume.center(), lo, hi) {
            out.push(item.handle);
        }
    }
    out.sort_unstable();
}

/// Median ms of the query and of brute force over the rect, asserting they agree every iteration.
fn arm(index: &Index3d, m: M4, lo: [f32; 2], hi: [f32; 2]) -> (f64, f64, usize) {
    let filter = Filter::new(3);
    let (mut query, mut oracle) = (Vec::new(), Vec::new());
    let mut query_times = Vec::with_capacity(MEASURED);
    let mut brute_times = Vec::with_capacity(MEASURED);
    for i in 0..WARMUP + MEASURED {
        let start = now();
        let frustum = Frustum::from_clip_rect(m, lo, hi).unwrap();
        index.centers_in_frustum(
            &frustum,
            &filter,
            |item| project_in(m, item.volume.center(), lo, hi),
            &mut query,
        );
        let query_time = lap(start);
        let start = now();
        brute(index, m, lo, hi, &filter, &mut oracle);
        let brute_time = lap(start);
        assert_eq!(query, oracle, "query differs from brute force");
        if i >= WARMUP {
            query_times.push(query_time);
            brute_times.push(brute_time);
        }
    }
    (
        median_ms(&mut query_times),
        median_ms(&mut brute_times),
        query.len(),
    )
}

#[test]
#[ignore = "benchmark: run explicitly in release with --ignored --nocapture"]
fn centers_in_frustum_fits_the_sub_budget() {
    let index = build_index();
    let m = camera();
    let (small, small_brute, small_n) = arm(&index, m, [-0.2, -0.2], [0.25, 0.25]);
    let (full, full_brute, full_n) = arm(&index, m, [-1.0, -1.0], [1.0, 1.0]);
    println!("{ITEMS} items, perspective camera, medians of {MEASURED}:");
    println!(
        "small rect (~5%, {small_n} selected)  query {small:.4} ms  brute {small_brute:.4} ms"
    );
    println!("full screen ({full_n} selected)       query {full:.4} ms  brute {full_brute:.4} ms");
    println!("full-screen budget {FRUSTUM_BUDGET_MS} ms");
    assert!(
        full <= FRUSTUM_BUDGET_MS,
        "full-screen median {full:.4} ms exceeds the {FRUSTUM_BUDGET_MS} ms sub-budget"
    );
}
