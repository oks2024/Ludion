//! The `select_in_screen_rect` microbenchmark: a box selection over 2,000 units under a perspective
//! and an orthographic camera, against the status quo — `world_to_pixel` on every unit, which
//! rebuilds the camera matrix on each call.
//!
//! Ignored by default so CI stays fast; run it explicitly, in release:
//!
//! ```text
//! cargo test -p ludion --release --test box_select_bench -- --ignored --nocapture
//! ```
//!
//! The index build is excluded: a game rebuilds `Index3d` every tick anyway. Every unit stands on
//! the field in front of both cameras, so the plain `world_to_pixel` loop is an exact reference and
//! each iteration asserts the two agree.
//!
//! There is deliberately no `budgets/*.toml` entry: those files gate `ProfileReport` keys produced
//! by `ludion profile` or a game's `--profile`, and a crate microbench produces none. The precedent
//! is `spatial3d_frustum_bench.rs`: an inline asserted sub-budget, [`BOX_SELECT_BUDGET_MS`]. The
//! wall-clock spans are observation-only and never feed sim state.

use std::time::{Duration, Instant};

use ludion::box_select::{ScreenCamera, ScreenRect, select_in_screen_rect};
use ludion::math::{Projection, world_to_pixel};
use ludion::prelude::spatial3d::{Filter, Handle, Index3d, Item, Volume};
use ludion_core::rng::DeterministicRng;

/// Sub-budget, in milliseconds, for one full-screen `select_in_screen_rect` over 2,000 items: about
/// 3x the slowest full-screen median (orthographic, 0.043 ms; the `world_to_pixel` loop 0.11 ms,
/// a ~5% rect 0.007–0.009 ms), rounded up.
/// Provisional — unpinned M5, 2026-12-04; pinned figures owed.
const BOX_SELECT_BUDGET_MS: f64 = 0.13;

const WARMUP: usize = 10;
const MEASURED: usize = 60;
const ITEMS: u32 = 2_000;
const VIEWPORT: (u32, u32) = (1920, 1080);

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

fn perspective() -> ScreenCamera {
    ScreenCamera {
        translation: [100.0, 80.0, 260.0],
        rotation_deg: [-30.0, 0.0, 0.0],
        projection: Projection::Perspective { fov_y_deg: 50.0 },
        near: 0.1,
        far: 1_000.0,
        viewport: VIEWPORT,
    }
}

fn orthographic() -> ScreenCamera {
    ScreenCamera {
        rotation_deg: [-35.0, 0.0, 0.0],
        projection: Projection::Orthographic { height: 220.0 },
        ..perspective()
    }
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

/// The status quo: `world_to_pixel` on every unit.
fn status_quo(
    index: &Index3d,
    camera: &ScreenCamera,
    rect: ScreenRect,
    filter: &Filter,
    out: &mut Vec<Handle>,
) {
    out.clear();
    for item in index.items() {
        if item.layers & filter.layers == 0 {
            continue;
        }
        let pixel = world_to_pixel(
            camera.translation,
            camera.rotation_deg,
            camera.projection,
            camera.near,
            camera.far,
            item.volume.center(),
            camera.viewport,
        );
        if pixel.is_some_and(|p| {
            rect.min[0] <= p[0] && p[0] <= rect.max[0] && rect.min[1] <= p[1] && p[1] <= rect.max[1]
        }) {
            out.push(item.handle);
        }
    }
    out.sort_unstable();
}

/// Median ms of the query and of the status quo over the rect, asserting they agree every iteration.
fn arm(index: &Index3d, camera: &ScreenCamera, rect: ScreenRect) -> (f64, f64, usize) {
    let filter = Filter::new(3);
    let (mut query, mut oracle) = (Vec::new(), Vec::new());
    let mut query_times = Vec::with_capacity(MEASURED);
    let mut quo_times = Vec::with_capacity(MEASURED);
    for i in 0..WARMUP + MEASURED {
        let start = now();
        select_in_screen_rect(index, camera, rect, &filter, &mut query);
        let query_time = lap(start);
        let start = now();
        status_quo(index, camera, rect, &filter, &mut oracle);
        let quo_time = lap(start);
        assert_eq!(query, oracle, "query differs from the world_to_pixel loop");
        if i >= WARMUP {
            query_times.push(query_time);
            quo_times.push(quo_time);
        }
    }
    (
        median_ms(&mut query_times),
        median_ms(&mut quo_times),
        query.len(),
    )
}

#[test]
#[ignore = "benchmark: run explicitly in release with --ignored --nocapture"]
fn select_in_screen_rect_fits_the_sub_budget() {
    let index = build_index();
    let (w, h) = (VIEWPORT.0 as f32, VIEWPORT.1 as f32);
    // About 5% of the screen, around its centre.
    let small = ScreenRect::from_drag([w * 0.39, h * 0.39], [w * 0.61, h * 0.61]);
    let full = ScreenRect::from_drag([0.0, 0.0], [w, h]);
    let mut slowest_full: f64 = 0.0;
    println!("{ITEMS} items, medians of {MEASURED}:");
    for (name, camera) in [
        ("perspective", perspective()),
        ("orthographic", orthographic()),
    ] {
        let (s, s_quo, s_n) = arm(&index, &camera, small);
        let (f, f_quo, f_n) = arm(&index, &camera, full);
        assert!(s_n > 0 && f_n > s_n, "{name}: the rects select too little");
        println!(
            "{name:12} small rect (~5%, {s_n} selected)  query {s:.4} ms  world_to_pixel loop {s_quo:.4} ms"
        );
        println!(
            "{name:12} full screen ({f_n} selected)      query {f:.4} ms  world_to_pixel loop {f_quo:.4} ms"
        );
        slowest_full = slowest_full.max(f);
    }
    println!("full-screen budget {BOX_SELECT_BUDGET_MS} ms");
    assert!(
        slowest_full <= BOX_SELECT_BUDGET_MS,
        "full-screen median {slowest_full:.4} ms exceeds the {BOX_SELECT_BUDGET_MS} ms sub-budget"
    );
}
