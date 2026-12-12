//! Behavioral proof for the copyable settings page (`crates/ludion/examples/ui_value.rs`): a mouse
//! run and a pad run land on exact values, every preview ends in one commit, every value stays in
//! range and every number shows it, and the run is identical twice, at 1, 2 and 8 threads and
//! across a snapshot taken mid-hold.
//!
//! The test compiles the example itself, so it proves the code a game copies.

#[path = "../examples/ui_value.rs"]
#[allow(dead_code)]
mod example;

use example::{
    BUTTON_DISABLED, BUTTON_PRESSED, Page, ROWS, Sample, Script, boot, mouse_script, pad_script,
    run, start, tick,
};
use ludion::prelude::*;
use ludion_protocol::ResponseBody;

const THREAD_COUNTS: [usize; 3] = [1, 2, 8];

struct Run {
    page: Page,
    samples: Vec<Sample>,
}

impl Run {
    fn of(script: Script) -> Run {
        let (page, samples) = run(&script).expect("the example runs");
        Run { page, samples }
    }

    /// The ticks of one step.
    fn step(&self, label: &str) -> &[Sample] {
        let first = self.first(label);
        let count = self.samples[first..]
            .iter()
            .rposition(|s| s.label == label)
            .unwrap();
        &self.samples[first..=first + count]
    }

    fn first(&self, label: &str) -> usize {
        self.samples
            .iter()
            .position(|s| s.label == label)
            .unwrap_or_else(|| panic!("no step {label:?}"))
    }

    /// What the step left behind.
    fn after(&self, label: &str) -> &Sample {
        self.step(label).last().unwrap()
    }

    /// The commits reported from the first tick of `from` to the last of `to`.
    fn commits(&self, from: &str, to: &str) -> u32 {
        let before = self.first(from).checked_sub(1);
        let before = before.map_or(0, |i| self.samples[i].edits.commits);
        self.after(to).edits.commits - before
    }

    /// The value changes a step reported, as `(control, value, committed)`.
    fn changes(&self, label: &str) -> Vec<(EntityId, f64, bool)> {
        self.step(label)
            .iter()
            .flat_map(|s| &s.changes)
            .map(|c| (c.item, c.value, c.committed))
            .collect()
    }
}

#[test]
fn the_mouse_drags_and_wheels_the_level() {
    let run = Run::of(mouse_script());
    let level = run.page.level;
    let expected: [(&str, f64, &[bool]); 8] = [
        ("press the thumb", 0.5, &[]),
        ("drag right", 0.6, &[false]),
        ("drop the thumb", 0.6, &[true]),
        ("press the track", 0.9, &[false]),
        ("drag past the end", 1.0, &[false]),
        ("release past the end", 1.0, &[true]),
        ("wheel over the level", 0.95, &[true]),
        ("shift wheel", 0.7, &[true]),
    ];
    for (label, value, reports) in expected {
        assert_eq!(run.after(label).level, value, "{label}");
        let want: Vec<_> = reports.iter().map(|&c| (level, value, c)).collect();
        assert_eq!(run.changes(label), want, "{label}");
    }
    assert!(run.after("wheel over the level").wheel_consumed);
}

#[test]
fn the_mouse_sets_an_exact_quantity_with_the_step_buttons() {
    let run = Run::of(mouse_script());
    let quantity = |label: &str| run.after(label).quantity;
    assert_eq!(quantity("plus seven"), 37.0);
    assert_eq!(run.commits("plus ten thrice", "plus seven"), 10);

    assert_eq!(quantity("hold plus"), 41.0);
    assert_eq!(run.commits("hold plus", "hold plus"), 0);
    assert_eq!(run.after("hold plus").buttons[1], BUTTON_PRESSED);
    assert_eq!(quantity("release plus"), 41.0);
    assert_eq!(run.commits("release plus", "release plus"), 1);

    assert_eq!(quantity("leave plus"), 42.0);
    assert_eq!(run.changes("leave plus"), []);
    assert_eq!(quantity("release outside"), 42.0);
    assert_eq!(run.commits("press plus", "release outside"), 1);

    assert_eq!(quantity("hold minus"), 41.0);
    assert_eq!(run.commits("hold minus", "hold minus"), 1);
}

#[test]
fn a_lowered_stock_shows_without_a_report_and_disables_plus() {
    let run = Run::of(mouse_script());
    let first = run.after("stock to 59");
    assert_eq!((first.max, first.quantity), (59.0, 41.0));
    let second = run.after("stock to 19");
    assert_eq!((second.max, second.quantity), (19.0, 19.0));
    assert_eq!(second.quantity_text, "19");
    for label in ["stock to 59", "stock to 19"] {
        assert_eq!(run.changes(label), [], "{label}");
    }
    for label in ["plus at the maximum", "release at the maximum"] {
        let sample = run.after(label);
        assert_eq!(sample.quantity, 19.0, "{label}");
        assert_eq!(run.changes(label), [], "{label}");
        assert_eq!(sample.buttons[1], BUTTON_DISABLED, "{label}");
        assert_eq!(sample.buttons[2], BUTTON_DISABLED, "{label}");
        assert_ne!(sample.buttons[0], BUTTON_DISABLED, "{label}");
    }
}

#[test]
fn the_wheel_over_the_list_scrolls_and_a_row_is_dragged_to_its_end() {
    let run = Run::of(mouse_script());
    let wheel = run.after("wheel over the list");
    assert_eq!(wheel.scroll, 40.0);
    assert_eq!(wheel.rows, [50.0; ROWS]);
    assert!(wheel.wheel_consumed);
    let release = run.after("release the row");
    let mut rows = [50.0; ROWS];
    rows[1] = 100.0;
    assert_eq!((release.rows, release.scroll), (rows, 40.0));
    assert_eq!(run.commits("press a row", "release the row"), 1);
    assert_eq!(run.samples.last().unwrap().edits.activations, 0);
}

