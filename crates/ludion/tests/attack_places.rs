//! Behavioral proof for the copyable attack places example
//! (`crates/ludion/examples/attack_places.rs`): no hero ever has more attackers than its effective
//! limit; a raised limit admits waiters at once and a lowered one demotes at the step; a fallen
//! attacker's turn goes to the earliest waiter and its place to the earliest refused soldier; one
//! hero's limit changes leave the other's queue untouched; and the per-tick `WorldHash` trace is
//! identical at 1 and 8 threads and across a snapshot restore.
//!
//! The test compiles the example itself, so it proves the code a game copies.

#[path = "../examples/attack_places.rs"]
#[allow(dead_code)]
mod example;

use example::{
    ALLY_LIMIT, ALLY_TICK, Battle, DEATH_TICK, LAST_TICK, Pressure, advance, attackers_of, build,
    find, game, limit, tally,
};
use ludion::attack_places::{AttackPlaces, AttackState, Attacker};
use ludion::prelude::*;
use ludion_core::par;
use ludion_protocol::command::EngineRestoreParams;
use ludion_protocol::{Command, ResponseBody};

/// What one tick left behind, per hero: its limit, ring size, tally and attackers.
struct Tick {
    limits: [u32; 2],
    counts: [u32; 2],
    tallies: [[usize; 3]; 2],
    attackers: [Vec<(EntityId, Attacker)>; 2],
    fallen: Option<EntityId>,
}

fn observe(world: &World, battle: &Battle, fallen: Option<EntityId>) -> Tick {
    Tick {
        limits: battle.heroes.map(|hero| limit(world, hero)),
        counts: battle.heroes.map(|hero| {
            world
                .component::<AttackPlaces>(hero)
                .map_or(0, |p| p.ring.count)
        }),
        tallies: battle.heroes.map(|hero| tally(world, hero)),
        attackers: battle.heroes.map(|hero| attackers_of(world, hero)),
        fallen,
    }
}

/// One run: the hash trace and every tick's observation; `pressure: false` takes `hero_a` off the
/// pressure schedule.
fn run(pressure: bool) -> (Vec<u64>, Vec<Tick>) {
    let (mut engine, battle) = build().expect("the example builds");
    if !pressure {
        engine
            .world_mut()
            .remove::<Pressure>(battle.heroes[0])
            .unwrap();
    }
    let mut hashes = Vec::new();
    let mut ticks = Vec::new();
    while engine.frame().as_u64() <= LAST_TICK {
        let fallen = advance(&mut engine, &battle);
        hashes.push(engine.world_hash().unwrap().as_u64());
        ticks.push(observe(engine.world(), &battle, fallen));
    }
    (hashes, ticks)
}

fn attacking(tick: &Tick, hero: usize) -> usize {
    tick.tallies[hero][0]
}

/// The attacker in `state` with the smallest `(since, id)`.
fn earliest(list: &[(EntityId, Attacker)], state: AttackState) -> (EntityId, Attacker) {
    list.iter()
        .filter(|(_, a)| a.state == state)
        .min_by_key(|(id, a)| (a.since, *id))
        .cloned()
        .unwrap_or_else(|| panic!("someone is {state:?}"))
}

fn find_in(list: &[(EntityId, Attacker)], id: EntityId) -> &Attacker {
    &list
        .iter()
        .find(|(i, _)| *i == id)
        .expect("still attacks")
        .1
}

