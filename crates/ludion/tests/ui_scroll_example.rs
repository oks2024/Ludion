//! Behavioral proof for the copyable wheel-scrolling example (`crates/ludion/examples/ui_scroll.rs`):
//! the wheel alone reaches the last of 200 rows, the scroll never passes its maximum, the background
//! value moves only on a wheel off the list, a page by key clamps, and the run's hash trace is
//! identical at 1, 2 and 8 threads.
//!
//! The test compiles the example itself, so it proves the code a game copies.

#[path = "../examples/ui_scroll.rs"]
#[allow(dead_code)]
mod example;

use example::{LIST_WIDTH, MAX_SCROLL, ROW, ROW_WIDTH, ROWS, Sample, run, script};
use ludion::prelude::UiScrollBar;
use ludion_core::par;

const THREAD_COUNTS: [usize; 3] = [1, 2, 8];

fn samples() -> Vec<Sample> {
    run(&script()).expect("the example runs").1
}

#[test]
fn no_row_runs_under_the_bar() {
    let gutter = UiScrollBar::default().width; // the layout's `gap` is 0
    assert!(
        ROW_WIDTH + gutter <= LIST_WIDTH,
        "{ROW_WIDTH} + {gutter} > {LIST_WIDTH}"
    );
}

#[test]
fn the_last_row_is_reachable_by_wheel_alone() {
    let samples = samples();
    let at_end = samples
        .iter()
        .find(|s| s.label == "wheel down 500")
        .expect("the long wheel");
    assert_eq!(at_end.scroll, MAX_SCROLL);
    assert_eq!(at_end.rows.1, ROWS);
    assert_eq!(at_end.rows.0, ROWS - 9);
}

#[test]
fn the_scroll_never_passes_its_maximum() {
    let samples = samples();
    assert!(
        samples
            .iter()
            .all(|s| (0.0..=MAX_SCROLL).contains(&s.scroll))
    );
    let past = samples
        .iter()
        .find(|s| s.label == "wheel down 3, at the end")
        .unwrap();
    assert_eq!(past.scroll, MAX_SCROLL);
    assert!(past.wheel_consumed, "an end still takes the wheel");
}

#[test]
fn a_fractional_notch_scrolls_proportionally() {
    let samples = samples();
    let scroll = |label: &str| samples.iter().find(|s| s.label == label).unwrap().scroll;
    assert_eq!(scroll("wheel down 1"), 40.0);
    assert_eq!(scroll("wheel down 0.25"), 50.0);
    assert_eq!(ROW, 40.0);
}

#[test]
fn the_background_moves_only_off_the_list() {
    let samples = samples();
    for pair in samples.windows(2) {
        let moved = pair[1].background != pair[0].background;
        assert_eq!(
            moved,
            pair[1].label == "wheel down 2, off the list",
            "{}",
            pair[1].label
        );
        if pair[1].wheel_consumed {
            assert!(!moved, "{}", pair[1].label);
        }
    }
    assert_eq!(samples.last().unwrap().background, -2.0);
}

#[test]
fn a_page_by_key_moves_a_view() {
    let samples = samples();
    let at = samples
        .iter()
        .position(|s| s.label == "page down")
        .expect("the page step");
    assert_eq!(samples[at].scroll - samples[at - 1].scroll, 400.0);
}

#[test]
fn a_thumb_drag_reaches_the_last_row_and_activates_nothing() {
    let samples = samples();
    let sample = |label: &str| samples.iter().find(|s| s.label == label).unwrap();
    let grab = sample("press the thumb");
    assert_eq!(grab.scroll, 3920.0, "a press on the thumb moves nothing");
    assert!(grab.thumb_grab.is_some());
    let end = sample("drag the thumb past the end");
    assert_eq!(end.scroll, MAX_SCROLL);
    assert_eq!(end.rows.1, ROWS);
    assert!(end.thumb_grab.is_some(), "the grab holds off the bar");
    assert_eq!(sample("release").thumb_grab, None);
    assert_eq!(samples.last().unwrap().activations, 0);
}

#[test]
fn a_track_press_centres_the_thumb_and_scrolls_nothing_else() {
    let samples = samples();
    let press = samples
        .iter()
        .find(|s| s.label == "press the track near the top")
        .unwrap();
    assert!(
        (0.0..MAX_SCROLL / 4.0).contains(&press.scroll) && press.scroll > 0.0,
        "{}",
        press.scroll
    );
    assert!(press.thumb_grab.is_some());
    assert_eq!(press.background, -2.0);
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