#[test]
fn the_pad_steps_the_level_to_its_end() {
    let run = Run::of(pad_script());
    let level = Some(run.page.level);
    assert_eq!(run.after("focus the level").focused, level);
    assert_eq!(run.after("right").level, 0.55);
    assert_eq!(run.after("hold right").level, 0.75);
    assert_eq!(run.commits("hold right", "release right"), 1);
    assert_eq!(run.after("coarse right").level, 1.0);
    let end = run.after("right at the end");
    assert_eq!((end.level, end.focused), (1.0, level));
    assert_eq!(run.changes("right at the end"), []);
}

#[test]
fn the_pad_sets_an_exact_quantity() {
    let run = Run::of(pad_script());
    let quantity = Some(run.page.quantity);
    assert_eq!(run.after("down to the quantity").focused, quantity);
    assert_eq!(run.after("right seven").quantity, 37.0);
    assert_eq!(run.commits("coarse right thrice", "right seven"), 10);
    assert_eq!(run.after("release left").quantity, 33.0);
    assert_eq!(run.commits("hold left", "release left"), 1);
}

#[test]
fn the_pad_reaches_every_row_of_the_list() {
    let run = Run::of(pad_script());
    let list = run.first("to the list");
    let mut visited: Vec<EntityId> = Vec::new();
    for sample in &run.samples[list..run.first("left on the last row")] {
        let row = sample.focused.expect("focus stays on a row");
        if visited.last() != Some(&row) {
            visited.push(row);
        }
    }
    assert_eq!(visited, run.page.rows);
    let bottom = run.after("down the list");
    assert_eq!((bottom.scroll, bottom.rows), (160.0, [50.0; ROWS]));

    let left = run.after("left on the last row");
    assert_eq!(left.rows[ROWS - 1], 49.0);
    let south = run.after("south on the last row");
    assert_eq!(south.edits.activations, left.edits.activations + 1);
    assert_eq!((south.edits.activations, south.rows), (1, left.rows));
    assert_eq!(run.changes("south on the last row"), []);
}

#[test]
fn every_preview_is_followed_by_one_commit_of_the_same_control() {
    for script in [mouse_script(), pad_script()] {
        let run = Run::of(script);
        let mut open = None;
        for sample in &run.samples {
            for change in &sample.changes {
                if let Some(item) = open {
                    assert_eq!(change.item, item, "{}", sample.label);
                }
                open = (!change.committed).then_some(change.item);
                if change.committed {
                    assert_eq!(sample.edits.saved, change.value, "{}", sample.label);
                }
            }
        }
        assert_eq!(open, None, "an edit is left open");
        let commits = run.samples.iter().flat_map(|s| &s.changes);
        let commits = commits.filter(|c| c.committed).count() as u32;
        assert_eq!(run.samples.last().unwrap().edits.commits, commits);
    }
}

#[test]
fn exactly_the_focused_control_has_the_focused_look() {
    for script in [mouse_script(), pad_script()] {
        for (at, s) in Run::of(script).samples.iter().enumerate() {
            let what = format!("tick {at}: {}", s.label);
            assert!(s.focused.is_some(), "{what}");
            assert_eq!(s.highlighted, Vec::from_iter(s.focused), "{what}");
        }
    }
}

#[test]
fn every_value_stays_in_range_and_every_text_shows_it() {
    for script in [mouse_script(), pad_script()] {
        for (at, s) in Run::of(script).samples.iter().enumerate() {
            let what = format!("tick {at}: {}", s.label);
            assert!((0.0..=1.0).contains(&s.level), "{what}: {}", s.level);
            assert!((0.0..=s.max).contains(&s.quantity), "{what}: {s:?}");
            assert!(
                s.rows.iter().all(|r| (0.0..=100.0).contains(r)),
                "{what}: {s:?}"
            );
            assert_eq!(s.level_text, format!("{:.2}", s.level), "{what}");
            assert_eq!(s.quantity_text, format!("{:.0}", s.quantity), "{what}");
        }
    }
}

#[test]
fn the_hash_trace_is_identical_twice_and_at_1_2_and_8_threads() {
    for script in [mouse_script, pad_script] {
        let hashes = || -> Vec<u64> { Run::of(script()).samples.iter().map(|s| s.hash).collect() };
        let first = hashes();
        assert_eq!(hashes(), first, "a second run differs");
        for threads in THREAD_COUNTS {
            let trace = par::with_threads(threads, hashes);
            assert_eq!(trace, first, "the trace at {threads} threads differs");
        }
    }
}

#[test]
fn a_snapshot_mid_hold_of_plus_continues_the_run() {
    let script = mouse_script();
    let whole = Run::of(script.clone()).samples;
    let split = whole.iter().position(|s| s.label == "hold plus").unwrap() + 27;
    assert_eq!(whole[split - 1].label, "hold plus");

    let (mut first, page) = start().expect("boots");
    for (label, events) in &script[..split] {
        tick(&mut first, &page, label, events).expect("runs");
    }
    let snapshot = match first.execute(Command::EngineSnapshot).unwrap().body {
        ResponseBody::Snapshot { snapshot } => snapshot,
        other => panic!("expected a snapshot, got {other:?}"),
    };
    let mut restored = boot().expect("boots");
    restored
        .execute(Command::EngineRestore(command::EngineRestoreParams {
            snapshot,
        }))
        .expect("restores");
    for (at, (label, events)) in script.iter().enumerate().skip(split) {
        let sample = tick(&mut restored, &page, label, events).expect("runs");
        assert_eq!(sample, whole[at], "tick {at}");
    }
}
