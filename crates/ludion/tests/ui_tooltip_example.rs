//! Behavioral proof for the copyable tooltip example (`crates/ludion/examples/ui_tooltip.rs`): a
//! mouse run and a pad run show each tooltip on the expected tick, the shared card always holds its
//! item's content and stays on screen beside it, a disabled control explains itself on the tick it
//! is disabled, and the hash is still while idle and equal at 1 and 4 threads.
//!
//! The test compiles the example itself, so it proves the code a game copies.

#[path = "../examples/ui_tooltip.rs"]
#[allow(dead_code)]
mod example;

use example::{CARD_BACK, ITEMS, Menu, Sample, Script, mouse_script, pad_script, run, start, tick};
use ludion::prelude::*;
use ludion_renderer::UiInstance;

const DELAY: usize = 30;
const NEXT: usize = 6;

/// Where the card is drawn over each item of the first row: centred above the first two, clamped
/// onto the screen over the one at its edge.
const CARD_AT: [[f32; 4]; 3] = [
    [1644.0, 380.0, 200.0, 112.0],
    [1716.0, 380.0, 200.0, 112.0],
    [1720.0, 380.0, 200.0, 112.0],
];

struct Run {
    menu: Menu,
    samples: Vec<Sample>,
    /// Where each tick's frame draws the card.
    cards: Vec<Option<[f32; 4]>>,
}

impl Run {
    fn of(script: Script) -> Run {
        let (mut engine, menu) = start().expect("boots");
        let mut samples = Vec::new();
        let mut cards = Vec::new();
        for (label, events) in &script {
            samples.push(tick(&mut engine, &menu, label, events).expect("runs"));
            let scene = engine.extract_present_scene().expect("extracts").0;
            cards.push(scene.ui.iter().find_map(|row| match row {
                UiInstance::Rect { rect_px, color, .. } if *color == CARD_BACK => Some(*rect_px),
                _ => None,
            }));
        }
        Run {
            menu,
            samples,
            cards,
        }
    }

    /// The ticks of one step.
    fn step(&self, label: &str) -> std::ops::Range<usize> {
        let first = self.samples.iter().position(|s| s.label == label);
        let first = first.unwrap_or_else(|| panic!("no step {label:?}"));
        let count = self.samples[first..]
            .iter()
            .rposition(|s| s.label == label)
            .unwrap();
        first..first + count + 1
    }

    fn after(&self, label: &str) -> &Sample {
        &self.samples[self.step(label).end - 1]
    }

    /// The step shows item `item`'s card on its last tick, and nothing before it.
    #[track_caller]
    fn shows_card_at_the_end(&self, label: &str, item: usize) {
        let step = self.step(label);
        for at in step.start..step.end - 1 {
            assert_eq!(self.samples[at].source, None, "{label}: tick {at}");
        }
        let last = step.end - 1;
        assert_eq!(
            self.samples[last].source,
            Some(self.menu.items[item]),
            "{label}"
        );
        assert_eq!(self.cards[last], Some(CARD_AT[item]), "{label}");
    }
}

/// Every frame that shows an item draws the card, with that item's content, on screen; no other
/// frame draws it. The focused look follows the focus.
#[track_caller]
fn holds_on_every_tick(run: &Run) {
    for (at, (s, card)) in run.samples.iter().zip(&run.cards).enumerate() {
        let what = format!("tick {at}: {}", s.label);
        let item = run.menu.items.iter().position(|&id| s.source == Some(id));
        assert_eq!(card.is_some(), item.is_some(), "{what}");
        if let Some(item) = item {
            let (title, power, weight, color) = ITEMS[item];
            let held = s.card.as_ref().expect("an item's tooltip is a panel");
            let lines = [
                title.to_string(),
                format!("Power {power}"),
                format!("Weight {weight}"),
            ];
            assert_eq!((&held.lines, held.color), (&lines, color), "{what}");
            let [x, y, w, h] = card.unwrap();
            assert!(x >= 0.0 && y >= 0.0, "{what}: {card:?}");
            assert!(x + w <= 1920.0 && y + h <= 1080.0, "{what}: {card:?}");
        }
        assert!(s.focused.is_some(), "{what}");
        assert_eq!(s.highlighted, Vec::from_iter(s.focused), "{what}");
    }
}

#[test]
fn the_mouse_reads_the_shared_card_and_a_press_hides_it() {
    let run = Run::of(mouse_script());
    holds_on_every_tick(&run);
    assert_eq!(run.step("rest on an item").len(), DELAY + 1);
    run.shows_card_at_the_end("rest on an item", 0);
    assert_eq!(run.step("move to its neighbour").len(), NEXT + 1);
    run.shows_card_at_the_end("move to its neighbour", 1);
    run.shows_card_at_the_end("move to the screen edge", 2);
    for label in ["press", "release"] {
        for at in run.step(label) {
            assert_eq!(run.samples[at].source, None, "{label}: tick {at}");
        }
    }
}

#[test]
fn the_volumes_say_their_value_and_why_one_is_off() {
    let run = Run::of(mouse_script());
    let master = run.after("rest on the master volume");
    assert_eq!(master.source, Some(run.menu.master));
    assert_eq!(master.text.as_deref(), Some("Master volume 50%"));

    for at in run.step("rest on the voice volume") {
        let s = &run.samples[at];
        assert_eq!(s.source, None, "tick {at}");
        assert!(s.voice_enabled, "tick {at}");
    }
    // The tick the master goes to 0, not the one after.
    let muted = &run.samples[run.step("mute").start];
    assert_eq!(muted.master, 0.0);
    assert!(!muted.voice_enabled);
    assert_eq!(muted.source, Some(run.menu.voice));
    assert_eq!(
        muted.text.as_deref(),
        Some("Voice volume is off while Master volume is at 0")
    );
}

#[test]
fn the_pad_reads_the_value_and_the_card() {
    let run = Run::of(pad_script());
    holds_on_every_tick(&run);
    let raised = run.after("turn the volume up");
    assert_eq!(raised.source, Some(run.menu.master));
    assert_eq!(raised.text.as_deref(), Some("Master volume 55%"));
    // A pad change keeps the tooltip up and its text follows in the same tick.
    let again = &run.samples[run.step("and again").start];
    assert_eq!(again.source, Some(run.menu.master));
    assert_eq!(again.text.as_deref(), Some("Master volume 60%"));

    run.shows_card_at_the_end("to the items", 0);
    run.shows_card_at_the_end("to the neighbour", 1);
    run.shows_card_at_the_end("to the screen edge", 2);
}

#[test]
fn the_hash_is_still_while_idle_and_equal_at_1_and_4_threads() {
    let waiting = Run::of(mouse_script());
    let idle = &waiting.samples[1..DELAY];
    assert!(idle.iter().all(|s| s.hash == idle[0].hash), "a wait writes");
    for script in [mouse_script, pad_script] {
        let hashes = || -> Vec<u64> {
            let (_, samples) = run(&script()).expect("the example runs");
            samples.iter().map(|s| s.hash).collect()
        };
        assert_eq!(
            par::with_threads(1, hashes),
            par::with_threads(4, hashes),
            "the traces at 1 and 4 threads differ"
        );
    }
}
