//! Behavioral proof for the copyable transport example
//! (`crates/ludion/examples/world_tween_playback.rs`): each control lands the playhead where it
//! says, a rewind draws the pose forward play drew, and the sim hash never learns of it.
//!
//! The test compiles the example itself, so it proves the code a game copies.

#[path = "../examples/world_tween_playback.rs"]
#[allow(dead_code)]
mod example;

use ludion::prelude::*;

#[test]
fn every_control_lands_on_its_beat_and_a_rewind_redraws_the_same_pose() {
    let mut engine = example::game().build().expect("the game builds");
    let phases = example::play(&mut engine);

    let at: Vec<f64> = phases.iter().map(|phase| phase.at).collect();
    assert_eq!(at, [60.0, 120.0, 180.0, 180.0, 240.0, 60.0]);

    let bits = |i: usize| phases[i].translation.map(f32::to_bits);
    assert_eq!(bits(5), bits(0));
    assert_ne!(bits(4), bits(0));
}

#[test]
fn the_transport_does_not_move_the_sim_hash() {
    let mut with = example::game().build().expect("the game builds");
    let mut without = Engine::builder().build().expect("the engine builds");
    example::play(&mut with);
    let still = example::play(&mut without);
    assert_eq!(still[0].at, 0.0, "nothing advances the playhead");
    assert_eq!(with.world_hash().unwrap(), without.world_hash().unwrap());
}
