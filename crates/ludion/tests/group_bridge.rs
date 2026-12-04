//! Behavioral proof for the copyable group-movement example (`crates/ludion/examples/group_bridge.rs`):
//! two units cross one bridge in opposite directions; B queues, the two never hold the bridge in
//! opposite directions at once, each narrows to two files on it, both arrive and every member ends on
//! its slot; the per-tick `WorldHash` trace is identical at 1, 2 and 8 threads.
//!
//! The test compiles the example itself, so it proves the code a game copies.

#[path = "../examples/group_bridge.rs"]
#[allow(dead_code)]
mod example;

use example::{ARRIVE_RADIUS, Outcome, build, run_until_done};
use ludion_core::par;

const THREAD_COUNTS: [usize; 3] = [1, 2, 8];
/// The run settles in about 2,200 ticks.
const MAX_TICKS: u64 = 3000;

/// One run: the hash trace and what it saw.
fn run() -> (Vec<u64>, Outcome) {
    let (mut engine, units) = build().expect("the example builds");
    let mut hashes = Vec::new();
    let out = run_until_done(&mut engine, &units, MAX_TICKS, |engine| {
        hashes.push(engine.world_hash().unwrap().as_u64());
    });
    (hashes, out)
}

#[test]
fn two_units_take_the_bridge_one_direction_at_a_time_identically_at_1_2_and_8_threads() {
    let runs: Vec<_> = THREAD_COUNTS
        .iter()
        .map(|&threads| par::with_threads(threads, run))
        .collect();
    let (hashes, out) = &runs[0];
    for (threads, other) in THREAD_COUNTS.iter().zip(&runs).skip(1) {
        assert_eq!(&other.0, hashes, "the trace at {threads} threads differs");
    }
    assert!(out.b_queued, "B queues behind A: {out:?}");
    assert!(
        !out.opposite_overlap,
        "never both on the bridge opposite: {out:?}"
    );
    assert_eq!(out.widest_crossing, Some(2), "{out:?}");
    assert!(out.both_arrived, "{out:?}");
    assert!(out.worst_offset <= ARRIVE_RADIUS + 0.1, "{out:?}");
}
