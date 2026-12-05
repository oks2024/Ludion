//! Behavioral proof for the copyable weapon-trail example (`crates/ludion/examples/weapon_trail.rs`):
//! both swinging blades extract a strip whose points reach one sample past `life`, slow motion packs
//! more points into the same `life`, a rerun extracts bit-identical strips, and the trails change
//! no sim state but their own `Trail` components.
//!
//! The test compiles the example itself, so it proves the code a game copies.

#[path = "../examples/weapon_trail.rs"]
#[allow(dead_code)]
mod example;

use example::{SCENE, StripPoint, build, game, strips};
use ludion::prelude::*;
use ludion::trail::{Trail, TrailHistory};

/// The default `life` both trails use, and one 60 Hz tick, in seconds.
const LIFE: f32 = 0.15;
const TICK: f32 = 1.0 / 60.0;

/// Runs the example at clock `scale` for `ticks` ticks and returns each tick's strips.
fn run(scale: f32, ticks: usize) -> Vec<Vec<Vec<StripPoint>>> {
    let mut engine = build(scale).expect("the example builds");
    (0..ticks)
        .map(|_| {
            engine.advance_live();
            strips(&mut engine)
        })
        .collect()
}

#[test]
fn both_blades_draw_a_strip_that_ends_one_sample_past_life() {
    let last = run(1.0, 30).pop().unwrap();
    assert_eq!(last.len(), 2, "one strip per blade");
    for strip in &last {
        let (oldest, younger) = strip.split_last().expect("a strip has points");
        assert!(younger.len() >= 2, "{strip:?}");
        for &(_, _, age) in younger {
            assert!(
                age <= LIFE + TICK + 1e-6,
                "only the tail point is older: {age}"
            );
        }
        assert!(oldest.2 >= LIFE, "the tail reaches `life`: {}", oldest.2);
        assert!(
            younger.windows(2).all(|w| w[0].2 < w[1].2),
            "newest first: {strip:?}"
        );
        assert_ne!(strip[0].0, oldest.0, "the tip swept");
    }
}

#[test]
fn slow_motion_packs_more_points_into_the_same_life() {
    let full = run(1.0, 30).pop().unwrap();
    let slow = run(0.5, 30).pop().unwrap();
    for (full, slow) in full.iter().zip(&slow) {
        assert!(
            slow.len() > full.len(),
            "slowed {} points, full speed {}",
            slow.len(),
            full.len()
        );
    }
}

#[test]
fn a_rerun_extracts_bit_identical_strips() {
    let bits = |run: Vec<Vec<Vec<StripPoint>>>| -> Vec<u32> {
        run.iter()
            .flatten()
            .flatten()
            .flat_map(|(tip, base, age)| tip.iter().chain(base).chain([age]).map(|f| f.to_bits()))
            .collect()
    };
    let first = bits(run(1.0, 30));
    assert!(!first.is_empty());
    assert_eq!(first, bits(run(1.0, 30)));
}

/// [`SCENE`] with every `Trail` block removed.
fn without_trails(scene: &str) -> String {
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
/// After 30 swinging ticks, removing the two `Trail`s, with their history still in the world,
/// leaves the hash of a world that never had them.
#[test]
fn trails_change_no_other_sim_state() {
    let bare = without_trails(SCENE);
    assert!(!bare.contains("Trail") && bare.contains("tip_alpha"));
    let mut with = build(1.0).expect("builds");
    let mut without = game().build().expect("builds");
    without.load_inline_scene(&bare).expect("loads");
    without
        .world_mut()
        .insert_resource(example::SlowMotion(1.0));
    for _ in 0..30 {
        with.advance_live();
        without.advance_live();
    }
    assert!(!strips(&mut with).is_empty(), "the trails drew");
    let world = with.world_mut();
    let blades: Vec<EntityId> = world.query_ids::<(&Trail,)>().map(|(id, _)| id).collect();
    assert_eq!(blades.len(), 2);
    for blade in blades {
        world.remove::<Trail>(blade).unwrap();
    }
    assert!(
        world.resource::<TrailHistory>().is_some(),
        "the history stays"
    );
    assert_eq!(with.world_hash().unwrap(), without.world_hash().unwrap());
}
