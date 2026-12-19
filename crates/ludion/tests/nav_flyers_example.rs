//! Behavioral proof for the copyable flyer example (`crates/ludion/examples/nav_flyers.rs`): the pursuer
//! gets round the pillar, catches the runner and holds station, the same way on every run.
//!
//! The test compiles the example itself, so it proves the code a game copies.

#[path = "../examples/nav_flyers.rs"]
#[allow(dead_code)]
mod example;

use example::{CATCH_BY_TICK, MIN_CLEARANCE, MIN_SEPARATION, run};

#[test]
fn the_pursuer_rounds_the_pillar_and_holds_station() {
    let outcome = run().expect("the example runs");
    assert!(outcome.passes(), "{outcome:?}");
    assert!(outcome.caught_tick.is_some_and(|t| t <= CATCH_BY_TICK));
    assert!(outcome.closest_to_pillar >= MIN_CLEARANCE, "{outcome:?}");
    assert!(outcome.closest_to_runner >= MIN_SEPARATION, "{outcome:?}");
}

#[test]
fn two_runs_measure_the_same() {
    assert_eq!(
        run().expect("the example runs"),
        run().expect("the example runs")
    );
}
