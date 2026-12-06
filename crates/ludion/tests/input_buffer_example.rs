//! Behavioral proof for the copyable input buffer example (`crates/ludion/examples/input_buffer.rs`):
//! an early press fires once when the move ends, a press older than the window expires, two saved
//! presses fire in press order, and a held or slowed game clock keeps a press instead of expiring it.
//!
//! The test compiles the example itself, so it proves the code a game copies.

#[path = "../examples/input_buffer.rs"]
#[allow(dead_code)]
mod example;

use example::{Press, SCENARIOS, SLOW_MOTION, TAP_DURING_HOLD, run};

const ATTACK: u32 = 1;
const DODGE: u32 = 2;

fn moves(log: &[Press]) -> Vec<(u32, u64)> {
    log.iter().map(|p| (p.action, p.frame)).collect()
}

#[test]
fn an_early_press_fires_once_when_the_move_ends() {
    let log = run(&SCENARIOS[0]).expect("the example runs");
    assert_eq!(moves(&log), [(ATTACK, 2), (ATTACK, 12)]);
}

#[test]
fn a_press_older_than_the_window_expires() {
    let log = run(&SCENARIOS[1]).expect("the example runs");
    assert_eq!(moves(&log), [(ATTACK, 2)], "the dodge aged out by frame 12");
}

#[test]
fn two_saved_presses_fire_in_press_order() {
    let log = run(&SCENARIOS[2]).expect("the example runs");
    assert_eq!(moves(&log), [(ATTACK, 2), (DODGE, 12), (ATTACK, 18)]);
}

#[test]
fn a_press_made_during_a_hold_is_saved_and_fires_after_it() {
    // The dodge is tapped on sim frame 20, inside the 9..40 hold, when the guarded system does not
    // run; the unguarded saver still records it, and it starts on game frame 12 once the hold ends.
    let log = run(&TAP_DURING_HOLD).expect("the example runs");
    assert_eq!(moves(&log), [(ATTACK, 2), (DODGE, 12)]);
}

#[test]
fn a_held_or_slowed_game_clock_keeps_the_press() {
    for scenario in [&SCENARIOS[3], &SLOW_MOTION] {
        let log = run(scenario).expect("the example runs");
        assert_eq!(moves(&log), [(ATTACK, 2), (DODGE, 12)], "{}", scenario.name);
    }
}
