//! Behavioral proof for the copyable crowd example (`crates/ludion/examples/ai_crowd_levels.rs`):
//! a soldier on each hero's path goes `full` as its hero nears and back to its far level once both
//! heroes are past `mid_m + hysteresis_m`; every soldier within `near_m` of either hero is `full` on
//! every tick; no soldier starves; squads think every tick; and the per-tick `WorldHash` trace is
//! identical at 1, 2 and 8 threads and across a mid-run snapshot restore.
//!
//! The test compiles the example itself, so it proves the code a game copies.

#[path = "../examples/ai_crowd_levels.rs"]
#[allow(dead_code)]
mod example;

use example::{
    Crowd, FAR_PERIOD, HYSTERESIS_M, LAST_TICK, MID_M, MID_PERIOD, NEAR_M, build, cell, drill,
    game, is_member, position,
};
use ludion::ai::{AiLevel, AiRate};
use ludion::prelude::*;
use ludion_core::par;
use ludion_protocol::command::EngineRestoreParams;
use ludion_protocol::{Command, ResponseBody};

const THREAD_COUNTS: [usize; 3] = [1, 2, 8];

/// What one tick left behind: the heroes' positions, and per soldier (grid order) its rate and
/// update count, per squad its update record.
struct Tick {
    heroes: [[f32; 3]; 2],
    rates: Vec<AiRate>,
    updates: Vec<u32>,
    last_update: Vec<u64>,
    max_gap: Vec<u64>,
    squads: Vec<example::Drill>,
}

fn observe(world: &World, crowd: &Crowd) -> Tick {
    Tick {
        heroes: crowd.heroes.map(|hero| position(world, hero)),
        rates: crowd
            .soldiers
            .iter()
            .map(|&id| world.component::<AiRate>(id).cloned().unwrap())
            .collect(),
        updates: crowd
            .soldiers
            .iter()
            .map(|&id| drill(world, id).updates)
            .collect(),
        last_update: crowd
            .soldiers
            .iter()
            .map(|&id| drill(world, id).last_update)
            .collect(),
        max_gap: crowd
            .soldiers
            .iter()
            .map(|&id| drill(world, id).max_gap)
            .collect(),
        squads: crowd.squads.iter().map(|&id| drill(world, id)).collect(),
    }
}

/// One run: the hash trace and every tick's observation.
fn run() -> (Vec<u64>, Vec<Tick>) {
    let (mut engine, crowd) = build().expect("the example builds");
    let mut hashes = Vec::new();
    let mut ticks = Vec::new();
    while engine.frame().as_u64() <= LAST_TICK {
        engine.advance_live();
        hashes.push(engine.world_hash().unwrap().as_u64());
        ticks.push(observe(engine.world(), &crowd));
    }
    (hashes, ticks)
}

fn d2(a: [f32; 3], b: [f32; 3]) -> f32 {
    let (x, y, z) = (a[0] - b[0], a[1] - b[1], a[2] - b[2]);
    x * x + y * y + z * z
}

/// Squared distance from `at` to the nearer hero.
fn nearest(tick: &Tick, at: [f32; 3]) -> f32 {
    d2(at, tick.heroes[0]).min(d2(at, tick.heroes[1]))
}

fn grid() -> impl Iterator<Item = (usize, usize, usize)> {
    (0..example::GRID)
        .flat_map(|row| (0..example::GRID).map(move |col| (row * example::GRID + col, row, col)))
}

/// The far level of the soldier at `(row, col)`.
fn far(row: usize, col: usize) -> AiRate {
    if is_member(row, col) {
        AiRate {
            level: AiLevel::GroupOnly,
            ..AiRate::default()
        }
    } else {
        AiRate {
            level: AiLevel::Reduced,
            period_ticks: FAR_PERIOD,
        }
    }
}

fn period(rate: &AiRate) -> u64 {
    match rate.level {
        AiLevel::Full => 1,
        _ => u64::from(rate.period_ticks),
    }
}

/// The soldier at `(row, col)` starts far, goes `full` while its hero passes, and is far again
/// from the first tick after that both heroes are beyond `mid_m + hysteresis_m`.
fn passes(ticks: &[Tick], hero: usize, row: usize, col: usize) {
    let i = row * example::GRID + col;
    let at = cell(row, col);
    let far = far(row, col);
    assert_eq!(ticks[0].rates[i], far, "({row}, {col}) starts far");
    let closest = (0..ticks.len())
        .min_by(|&a, &b| d2(at, ticks[a].heroes[hero]).total_cmp(&d2(at, ticks[b].heroes[hero])))
        .unwrap();
    assert!(d2(at, ticks[closest].heroes[hero]) < NEAR_M * NEAR_M);
    assert_eq!(
        ticks[closest].rates[i].level,
        AiLevel::Full,
        "({row}, {col}) is full as hero {hero} passes"
    );
    let out = (MID_M + HYSTERESIS_M) * (MID_M + HYSTERESIS_M);
    let gone = (closest..ticks.len())
        .find(|&t| nearest(&ticks[t], at) > out)
        .expect("both heroes walk away");
    for (t, tick) in ticks.iter().enumerate().skip(gone) {
        assert_eq!(tick.rates[i], far, "({row}, {col}) at tick {t}");
    }
}

