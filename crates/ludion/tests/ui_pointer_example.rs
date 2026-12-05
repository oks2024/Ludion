//! Behavioral proof for the copyable pointer example (`crates/ludion/examples/ui_pointer.rs`): a pad
//! walks the first cards, the mouse clicks card 7 and it activates without a ground pick, a click on
//! open ground picks the ground once, a drag from a card to the ground picks nothing, the same click
//! lands at 21:9, and the run's hash trace is identical at 1, 2 and 8 threads.
//!
//! The test compiles the example itself, so it proves the code a game copies.

#[path = "../examples/ui_pointer.rs"]
#[allow(dead_code)]
mod example;

use example::{CARD_7, GROUND, Report, Tick, acceptance, click, drag, move_to, run};
use ludion::prelude::*;
use ludion_core::par;

const THREAD_COUNTS: [usize; 3] = [1, 2, 8];
const WIDE: (u32, u32) = (2560, 1080);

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
fn a_card_click_activates_the_card_and_never_picks_the_ground() {
    assert_eq!(CARD_7, [254.0, 314.0]);
    let mut script = vec![move_to(GROUND)];
    script.extend(example::tap(GamepadButton::DpadRight));
    script.extend(example::tap(GamepadButton::DpadRight));
    script.extend(example::tap(GamepadButton::DpadRight));
    script.push(move_to(CARD_7));
    script.extend(click(CARD_7));
    let report = run(&script, (1920, 1080)).expect("the example runs");
    let cards = &report.panels.cards;
    assert_eq!(
        visits(&report),
        [cards[0], cards[1], cards[2], cards[3], cards[7]]
    );
    let end = report.samples.last().unwrap();
    assert_eq!(end.focused, Some(cards[7]));
    assert_eq!(end.activated.count, 1);
    assert_eq!(end.activated.last, Some(cards[7]));
    assert_eq!(end.activated.index, None);
    assert_eq!(
        end.picks.count, 0,
        "a click on a card never reaches the ground"
    );
    let press = &report.samples[report.samples.len() - 2];
    assert!(press.consumed, "the press tick is UI's");
}

#[test]
fn a_click_on_open_ground_picks_it_once() {
    let script: Vec<Tick> = click(GROUND).into();
    let report = run(&script, (1920, 1080)).expect("the example runs");
    let end = report.samples.last().unwrap();
    assert_eq!(end.picks.count, 1);
    let [x, z] = end.picks.last.expect("a ground point");
    assert!(
        (x - 3.2805).abs() < 1e-3 && (z - 4.7999).abs() < 1e-3,
        "{x}, {z}"
    );
    assert_eq!(end.activated.count, 0);
    assert!(!end.consumed);
}

#[test]
fn a_drag_from_a_card_to_the_ground_does_nothing() {
    let report = run(&drag(CARD_7, GROUND), (1920, 1080)).expect("the example runs");
    assert!(
        report.samples.iter().all(|s| s.consumed),
        "UI's through the release"
    );
    let end = report.samples.last().unwrap();
    assert_eq!(end.picks.count, 0);
    assert_eq!(end.activated.count, 0);
}

#[test]
fn the_same_click_lands_at_21_9() {
    let script: Vec<Tick> = click(CARD_7).into();
    let report = run(&script, WIDE).expect("the example runs");
    let end = report.samples.last().unwrap();
    assert_eq!(end.activated.last, Some(report.panels.cards[7]));
    assert_eq!(end.activated.count, 1);
    assert_eq!(end.picks.count, 0);
}

#[test]
fn the_hash_trace_is_identical_at_1_2_and_8_threads() {
    let traces: Vec<Vec<u64>> = THREAD_COUNTS
        .iter()
        .map(|&threads| {
            par::with_threads(threads, || {
                let report = run(&acceptance(), (1920, 1080)).expect("the example runs");
                report.samples.iter().map(|sample| sample.hash).collect()
            })
        })
        .collect();
    for (threads, trace) in THREAD_COUNTS.iter().zip(&traces).skip(1) {
        assert_eq!(trace, &traces[0], "the trace at {threads} threads differs");
    }
}
