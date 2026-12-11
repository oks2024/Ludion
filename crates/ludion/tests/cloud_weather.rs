//! Behavioral proof for the copyable weather example (`crates/ludion/examples/cloud_weather.rs`):
//! two runs hash the same tick for tick, the weather is hashed state, and the integrated offset
//! stays within one period.
//!
//! The test compiles the example itself, so it proves the code a game copies.

#[path = "../examples/cloud_weather.rs"]
#[allow(dead_code)]
mod example;

use ludion::prelude::*;

/// One full clear front and one full storm front at 60 Hz.
const TICKS: u32 = 2400;
const FRONT_TICKS: usize = 1200;

fn engine() -> Engine {
    let mut engine = example::game().build().expect("the game builds");
    example::load(&mut engine);
    engine
}

fn bits(clouds: &Clouds) -> [u32; 6] {
    [
        clouds.cover,
        clouds.color[0],
        clouds.color[1],
        clouds.color[2],
        clouds.offset[0],
        clouds.offset[1],
    ]
    .map(f32::to_bits)
}

#[test]
fn two_runs_agree_tick_for_tick_and_the_weather_is_hashed() {
    let first = example::run(&mut engine(), TICKS);
    let second = example::run(&mut engine(), TICKS);

    for (tick, (a, b)) in first.iter().zip(&second).enumerate() {
        assert_eq!(a.hash, b.hash, "hash differs at tick {tick}");
        assert_eq!(bits(&a.clouds), bits(&b.clouds), "clouds differ at {tick}");
    }
    let moved = first.windows(2).filter(|w| w[0].hash != w[1].hash).count();
    assert!(moved > first.len() * 9 / 10, "only {moved} hashes moved");
}

#[test]
fn the_fronts_arrive_and_the_offset_stays_within_one_period() {
    let samples = example::run(&mut engine(), TICKS);

    for sample in &samples {
        let period = sample.clouds.period_metres();
        assert_eq!(sample.clouds.drift, [0.0, 0.0]);
        for metres in sample.clouds.offset {
            assert!((0.0..period).contains(&metres), "offset {metres}");
        }
    }
    for (end, front) in [
        (FRONT_TICKS - 1, example::CLEAR),
        (2 * FRONT_TICKS - 1, example::STORM),
    ] {
        let clouds = samples[end].clouds;
        assert!((clouds.cover - front.cover).abs() < 0.01, "{clouds:?}");
        for (channel, target) in clouds.color.iter().zip(front.color) {
            assert!((channel - target).abs() < 0.01, "{clouds:?}");
        }
    }
}

#[test]
fn a_tiny_negative_offset_wraps_inside_the_period() {
    let period = Clouds::default().period_metres();
    let wrapped = example::wrap(-1e-4, period);
    assert!((0.0..period).contains(&wrapped), "offset {wrapped}");
}

#[test]
fn an_offset_at_the_end_of_the_period_wraps() {
    let mut engine = engine();
    let clouds = engine
        .world_mut()
        .single_get_mut::<Environment>()
        .and_then(|environment| environment.clouds.as_mut())
        .expect("the scene has clouds");
    clouds.offset[0] = clouds.period_metres() - 0.05;

    // The wind starts toward +x at 8 m/s, so one tick carries the offset past the period.
    let after = example::run(&mut engine, 1)[0].clouds.offset[0];
    assert!((0.0..1.0).contains(&after), "offset {after}");
}
