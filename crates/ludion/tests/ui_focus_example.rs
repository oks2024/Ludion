//! Behavioral proof for the copyable focus example (`crates/ludion/examples/ui_focus.rs`): a scripted
//! pad reaches every card of the 24-card grid and every button of the order menu, the grid scrolls
//! to follow the focus, a held stick repeats on the latch's ticks, `South` activates the focused
//! button, and the run's hash trace is identical at 1, 2 and 8 threads.
//!
//! The test compiles the example itself, so it proves the code a game copies.

#[path = "../examples/ui_focus.rs"]
#[allow(dead_code)]
mod example;

use example::{Report, hold_stick_right, run, tap, walk};
use ludion::prelude::*;
use ludion_core::par;

const THREAD_COUNTS: [usize; 3] = [1, 2, 8];

/// The focused items in visit order, each change once.
fn visits(report: &Report) -> Vec<EntityId> {
    let mut out: Vec<EntityId> = Vec::new();
    for sample in &report.samples {
        if let Some(item) = sample.focused
            && out.last() != Some(&item)
        {
            out.push(item);
        }
    }
    out
}

#[test]
fn the_pad_reaches_every_card_and_button() {
    let report = run(&walk()).expect("the example runs");
    let panels = &report.panels;
    let snake = [
        0, 1, 2, 3, 4, 5, 11, 10, 9, 8, 7, 6, 12, 13, 14, 15, 16, 17, 23, 22, 21, 20, 19, 18,
    ];
    let mut expected: Vec<EntityId> = snake.iter().map(|&k| panels.cards[k]).collect();
    expected.extend(&panels.buttons);
    let visited = visits(&report);
    assert_eq!(visited, expected);
    for item in panels.cards.iter().chain(&panels.buttons) {
        assert!(visited.contains(item), "{item:?} was focused");
    }
}

#[test]
fn the_grid_scrolls_to_show_the_focused_row() {
    let report = run(&walk()).expect("the example runs");
    let card_12 = report.panels.cards[12];
    let first = report
        .samples
        .iter()
        .find(|sample| sample.focused == Some(card_12))
        .expect("the walk reaches row 3");
    // Row 3 starts at 12 + 2 × 188 = 388; it ends 180 below, past the 368-unit inner view.
    assert_eq!(first.grid_scroll, 188.0);
    let last = report.samples.last().unwrap();
    assert_eq!(last.grid_scroll, 376.0, "row 4 is the bottom of the grid");
}

#[test]
fn a_held_stick_repeats_on_the_latch() {
    // Fires at ticks 0, 24, 30 and 36 under the default 0.4 s delay and 0.1 s interval at 60 Hz.
    let report = run(&hold_stick_right(40)).expect("the example runs");
    let panels = &report.panels;
    let moved: Vec<usize> = report
        .samples
        .windows(2)
        .enumerate()
        .filter(|(_, pair)| pair[0].focused != pair[1].focused)
        .map(|(tick, _)| tick + 1)
        .collect();
    assert_eq!(moved, [24, 30, 36]);
    assert_eq!(report.samples[0].focused, Some(panels.cards[1]));
    assert_eq!(report.samples[39].focused, Some(panels.cards[4]));
}

#[test]
fn south_activates_the_focused_button() {
    let mut script = vec![Vec::new()];
    script.extend(tap(GamepadButton::RightShoulder));
    script.extend(tap(GamepadButton::DpadDown));
    script.extend(tap(GamepadButton::South));
    let report = run(&script).expect("the example runs");
    let button = report.panels.buttons[1];
    let activated = report.samples.last().unwrap().activated;
    assert_eq!(activated.count, 1);
    assert_eq!(activated.last, Some(button));
    let before = &report.samples[report.samples.len() - 3];
    assert_eq!(before.activated.count, 0, "nothing fires before `South`");
}

#[test]
fn the_hash_trace_is_identical_at_1_2_and_8_threads() {
    let traces: Vec<Vec<u64>> = THREAD_COUNTS
        .iter()
        .map(|&threads| {
            par::with_threads(threads, || {
                let report = run(&walk()).expect("the example runs");
                report.samples.iter().map(|sample| sample.hash).collect()
            })
        })
        .collect();
    for (threads, trace) in THREAD_COUNTS.iter().zip(&traces).skip(1) {
        assert_eq!(trace, &traces[0], "the trace at {threads} threads differs");
    }
}
