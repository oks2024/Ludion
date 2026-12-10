//! Behavioral proof for the copyable drag-and-drop example
//! (`crates/ludion/examples/ui_drag_drop.rs`): `wait` dragged onto cell 2 lands there only, `shoot`
//! dragged onto the strip changes nothing, `shoot` dragged onto open ground is one ground drop and
//! no ground pick, the ghost shows only while dragging, and the run's hash trace is identical at 1,
//! 2 and 8 threads.
//!
//! The test compiles the example itself, so it proves the code a game copies.

#[path = "../examples/ui_drag_drop.rs"]
#[allow(dead_code)]
mod example;

use example::{GROUND, Report, acceptance, cell, drag, run, tile};
use ludion_core::par;

const THREAD_COUNTS: [usize; 3] = [1, 2, 8];
const VIA: [f32; 2] = [600.0, 140.0];

fn play(from: [f32; 2], to: [f32; 2]) -> Report {
    run(&drag(from, VIA, to), (1920, 1080)).expect("the example runs")
}

#[test]
fn wait_lands_in_cell_2_only() {
    assert_eq!(tile(2), [402.0, 76.0]);
    assert_eq!(cell(2), [402.0, 212.0]);
    let report = play(tile(2), cell(2));
    let end = report.samples.last().unwrap();
    assert_eq!(end.cells, [None, None, Some("wait".to_string()), None]);
    assert_eq!(end.drops.count, 0);
    assert_eq!(end.picks.count, 0);
}

#[test]
fn shoot_on_the_strip_changes_nothing() {
    let report = play(tile(0), cell(0));
    assert!(report.samples.iter().any(|s| s.dragging.is_some()));
    let end = report.samples.last().unwrap();
    assert_eq!(end.cells, [None, None, None, None]);
    assert_eq!(end.drops.count, 0);
    assert_eq!(end.picks.count, 0);
}

#[test]
fn shoot_on_the_ground_is_one_ground_drop() {
    let report = play(tile(0), GROUND);
    let end = report.samples.last().unwrap();
    assert_eq!(end.drops.count, 1);
    assert_eq!(end.drops.last_payload.as_deref(), Some("shoot"));
    let [x, z] = end.drops.last_point.expect("a ground point");
    assert!(
        (x - 3.2805).abs() < 1e-3 && (z - 4.7999).abs() < 1e-3,
        "{x}, {z}"
    );
    assert_eq!(end.cells, [None, None, None, None]);
}

#[test]
fn a_drop_is_never_a_ground_pick_and_the_ghost_shows_only_while_dragging() {
    let report = run(&acceptance(), (1920, 1080)).expect("the example runs");
    // Neither the press-reacting nor the release-reacting world pick sees a drag.
    assert!(
        report
            .samples
            .iter()
            .all(|s| s.picks.count == 0 && s.picks.releases == 0)
    );
    let mid = &report.samples[1];
    assert_eq!(mid.dragging, Some(report.panels.tiles[2]));
    assert!(mid.ghost_visible);
    let end = report.samples.last().unwrap();
    assert!(!end.ghost_visible);
    assert_eq!(end.cells, [None, None, Some("wait".to_string()), None]);
    assert_eq!(end.drops.count, 1);
}

#[test]
fn a_plain_ground_click_reaches_both_world_picks() {
    let release = drag(GROUND, GROUND, GROUND);
    let report = run(&release, (1920, 1080)).expect("the example runs");
    let end = report.samples.last().unwrap();
    assert_eq!((end.picks.count, end.picks.releases), (1, 1));
    assert_eq!(end.drops.count, 0);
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
