//! Behavioral proof for the copyable 2D map example (`crates/ludion/examples/pan_2d.rs`): the part of
//! the view the HUD panel leaves free stays on the map, each wheel notch lands on a whole pixel
//! scale and keeps the point under the cursor, `R` shows the room in the free part, `M` shows the
//! whole map, a key stops a gliding show, `G` brings the unit into view, nothing moves before a
//! mouse event, and the run's hash trace is identical at 1 and 8 threads and on a second run.
//!
//! The test compiles the example itself, so it proves the code a game copies.

#[path = "../examples/pan_2d.rs"]
#[allow(dead_code)]
mod example;

use example::{
    FREE, MAP, ROOM_MAX, ROOM_MIN, START, START_HEIGHT, Sample, Tick, UNIT, WHEEL_AT, run, script,
    wheel,
};
use ludion_core::par;

const EXTENT: (u32, u32) = (1920, 1080);
const ASPECT: f32 = 16.0 / 9.0;
/// World units; the focus is an `f32` near 30.
const EPSILON: f32 = 1e-3;

fn samples() -> Vec<Sample> {
    run(EXTENT, &script()).expect("the example runs")
}

fn with_label<'a>(samples: &'a [Sample], label: &str) -> Vec<&'a Sample> {
    let found: Vec<_> = samples.iter().filter(|s| s.label == label).collect();
    assert!(!found.is_empty(), "no tick is labelled {label}");
    found
}

fn before<'a>(samples: &'a [Sample], first: &Sample) -> &'a Sample {
    let at = samples
        .iter()
        .position(|s| std::ptr::eq(s, first))
        .expect("from the list");
    &samples[at - 1]
}

/// The world point under `pixel`: an orthographic view's offsets are linear in the pixel.
fn under(s: &Sample, pixel: [f32; 2]) -> [f32; 2] {
    let nx = 2.0 * pixel[0] / EXTENT.0 as f32 - 1.0;
    let ny = 1.0 - 2.0 * pixel[1] / EXTENT.1 as f32;
    [
        s.focus[0] + nx * 0.5 * s.height * ASPECT,
        s.focus[1] + ny * 0.5 * s.height,
    ]
}

/// The lowest and highest world points of the part of the view the panel leaves free.
fn free_part(s: &Sample) -> ([f32; 2], [f32; 2]) {
    let size = [EXTENT.0 as f32, EXTENT.1 as f32];
    let top_left = under(s, [FREE.min[0] * size[0], FREE.min[1] * size[1]]);
    let bottom_right = under(s, [FREE.max[0] * size[0], FREE.max[1] * size[1]]);
    (
        [top_left[0], bottom_right[1]],
        [bottom_right[0], top_left[1]],
    )
}

fn sees(s: &Sample, min: [f32; 2], max: [f32; 2]) -> bool {
    let (lo, hi) = free_part(s);
    (0..2).all(|i| lo[i] <= min[i] + EPSILON && hi[i] >= max[i] - EPSILON)
}

#[test]
fn the_free_part_of_the_view_stays_on_the_map() {
    for (tick, s) in samples().iter().enumerate() {
        let (lo, hi) = free_part(s);
        for i in 0..2 {
            if hi[i] - lo[i] > MAP[i] {
                let middle = 0.5 * (lo[i] + hi[i]);
                assert!(
                    (middle - 0.5 * MAP[i]).abs() < EPSILON,
                    "tick {tick} {}: axis {i} is not centred, {middle}",
                    s.label
                );
            } else {
                assert!(
                    lo[i] >= -EPSILON && hi[i] <= MAP[i] + EPSILON,
                    "tick {tick} {}: axis {i} shows {} to {}",
                    s.label,
                    lo[i],
                    hi[i]
                );
            }
        }
    }
}

#[test]
fn nothing_moves_before_a_mouse_event() {
    let samples = samples();
    for s in with_label(&samples, "idle, no mouse yet") {
        assert_eq!(s.focus, START);
        assert_eq!((s.height, s.scale), (START_HEIGHT, Some(5)));
    }
}

