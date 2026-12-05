//! Behavioral proof for the copyable textured-particles example
//! (`crates/ludion/examples/textured_particles.rs`): reruns and re-extracts draw identical cells,
//! the looping sheet advances as particles age, and a held gameplay clock holds every frame.
//!
//! The test compiles the example itself, so it proves the code a game copies.

#[path = "../examples/textured_particles.rs"]
#[allow(dead_code)]
mod example;

use example::{SCENE, build, drawn, game};
use ludion::prelude::*;

type Drawn = Vec<(Option<usize>, [f32; 4], f32)>;

fn stepped(engine: &mut Engine, ticks: usize) {
    for _ in 0..ticks {
        engine.advance_live();
    }
}

/// The looping smoke's cells (the emitter without `soft`), as bits.
fn smoke_cells(drawn: &Drawn) -> Vec<[u32; 4]> {
    let mut cells: Vec<[u32; 4]> = drawn
        .iter()
        .filter(|(_, _, soft)| *soft == 0.0)
        .map(|(_, uv, _)| uv.map(f32::to_bits))
        .collect();
    cells.sort_unstable();
    cells
}

#[test]
fn two_fresh_engines_draw_identical_cells() {
    let mut first = build().expect("the example builds");
    let mut second = build().expect("the example builds");
    stepped(&mut first, 25);
    stepped(&mut second, 25);
    let drawn_first = drawn(&mut first);
    assert!(!drawn_first.is_empty());
    assert_eq!(drawn_first, drawn(&mut second));
}

#[test]
fn extracting_twice_at_one_tick_draws_the_same() {
    let mut engine = build().expect("the example builds");
    stepped(&mut engine, 15);
    assert_eq!(drawn(&mut engine), drawn(&mut engine));
}

#[test]
fn the_looping_sheet_advances_as_particles_age() {
    let mut engine = build().expect("the example builds");
    stepped(&mut engine, 10);
    let at_10 = smoke_cells(&drawn(&mut engine));
    stepped(&mut engine, 10);
    let at_20 = smoke_cells(&drawn(&mut engine));
    assert!(!at_10.is_empty() && !at_20.is_empty());
    assert_ne!(
        at_10, at_20,
        "the smoke's frames moved between tick 10 and tick 20"
    );
}

/// Holds the game clock over frames 20..=39.
fn freeze_window(world: &mut World, ctx: &SystemCtx) {
    if (20..=39).contains(&ctx.frame.as_u64()) {
        world.resource_mut::<GameClock>().unwrap().hold();
    }
}

#[test]
fn a_held_clock_holds_every_frame() {
    let mut engine = game()
        .system("freeze_window", freeze_window)
        .build()
        .expect("the engine builds");
    engine.load_inline_scene(SCENE).expect("the scene loads");
    stepped(&mut engine, 25);
    let held = drawn(&mut engine);
    assert!(!held.is_empty());
    for _ in 0..10 {
        stepped(&mut engine, 1);
        assert_eq!(
            drawn(&mut engine),
            held,
            "a held clock draws the same cells"
        );
    }
}

fn half_speed(world: &mut World, _ctx: &SystemCtx) {
    world.resource_mut::<GameClock>().unwrap().scale(0.5);
}

#[test]
fn half_speed_draws_at_tick_2k_what_full_speed_draws_at_k() {
    let mut plain = build().expect("the example builds");
    let mut slowed = game()
        .system("half_speed", half_speed)
        .build()
        .expect("the engine builds");
    slowed.load_inline_scene(SCENE).expect("the scene loads");
    let mut plain_cells = Vec::new();
    let mut at = 0;
    for k in [10, 15, 20] {
        stepped(&mut plain, k - at);
        stepped(&mut slowed, 2 * (k - at));
        at = k;
        let full = smoke_cells(&drawn(&mut plain));
        assert!(!full.is_empty());
        assert_eq!(
            smoke_cells(&drawn(&mut slowed)),
            full,
            "tick {} at half speed is tick {k}",
            2 * k
        );
        plain_cells.push(full);
    }
    assert_ne!(
        plain_cells[0], plain_cells[2],
        "the cells move between ticks 10 and 20, so the comparison is not vacuous"
    );
}