#[test]
fn limits_hold_grow_and_shrink_and_a_fallen_attackers_turn_goes_first_come_first_served() {
    let (hashes, ticks) = par::with_threads(1, || run(true));

    for (t, tick) in ticks.iter().enumerate() {
        for hero in 0..2 {
            let effective = tick.limits[hero].min(tick.counts[hero]) as usize;
            assert!(
                attacking(tick, hero) <= effective,
                "hero {hero} at tick {t}: {} attack over a limit of {effective}",
                attacking(tick, hero)
            );
        }
    }

    // A raised limit is filled within a tick; the lowered one demotes at the step itself.
    let mut raises = 0;
    for t in 1..ticks.len() {
        let (before, now) = (ticks[t - 1].limits[0], ticks[t].limits[0]);
        if now > before {
            raises += 1;
            let filled = (t..=t + 1).any(|u| attacking(&ticks[u], 0) == now as usize);
            assert!(
                filled,
                "the limit rose to {now} at tick {t} and was not filled"
            );
        }
    }
    assert_eq!(raises, 5, "the limit grows from 1 to 6");
    let ally = (1..ticks.len())
        .find(|&t| ticks[t].limits[0] < ticks[t - 1].limits[0])
        .expect("the ally arrives");
    assert_eq!(ticks[ally].limits[0], ALLY_LIMIT);
    assert!(
        (ally as u64).abs_diff(ALLY_TICK) <= 1,
        "the ally arrives at {ally}"
    );
    for (t, tick) in ticks.iter().enumerate().skip(ally) {
        assert!(attacking(tick, 0) <= ALLY_LIMIT as usize, "tick {t}");
    }
    assert_eq!(attacking(&ticks[ally], 0), ALLY_LIMIT as usize);

    // The fallen attacker's turn goes to the earliest waiter, its place to the earliest refused.
    let death = DEATH_TICK as usize;
    let fallen = ticks[death].fallen.expect("one attacker of hero_a falls");
    let before = &ticks[death - 1].attackers[0];
    let after = &ticks[death].attackers[0];
    let lost = before
        .iter()
        .find(|(id, _)| *id == fallen)
        .map(|(_, a)| a.clone())
        .unwrap();
    assert_eq!(lost.state, AttackState::Attacking);
    let (waiter, _) = earliest(before, AttackState::Waiting);
    let (refused, _) = earliest(before, AttackState::Refused);
    assert_eq!(find_in(after, waiter).state, AttackState::Attacking);
    let seated = find_in(after, refused);
    assert_eq!(seated.state, AttackState::Waiting);
    assert_eq!(seated.place, lost.place, "the fallen place is taken");
    assert_eq!(seated.point, lost.point);
    assert!(after.iter().all(|(id, _)| *id != fallen));
    assert_eq!(attacking(&ticks[death], 0), ALLY_LIMIT as usize);

    // hero_b's queue is the same whether or not hero_a is under pressure.
    let (_, calm) = par::with_threads(1, || run(false));
    assert!(calm.iter().all(|tick| tick.limits[0] == 1));
    for (t, (pressed, calm)) in ticks.iter().zip(&calm).enumerate() {
        assert_eq!(pressed.tallies[1], calm.tallies[1], "hero_b's tally at {t}");
        assert_eq!(
            pressed.attackers[1], calm.attackers[1],
            "hero_b's queue at {t}"
        );
    }
    assert_eq!(ticks.last().unwrap().tallies[1], [3, 5, 0]);

    let (other, _) = par::with_threads(8, || run(true));
    assert_eq!(other, hashes, "the trace at 8 threads differs");
    assert!(hashes.windows(2).any(|w| w[0] != w[1]));
}

fn trace(engine: &mut Engine, battle: &Battle, until: u64) -> Vec<u64> {
    let mut hashes = Vec::new();
    while engine.frame().as_u64() <= until {
        advance(engine, battle);
        hashes.push(engine.world_hash().unwrap().as_u64());
    }
    hashes
}

#[test]
fn a_restore_continues_bit_identically() {
    let (mut original, battle) = build().expect("the example builds");
    trace(&mut original, &battle, 100);
    let snapshot = match original.execute(Command::EngineSnapshot).unwrap().body {
        ResponseBody::Snapshot { snapshot } => snapshot,
        other => panic!("expected a snapshot, got {other:?}"),
    };
    let reference = trace(&mut original, &battle, LAST_TICK);

    let mut restored = game().build().expect("boots");
    match restored
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .unwrap()
        .body
    {
        ResponseBody::Restored { .. } => {}
        other => panic!("expected a restore, got {other:?}"),
    }
    let world = restored.world();
    let heroes = [find(world, "hero_a"), find(world, "hero_b")];
    assert_eq!(heroes, battle.heroes);
    let resumed = Battle {
        heroes,
        soldiers: [Vec::new(), Vec::new()],
    };
    assert_eq!(trace(&mut restored, &resumed, LAST_TICK), reference);
}