#[test]
fn soldiers_think_at_full_rate_only_near_a_hero_identically_at_1_2_and_8_threads() {
    let runs: Vec<_> = THREAD_COUNTS
        .iter()
        .map(|&threads| par::with_threads(threads, run))
        .collect();
    let (hashes, ticks) = &runs[0];
    for (threads, other) in THREAD_COUNTS.iter().zip(&runs).skip(1) {
        assert_eq!(&other.0, hashes, "the trace at {threads} threads differs");
    }
    assert!(hashes.windows(2).any(|w| w[0] != w[1]));

    // (a) One soldier beside each hero's path, x = 16.5 m on A's and z = −16.5 m on B's: a loner
    // on A's path, a squad member on B's.
    passes(ticks, 0, 7, 12);
    passes(ticks, 1, 1, 7);
    assert!(!is_member(7, 12) && is_member(1, 7));

    // (b) Within `near_m` of either hero is `full`, on every tick.
    for (t, tick) in ticks.iter().enumerate() {
        for (i, row, col) in grid() {
            if nearest(tick, cell(row, col)) < NEAR_M * NEAR_M {
                assert_eq!(
                    tick.rates[i].level,
                    AiLevel::Full,
                    "({row}, {col}) at tick {t}"
                );
            }
        }
    }

    // (c) No starvation: a soldier's gap between two updates never exceeds the longer of the
    // periods in force at the two updates; a group_only member never updates; squads think every
    // tick.
    let mut levels_seen = [false; 3];
    for (i, row, col) in grid() {
        let mut last: Option<(u64, u64)> = None;
        for (t, tick) in ticks.iter().enumerate() {
            let rate = &tick.rates[i];
            levels_seen[match rate.level {
                AiLevel::Full => 0,
                AiLevel::Reduced => 1,
                AiLevel::GroupOnly => 2,
            }] = true;
            let before = if t == 0 { 0 } else { ticks[t - 1].updates[i] };
            let updated = tick.updates[i] != before;
            assert!(tick.updates[i] - before <= 1, "({row}, {col}) at tick {t}");
            if rate.level == AiLevel::GroupOnly {
                assert!(
                    !updated,
                    "({row}, {col}) updated while group_only at tick {t}"
                );
                last = None;
                continue;
            }
            if !updated {
                continue;
            }
            let now = tick.last_update[i];
            if let Some((at, was)) = last {
                let allowed = was.max(period(rate));
                assert!(
                    now - at <= allowed,
                    "({row}, {col}) waited {} ticks for its update at tick {t} (allowed {allowed})",
                    now - at
                );
            }
            last = Some((now, period(rate)));
        }
        if !is_member(row, col) {
            let max_gap = ticks.last().unwrap().max_gap[i];
            assert!(
                max_gap <= u64::from(FAR_PERIOD.max(MID_PERIOD)),
                "({row}, {col})"
            );
        }
    }
    assert_eq!(levels_seen, [true; 3], "every level was used");
    let end = ticks.last().unwrap();
    let thought: u64 = end.updates.iter().map(|&n| u64::from(n)).sum();
    let every_tick = end.updates.len() as u64 * (LAST_TICK + 1);
    assert!(
        thought < every_tick / 2,
        "soldiers updated {thought} times, not under half of {every_tick} at full rate"
    );
    for squad in &end.squads {
        assert_eq!(squad.max_gap, 1, "a squad thinks every tick");
        assert!(u64::from(squad.updates) >= LAST_TICK);
    }
}

fn trace(engine: &mut Engine, until: u64) -> Vec<u64> {
    let mut hashes = Vec::new();
    while engine.frame().as_u64() <= until {
        engine.advance_live();
        hashes.push(engine.world_hash().unwrap().as_u64());
    }
    hashes
}

#[test]
fn a_mid_crossing_restore_continues_bit_identically() {
    let (mut original, _) = build().expect("the example builds");
    trace(&mut original, LAST_TICK / 2);
    let snapshot = match original.execute(Command::EngineSnapshot).unwrap().body {
        ResponseBody::Snapshot { snapshot } => snapshot,
        other => panic!("expected a snapshot, got {other:?}"),
    };
    let reference = trace(&mut original, LAST_TICK);

    let mut restored = game().build().expect("boots");
    match restored
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .unwrap()
        .body
    {
        ResponseBody::Restored { .. } => {}
        other => panic!("expected a restore, got {other:?}"),
    }
    assert_eq!(trace(&mut restored, LAST_TICK), reference);
}
