//! Behavioral proof for the copyable target assist example (`crates/ludion/examples/target_assist.rs`):
//! every checkpoint pick is the expected dummy, the dummy behind the wall is never picked, the
//! switch steps one to the left, the hero turns toward its final target at the capped rate without
//! overshooting, and the per-tick `WorldHash` trace is identical at 1, 2 and 8 threads.
//!
//! The test compiles the example itself, so it proves the code a game copies.

#[path = "../examples/target_assist.rs"]
#[allow(dead_code)]
mod example;

use example::{
    CHECKPOINTS, DUMMIES, HIDDEN, LAST_TICK, SWITCH_TICK, TURN_DEG_PER_S, build, pick, yaw,
};
use ludion::target_assist::{wrap_deg, yaw_toward};
use ludion_core::par;
use ludion_core::time::TickRate;

const THREAD_COUNTS: [usize; 3] = [1, 2, 8];

/// One tick's observation: the tick, its pick and the hero's yaw after it.
type Tick = (u64, Option<&'static str>, f32);

/// One run: the hash trace and every tick's observation.
fn run() -> (Vec<u64>, Vec<Tick>) {
    let (mut engine, hero, dummies) = build().expect("the example builds");
    let mut hashes = Vec::new();
    let mut ticks = Vec::new();
    while engine.frame().as_u64() <= LAST_TICK {
        let tick = engine.frame().as_u64();
        engine.advance_live();
        hashes.push(engine.world_hash().unwrap().as_u64());
        ticks.push((
            tick,
            pick(engine.world(), hero, &dummies),
            yaw(engine.world(), hero),
        ));
    }
    (hashes, ticks)
}

fn at(ticks: &[Tick], tick: u64) -> &Tick {
    ticks.iter().find(|t| t.0 == tick).expect("the tick ran")
}

#[test]
fn the_hero_picks_keeps_switches_and_turns_identically_at_1_2_and_8_threads() {
    let runs: Vec<_> = THREAD_COUNTS
        .iter()
        .map(|&threads| par::with_threads(threads, run))
        .collect();
    let (hashes, ticks) = &runs[0];
    for (threads, other) in THREAD_COUNTS.iter().zip(&runs).skip(1) {
        assert_eq!(&other.0, hashes, "the trace at {threads} threads differs");
    }

    for &(tick, want) in &CHECKPOINTS {
        assert_eq!(at(ticks, tick).1, Some(want), "the pick at tick {tick}");
    }
    for &(tick, picked, _) in ticks {
        assert_ne!(picked, Some(HIDDEN), "tick {tick} picked the hidden dummy");
    }

    // The switch steps from `b` to its left neighbour `c`.
    assert_eq!(at(ticks, SWITCH_TICK - 1).1, Some("b"));
    assert_eq!(at(ticks, SWITCH_TICK).1, Some("c"));

    // From the switch on, the yaw closes on `c` by at most one step a tick and never overshoots.
    let step = TURN_DEG_PER_S * TickRate::DEFAULT.seconds_per_tick() as f32;
    let c = DUMMIES.iter().find(|d| d.0 == "c").unwrap();
    let goal = yaw_toward([0.0; 3], example::at_yaw(c.1, c.2)).unwrap();
    let after: Vec<f32> = ticks
        .iter()
        .filter(|t| t.0 >= SWITCH_TICK)
        .map(|t| t.2)
        .collect();
    let mut previous = at(ticks, SWITCH_TICK - 1).2;
    let mut gap = wrap_deg(goal - previous).abs();
    for &yaw in &after {
        assert!(
            wrap_deg(yaw - previous).abs() <= step + 1e-4,
            "turned {previous} → {yaw}, more than {step}°"
        );
        let next_gap = wrap_deg(goal - yaw).abs();
        assert!(next_gap <= gap, "overshot: {gap}° → {next_gap}° off");
        assert!(
            next_gap == 0.0 || wrap_deg(goal - previous).signum() == wrap_deg(goal - yaw).signum(),
            "crossed the goal at {yaw}"
        );
        previous = yaw;
        gap = next_gap;
    }
    assert_eq!(previous, goal, "the final yaw is the target's bearing");
}
