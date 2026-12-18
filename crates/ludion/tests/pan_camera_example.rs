//! Behavioral proof for the copyable pan-camera example (`crates/ludion/examples/pan_camera.rs`):
//! edge pan is still until a cursor position exists and while the cursor is outside or the window
//! unfocused, keys and the edge move the focus, the wheel zooms toward the cursor, a drag moves the
//! focus, a glide runs and ends, a press of `H` cuts home, also mid-glide with the trauma kept,
//! the focus stays inside its bounds, and the run's hash trace is identical at 1, 2 and 8 threads.
//!
//! The test compiles the example itself, so it proves the code a game copies.

#[path = "../examples/pan_camera.rs"]
#[allow(dead_code)]
mod example;

use example::{HOME, HOME_DISTANCE, POINT, Sample, run, script};
use ludion_core::par;

const THREAD_COUNTS: [usize; 3] = [1, 2, 8];

fn samples() -> Vec<Sample> {
    run(&script()).expect("the example runs")
}

fn with_label<'a>(samples: &'a [Sample], label: &str) -> Vec<&'a Sample> {
    samples.iter().filter(|s| s.label == label).collect()
}

fn before<'a>(samples: &'a [Sample], first: &Sample) -> &'a Sample {
    let at = samples
        .iter()
        .position(|s| std::ptr::eq(s, first))
        .expect("from the list");
    &samples[at - 1]
}

#[test]
fn the_ticks_before_any_mouse_event_leave_the_focus_alone() {
    let samples = samples();
    let idle = with_label(&samples, "idle, no mouse yet");
    assert_eq!(idle.len(), 5);
    for s in idle {
        assert_eq!(s.focus, [0.0, 0.0]);
        assert_eq!(s.distance, 20.0);
    }
}

#[test]
fn a_key_pans_right_and_the_left_edge_pans_back_every_tick() {
    let samples = samples();
    let hold = with_label(&samples, "hold D");
    assert!(hold.last().unwrap().focus[0] > 0.0);
    assert!(hold.iter().all(|s| s.focus[1] == 0.0));
    let edge = with_label(&samples, "left edge");
    let mut last = before(&samples, edge[0]).focus[0];
    for s in &edge {
        assert!(s.focus[0] < last, "{} !< {last}", s.focus[0]);
        assert_eq!(s.focus[1], 0.0);
        last = s.focus[0];
    }
}

#[test]
fn the_focus_holds_while_the_cursor_is_outside_and_while_unfocused() {
    let samples = samples();
    for label in ["cursor outside", "unfocused at the edge"] {
        let run = with_label(&samples, label);
        let start = before(&samples, run[0]).focus;
        for s in run {
            assert_eq!(s.focus, start, "{label}");
        }
    }
}

#[test]
fn the_wheel_zooms_in_toward_the_cursor() {
    let samples = samples();
    let wheel = with_label(&samples, "wheel in 3")[0];
    let start = before(&samples, wheel);
    assert!((wheel.distance - start.distance * (0.9_f32 * 0.9 * 0.9)).abs() < 1e-4);
    // The cursor is right of and above the centre: the focus moves toward +x and -z.
    assert!(wheel.focus[0] > start.focus[0] && wheel.focus[1] < start.focus[1]);
    let out = with_label(&samples, "wheel out 1")[0];
    assert!((out.distance - wheel.distance / 0.9).abs() < 1e-4);
}

#[test]
fn a_drag_moves_the_focus() {
    let samples = samples();
    let press = with_label(&samples, "press right")[0];
    let drag = with_label(&samples, "drag");
    let start = before(&samples, press).focus;
    let end = drag.last().unwrap().focus;
    assert_ne!(end, start);
}

#[test]
fn a_glide_runs_and_ends_toward_the_point() {
    let samples = samples();
    let press = with_label(&samples, "press G")[0];
    let glide = with_label(&samples, "glide");
    let start = before(&samples, press).focus;
    assert!(glide[0].gliding);
    let end = glide.last().unwrap();
    assert!(!end.gliding, "the glide ends within the idle run");
    let near = |f: [f32; 2]| ludion_core::math::hypot(f[0] - POINT[0], f[1] - POINT[1]);
    assert!(
        near(end.focus) < near(start),
        "{:?} -> {:?}",
        start,
        end.focus
    );
}

#[test]
fn a_press_of_h_cuts_home_at_once() {
    let samples = samples();
    let press = with_label(&samples, "press H")[0];
    assert_ne!(before(&samples, press).focus, HOME);
    assert_eq!(press.focus, HOME);
    assert_eq!(press.distance, HOME_DISTANCE);
    assert!(!press.gliding);
}

#[test]
fn a_cut_home_mid_glide_clears_the_glide_and_keeps_the_trauma() {
    let samples = samples();
    assert!(
        with_label(&samples, "glide again")
            .iter()
            .all(|s| s.gliding)
    );
    let press = with_label(&samples, "press H mid-glide")[0];
    let last = before(&samples, press);
    assert_eq!(press.focus, HOME);
    assert_eq!(press.distance, HOME_DISTANCE);
    assert!(!press.gliding);
    assert!(
        0.0 < press.trauma && press.trauma < last.trauma,
        "{} then {}",
        last.trauma,
        press.trauma
    );
    let mut trauma = press.trauma;
    for s in with_label(&samples, "after home") {
        assert_eq!(s.focus, HOME);
        assert!(
            s.trauma < trauma || s.trauma == 0.0,
            "{trauma} then {}",
            s.trauma
        );
        trauma = s.trauma;
    }
}

#[test]
fn the_focus_never_leaves_its_bounds() {
    let samples = samples();
    assert!(
        samples
            .iter()
            .all(|s| s.focus.iter().all(|v| (-40.0..=40.0).contains(v)))
    );
    assert_eq!(samples.last().unwrap().focus[0], 40.0);
}

#[test]
fn the_hash_trace_is_identical_at_1_2_and_8_threads() {
    let traces: Vec<Vec<u64>> = THREAD_COUNTS
        .iter()
        .map(|&threads| par::with_threads(threads, || samples().iter().map(|s| s.hash).collect()))
        .collect();
    for (threads, trace) in THREAD_COUNTS.iter().zip(&traces).skip(1) {
        assert_eq!(trace, &traces[0], "the trace at {threads} threads differs");
    }
}
