//! Behavioral proof for the copyable cover places example
//! (`crates/ludion/examples/cover_places.rs`): no two holds on one place are ever closer than
//! `spot_spacing`, a pushed crate's holder loses it the tick after the push and hides elsewhere,
//! and the run ends in the same world at 1 and 8 threads.
//!
//! The test compiles the example itself, so it proves the code a game copies.

#[path = "../examples/cover_places.rs"]
#[allow(dead_code)]
mod example;

use example::{LAST_TICK, PUSH_TICK, advance, build, find, holders};
use ludion::prelude::*;
use ludion_core::par;

fn assert_no_conflicts(world: &World, tick: u64) {
    let spacing = CoverConfig::default().spot_spacing;
    let held: Vec<CoverSpot> = holders(world)
        .into_iter()
        .filter(|(_, h)| h.state == CoverHoldState::Held)
        .map(|(_, h)| h.spot.expect("a held spot"))
        .collect();
    for (i, a) in held.iter().enumerate() {
        for b in &held[i + 1..] {
            assert!(
                a.place != b.place || (a.along - b.along).abs() >= spacing,
                "tick {tick}: {a:?} and {b:?}"
            );
        }
    }
}

fn holder(world: &World, id: EntityId) -> CoverHolder {
    world
        .component::<CoverHolder>(id)
        .expect("a holder")
        .clone()
}

#[test]
fn holds_never_conflict_and_a_pushed_crate_is_left_for_another_spot() {
    let mut engine = build().expect("boots");
    let mut pushed = None;
    let mut held_again = None;
    while engine.frame().as_u64() <= LAST_TICK {
        let tick = engine.frame().as_u64();
        pushed = pushed.or(advance(&mut engine));
        let world = engine.world();
        assert_no_conflicts(world, tick);
        let Some(agent) = pushed else {
            continue;
        };
        let now = holder(world, agent);
        let crate_ = find(world, "yard_crate");
        if tick == PUSH_TICK + 1 {
            assert_eq!(now.state, CoverHoldState::Lost);
            assert_eq!(now.reason, Some(CoverHoldReason::Moving));
        }
        if tick > PUSH_TICK + 1 && held_again.is_none() && now.state == CoverHoldState::Held {
            assert!(!now.sources.contains(&crate_), "elsewhere");
            held_again = Some(tick);
        }
    }
    assert!(pushed.is_some(), "an agent held the yard crate");
    let held_again = held_again.expect("hid again");
    assert!(held_again <= PUSH_TICK + 30, "at tick {held_again}");
    let held = holders(engine.world())
        .iter()
        .filter(|(_, h)| h.state == CoverHoldState::Held)
        .count();
    assert_eq!(held, 7, "the player and six agents");
}

fn final_hash(threads: usize) -> u64 {
    par::with_threads(threads, || {
        let mut engine = build().expect("boots");
        while engine.frame().as_u64() <= LAST_TICK {
            advance(&mut engine);
        }
        engine.world_hash().expect("hashable").as_u64()
    })
}

#[test]
fn the_run_ends_in_the_same_world_at_1_and_8_threads() {
    assert_eq!(final_hash(1), final_hash(8));
}
