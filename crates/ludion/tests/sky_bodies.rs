//! Behavioral proof for the copyable sky-body example (`crates/ludion/examples/sky_bodies.rs`): two
//! runs hash the same tick for tick, the planet's change is hashed state, its size only grows and
//! crosses the swap size once, and the engine draws every body without a diagnostic.
//!
//! The test compiles the example itself, so it proves the code a game copies.

#[path = "../examples/sky_bodies.rs"]
#[allow(dead_code)]
mod example;

use ludion::prelude::*;
use ludion_core::codes::code;

/// One minute at 60 Hz: the whole approach and a stretch held at the nearest distance.
const TICKS: u32 = 3600;

fn engine() -> Engine {
    let mut engine = example::game().build().expect("the game builds");
    example::load(&mut engine);
    engine
}

#[test]
fn two_runs_agree_tick_for_tick_and_the_planet_is_hashed() {
    let first = example::run(&mut engine(), TICKS);
    let second = example::run(&mut engine(), TICKS);

    for (tick, (a, b)) in first.iter().zip(&second).enumerate() {
        assert_eq!(a.hash, b.hash, "hash differs at tick {tick}");
        assert_eq!(a.planet, b.planet, "planet differs at tick {tick}");
    }
    for (tick, pair) in first.windows(2).enumerate() {
        if pair[0].planet != pair[1].planet {
            assert_ne!(pair[0].hash, pair[1].hash, "unhashed change at {tick}");
        }
    }
    assert_ne!(first[0].planet, first[first.len() - 1].planet);
}

#[test]
fn the_size_only_grows_and_crosses_the_swap_size_once() {
    let samples = example::run(&mut engine(), TICKS);
    let sizes: Vec<f32> = samples.iter().map(|s| s.planet.angular_size_deg).collect();

    assert!(sizes.iter().all(|size| *size > 0.0 && *size <= 90.0));
    assert!(sizes.windows(2).all(|w| w[1] >= w[0]), "the size shrank");
    let crossings = sizes
        .windows(2)
        .filter(|w| w[0] <= example::SWAP_DEG && w[1] > example::SWAP_DEG)
        .count();
    assert_eq!(crossings, 1);
}

#[test]
fn every_body_draws_and_nothing_is_reported() {
    let mut engine = engine();
    example::run(&mut engine, TICKS);
    let scene = engine.extract_present_scene().expect("extracts").0;

    assert_eq!(scene.sky_bodies.len(), 3);
    assert_eq!(
        scene.sky_bodies.iter().filter(|body| body.on_sun).count(),
        1
    );
    let diagnostics = engine
        .world()
        .resource::<ludion_engine::Diagnostics>()
        .expect("the engine keeps diagnostics");
    for degraded in [
        code::SKY_BODY_INVALID,
        code::SKY_BODY_CAP,
        code::SKY_BODY_FOLLOWS_LIGHT_DUPLICATE,
    ] {
        assert_eq!(diagnostics.reported(degraded).count(), 0, "{degraded:?}");
    }
}