#[test]
fn each_wheel_notch_lands_on_a_whole_scale_and_keeps_the_point_under_the_cursor() {
    let samples = samples();
    for (label, step) in [("wheel in", 1), ("wheel out", -1)] {
        for s in with_label(&samples, label) {
            let last = before(&samples, s);
            let scale = s.scale.expect("a whole scale");
            assert_eq!(i64::from(scale), i64::from(last.scale.unwrap()) + step);
            assert_eq!(s.height, EXTENT.1 as f32 / (scale as f32 * 16.0));
            let (was, is) = (under(last, WHEEL_AT), under(s, WHEEL_AT));
            assert!(
                (0..2).all(|i| (was[i] - is[i]).abs() < EPSILON),
                "{label}: {was:?} became {is:?}"
            );
        }
    }
}

#[test]
fn keys_drag_and_the_screen_edge_move_the_view() {
    let samples = samples();
    let held = with_label(&samples, "hold D");
    assert!(held.last().unwrap().focus[0] > held[0].focus[0]);
    let drag = with_label(&samples, "drag");
    let pressed = with_label(&samples, "press right")[0];
    // The cursor goes right and down, so the focus goes left and up.
    let end = drag.last().unwrap().focus;
    assert!(end[0] < pressed.focus[0] && end[1] > pressed.focus[1]);
    let edge = with_label(&samples, "left edge");
    assert!(edge.last().unwrap().focus[0] < edge[0].focus[0]);
}

#[test]
fn the_shown_room_is_in_the_free_part_on_a_whole_scale() {
    let samples = samples();
    let shown = with_label(&samples, "show the room");
    assert!(shown[0].gliding);
    let end = shown.last().unwrap();
    assert!(!end.gliding);
    assert!(end.scale.is_some());
    assert!(sees(end, ROOM_MIN, ROOM_MAX), "{:?}", free_part(end));
}

#[test]
fn a_cut_to_the_map_shows_all_of_it() {
    let samples = samples();
    let cut = with_label(&samples, "press M")[0];
    assert!(!cut.gliding);
    assert_eq!(cut.scale, Some(3));
    assert!(sees(cut, [0.0, 0.0], MAP), "{:?}", free_part(cut));
}

#[test]
fn a_key_stops_the_gliding_show() {
    let samples = samples();
    let held = with_label(&samples, "A stops the glide");
    let last = before(&samples, held[0]);
    assert!(last.gliding);
    assert!(held.iter().all(|s| !s.gliding));
    let rest = with_label(&samples, "at rest");
    assert!(rest.iter().all(|s| s.focus == rest[0].focus));
    assert!(!sees(rest[0], ROOM_MIN, ROOM_MAX));
}

#[test]
fn a_glide_brings_the_unit_into_the_free_part() {
    let samples = samples();
    let press = with_label(&samples, "press G")[0];
    assert!(press.gliding && !sees(press, UNIT, UNIT));
    let end = *with_label(&samples, "glide to the unit").last().unwrap();
    assert!(!end.gliding);
    assert!(sees(end, UNIT, UNIT), "{:?}", free_part(end));
}

#[test]
fn the_range_holds_three_or_more_whole_scales_at_720_and_1080() {
    // The first tick places the view, which beats the wheel.
    let mut turns: Vec<(&'static str, Tick)> = vec![("start", Tick::new()), ("out", wheel(-20.0))];
    turns.extend((0..20).map(|_| ("in", wheel(1.0))));
    for (extent, expected) in [((1280, 720), [2, 5]), ((1920, 1080), [3, 8])] {
        let samples = run(extent, &turns).expect("the example runs");
        let ends = [samples[1].scale, samples.last().unwrap().scale];
        assert_eq!(ends, expected.map(Some), "at {extent:?}");
    }
}

#[test]
fn the_hash_trace_is_identical_at_1_and_8_threads_and_on_a_second_run() {
    let trace = |threads| -> Vec<u64> {
        par::with_threads(threads, || samples().iter().map(|s| s.hash).collect())
    };
    let first = trace(1);
    assert_eq!(trace(8), first, "the trace at 8 threads differs");
    assert_eq!(trace(1), first, "the second run differs");
}
