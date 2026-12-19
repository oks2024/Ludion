//! Behavioral proof for the copyable one-point trail example
//! (`crates/ludion/examples/ribbon_trail.rs`): the moving point extracts one ribbon strip reaching
//! one sample past `life`, a rerun is bit-identical, a marked jump cuts the history, and the trail
//! changes no sim state but its own `Trail` component.
//!
//! The test compiles the example itself, so it proves the code a game copies.

#[path = "../examples/ribbon_trail.rs"]
#[allow(dead_code)]
mod example;

use example::{Mover, SCENE, Strip, build, game, strips};
use ludion::prelude::*;
use ludion::trail::{Trail, TrailHistory};

/// The scene's `life`, and one 60 Hz tick, in seconds.
const LIFE: f32 = 1.0;
const TICK: f32 = 1.0 / 60.0;

/// The tick the mover jumps on, and how far along +X.
const JUMP_TICK: u64 = 70;
const JUMP_M: f32 = 100.0;

fn advance(engine: &mut Engine, ticks: usize) {
    for _ in 0..ticks {
        engine.advance_live();
    }
}

#[test]
fn the_ribbon_ends_one_sample_past_life() {
    let mut engine = build().expect("the example builds");
    advance(&mut engine, 90);
    let drawn = strips(&mut engine);
    let [Strip { points, ribbon }] = drawn.as_slice() else {
        panic!("one strip: {drawn:?}");
    };
    assert_eq!(*ribbon, Some((0.3, 0.0)));
    let (oldest, younger) = points.split_last().expect("a strip has points");
    assert!(younger.len() >= 2);
    assert!(younger.iter().all(|p| p.2 <= LIFE + TICK + 1e-6));
    assert!(oldest.2 >= LIFE, "the tail reaches `life`: {}", oldest.2);
    assert!(points.windows(2).all(|w| w[0].2 < w[1].2), "newest first");
    assert!(
        points.iter().all(|p| p.0 == p.1),
        "a one-point sample stores base = tip"
    );
    assert_ne!(points[0].0, oldest.0, "the point moved");
}

#[test]
fn a_rerun_extracts_bit_identical_strips() {
    let run = || -> Vec<u32> {
        let mut engine = build().expect("the example builds");
        (0..90)
            .flat_map(|_| {
                engine.advance_live();
                strips(&mut engine)
            })
            .flat_map(|strip| strip.points)
            .flat_map(|(tip, base, age)| tip.into_iter().chain(base).chain([age]))
            .map(f32::to_bits)
            .collect()
    };
    let first = run();
    assert!(!first.is_empty());
    assert_eq!(first, run());
}

/// Moves every [`Mover`] `JUMP_M` along +X from [`JUMP_TICK`] on, marking the jump itself with
/// `NoInterpolate`.
fn jump(world: &mut World, ctx: &SystemCtx) {
    let now = ctx.game_time.ticks();
    if now < JUMP_TICK {
        return;
    }
    let movers: Vec<EntityId> = world.query_ids::<(&Mover,)>().map(|(id, _)| id).collect();
    for mover in movers {
        if let Some(transform) = world.component_mut::<Transform>(mover) {
            transform.translation[0] += JUMP_M;
        }
        if now == JUMP_TICK {
            world
                .insert(mover, NoInterpolate)
                .expect("the mover is live");
        }
    }
}

#[test]
fn a_marked_jump_cuts_the_ribbon() {
    let mut engine = game()
        .system("jump", jump)
        .build()
        .expect("the example builds");
    engine.load_inline_scene(SCENE).expect("loads");
    advance(&mut engine, 90);
    let drawn = strips(&mut engine);
    assert_eq!(drawn.len(), 1);
    let points = &drawn[0].points;
    assert!(points.len() >= 2);
    assert!(
        points.iter().all(|p| p.0[0] > JUMP_M / 2.0),
        "no point near the old position: {points:?}"
    );
}

/// [`SCENE`] with the `Trail` block removed.
fn without_trail(scene: &str) -> String {
    let mut out = String::new();
    let mut skipping = false;
    for line in scene.lines() {
        let indent = line.len() - line.trim_start().len();
        if line.trim_start() == "Trail:" {
            skipping = true;
            continue;
        }
        if skipping && indent > 6 {
            continue;
        }
        skipping = false;
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// The `Trail` component is scene state and hashed like any other; its sampled history is not.
#[test]
fn the_trail_changes_no_other_sim_state() {
    let bare = without_trail(SCENE);
    assert!(!bare.contains("Trail") && bare.contains("mover"));
    let mut with = build().expect("builds");
    let mut without = game().build().expect("builds");
    without.load_inline_scene(&bare).expect("loads");
    advance(&mut with, 90);
    advance(&mut without, 90);
    assert!(!strips(&mut with).is_empty(), "the trail drew");
    let world = with.world_mut();
    let trails: Vec<EntityId> = world.query_ids::<(&Trail,)>().map(|(id, _)| id).collect();
    assert_eq!(trails.len(), 1);
    world.remove::<Trail>(trails[0]).unwrap();
    assert!(
        world.resource::<TrailHistory>().is_some(),
        "the history stays"
    );
    assert_eq!(with.world_hash().unwrap(), without.world_hash().unwrap());
}
