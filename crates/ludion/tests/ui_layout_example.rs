//! Behavioral proof for the copyable layout example (`crates/ludion/examples/ui_layout.rs`): the card
//! grid and the order menu draw in their slots and stay in their corners at 16:9 and 21:9, and
//! `ui_hit` agrees with what is drawn.
//!
//! The test compiles the example itself, so it proves the code a game copies.

#[path = "../examples/ui_layout.rs"]
#[allow(dead_code)]
mod example;

use example::{Frame, run};

#[test]
fn the_grid_and_menu_hold_their_slots_at_16_9_and_21_9() {
    let frames = run().expect("the example runs");
    let expected = |viewport, button_x| Frame {
        viewport,
        card_0: [36.0, 36.0, 140.0, 180.0],
        card_23: [776.0, 600.0, 140.0, 180.0],
        button_4: [button_x, 996.0, 280.0, 48.0],
        hit_card: true,
        hit_gap: false,
        hit_button: true,
    };
    assert_eq!(
        frames,
        [
            expected((1920, 1080), 1604.0),
            expected((2520, 1080), 2204.0)
        ]
    );
}
