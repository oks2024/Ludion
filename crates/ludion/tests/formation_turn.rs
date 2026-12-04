//! Behavioral proof for the copyable formation example (`crates/ludion/examples/formation_turn.rs`):
//! 24 scattered members form a 6-file block, the unit turns 90°, and every member is on its slot at
//! both checkpoints; the per-tick `WorldHash` trace is identical at 1, 2 and 8 threads.
//!
//! The test compiles the example itself, so it proves the code a game copies.

#[path = "../examples/formation_turn.rs"]
#[allow(dead_code)]
mod example;

use example::{AFTER_TURN_TICKS, ARRIVE_RADIUS, TURN_TICK, build, worst_offset};
use ludion::formations::FormationState;
use ludion_core::par;

const THREAD_COUNTS: [usize; 3] = [1, 2, 8];

/// One run: the hash trace, and the worst slot offset after forming and after the turn, and the
/// unit's final heading.
fn run() -> (Vec<u64>, f32, f32, f32) {
    let (mut engine, unit, members) = build().expect("the example builds");
    let mut hashes = Vec::new();
    let mut tick = |engine: &mut ludion::prelude::Engine| {
        engine.advance_live();
        hashes.push(engine.world_hash().unwrap().as_u64());
    };
    for _ in 0..TURN_TICK {
        tick(&mut engine);
    }
    let formed = worst_offset(engine.world(), &members);
    for _ in 0..AFTER_TURN_TICKS {
        tick(&mut engine);
    }
    let turned = worst_offset(engine.world(), &members);
    let heading = engine
        .world()
        .get::<FormationState>(unit)
        .unwrap()
        .expect("formation_step wrote the state")
        .heading_deg;
    (hashes, formed, turned, heading)
}

#[test]
fn the_block_forms_and_turns_identically_at_1_2_and_8_threads() {
    let runs: Vec<_> = THREAD_COUNTS
        .iter()
        .map(|&threads| par::with_threads(threads, run))
        .collect();
    let (hashes, formed, turned, heading) = &runs[0];
    for (threads, other) in THREAD_COUNTS.iter().zip(&runs).skip(1) {
        assert_eq!(&other.0, hashes, "the trace at {threads} threads differs");
    }
    let limit = ARRIVE_RADIUS + 0.1;
    assert!(*formed <= limit, "after forming a member is {formed} m off");
    assert!(
        *turned <= limit,
        "after the turn a member is {turned} m off"
    );
    assert_eq!(*heading, 90.0);
}
