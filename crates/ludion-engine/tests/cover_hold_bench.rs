//! The cover hold benchmark, on the query benchmark's scene: 500 props, a 0.5 m nav grid, 40 agents
//! with a `CoverHolder`. At 1 and 8 threads, the median of 5:
//!
//! - an idle `cover_update` tick with 40 holds, against the same tick with none;
//! - a choosing tick: 40 costed queries over `par`, 40 claims, then the next `cover_update`;
//! - the `cover_update` tick that loses 3 holds on one pushed prop.
//!
//! Ignored by default so CI stays fast; run it explicitly, in release:
//!
//! ```text
//! cargo test -p ludion-engine --release --test it -- cover_hold_bench --ignored --nocapture
//! ```
//!
//! It reports and does not gate. The wall-clock spans are observation-only and never feed sim state;
//! the 1-thread and 8-thread holder states are asserted equal.

use std::time::{Duration, Instant};

use ludion_core::ids::EntityId;
use ludion_core::par;
use ludion_ecs::{SystemCtx, World};
use ludion_engine::{
    CoverEvents, CoverHoldState, CoverHolder, CoverSpot, Engine, Transform, cover_update,
};

use crate::cover::{config, cover};
use crate::cover_query::{ask_all, spawn_asker};
use crate::cover_query_bench::{
    ASKERS, PROPS, ROUNDS, lap, median, now, origin_of, request_at, threats_of, walking_on,
};

/// The prop the last row pushes, at the corner of the field.
const PUSHED: [f32; 3] = [-48.0, 0.75, -47.5];

/// How long the last `cover_update` took.
#[derive(Clone, Copy)]
struct Span {
    start: Instant,
    took: Duration,
}

fn start(world: &mut World, _ctx: &SystemCtx) {
    world.insert_resource(Span {
        start: now(),
        took: Duration::ZERO,
    });
}

fn stop(world: &mut World, _ctx: &SystemCtx) {
    if let Some(span) = world.resource_mut::<Span>() {
        span.took = lap(span.start);
    }
}

fn cover_ms(engine: &Engine) -> f64 {
    engine
        .world()
        .resource::<Span>()
        .expect("timed")
        .took
        .as_secs_f64()
        * 1_000.0
}

/// What every holder came to.
type States = Vec<(EntityId, CoverHoldState, Option<CoverSpot>)>;

fn states(engine: &Engine, ids: &[EntityId]) -> States {
    ids.iter()
        .map(|&id| {
            let holder = engine.world().component::<CoverHolder>(id).expect("holds");
            (id, holder.state, holder.spot)
        })
        .collect()
}

fn set_want(engine: &mut Engine, id: EntityId, want: Option<CoverSpot>) {
    engine
        .world_mut()
        .component_mut::<CoverHolder>(id)
        .expect("a holder")
        .want = want;
}

fn idle(engine: &mut Engine) -> f64 {
    let ms = (0..ROUNDS)
        .map(|_| {
            engine.advance_live();
            cover_ms(engine)
        })
        .collect();
    median(ms)
}

/// Every agent's query over `par`, then its claim: the nearest free spot no earlier agent of this
/// tick takes.
fn choose(engine: &mut Engine) {
    let answers = ask_all(engine.world(), |from, asker| request_at(from, asker, true));
    let spacing = config().spot_spacing;
    let mut taken: Vec<CoverSpot> = Vec::new();
    for (id, found) in answers {
        let found = found.expect("a valid request");
        let want = found
            .iter()
            .filter(|c| c.held_by.is_none())
            .map(|c| c.spot)
            .find(|spot| {
                !taken
                    .iter()
                    .any(|t| t.place == spot.place && (t.along - spot.along).abs() < spacing)
            });
        taken.extend(want);
        set_want(engine, id, want);
    }
}

/// Three spots on the places of the prop at `at`, spacing apart.
fn three_spots(engine: &Engine, at: [f32; 3]) -> [CoverSpot; 3] {
    let prop = entity_at(engine, at);
    let mut spots = Vec::new();
    for place in cover(engine).places() {
        if !place.sources.contains(&prop) {
            continue;
        }
        let [dx, dz] = [place.b[0] - place.a[0], place.b[2] - place.a[2]];
        let length = (dx * dx + dz * dz).sqrt();
        let mut along = 0.0;
        while along <= length && spots.len() < 3 {
            spots.push(CoverSpot {
                place: place.id,
                along,
            });
            along += 1.0;
        }
    }
    spots.try_into().expect("three spots on the prop")
}

/// The four figures of one thread count, and the holder states behind them.
fn rows() -> ([f64; 4], Vec<States>) {
    let timed = ludion_engine::Engine::builder()
        .cover(config())
        .system("start", start)
        .system("cover_update", cover_update)
        .system("stop", stop);
    let mut engine = walking_on(timed);
    assert!(cover(&engine).places().len() > PROPS);
    let ids: Vec<EntityId> = (0..ASKERS)
        .map(|asker| {
            let from = origin_of(asker);
            spawn_asker(&mut engine, from, threats_of(from))
        })
        .collect();
    let mut answers = Vec::new();

    engine.advance_live();
    let none = idle(&mut engine);
    for &id in &ids {
        engine
            .world_mut()
            .insert(id, CoverHolder::default())
            .unwrap();
    }

    let mut choosing = Vec::new();
    for _ in 0..ROUNDS {
        for &id in &ids {
            set_want(&mut engine, id, None);
        }
        engine.advance_live();
        let start = now();
        choose(&mut engine);
        let asked = lap(start).as_secs_f64() * 1_000.0;
        engine.advance_live();
        choosing.push(asked + cover_ms(&engine));
        answers.push(states(&engine, &ids));
    }
    let held = answers
        .last()
        .unwrap()
        .iter()
        .filter(|(_, state, _)| *state == CoverHoldState::Held)
        .count();
    assert_eq!(held, ASKERS, "every agent holds");
    let holding = idle(&mut engine);
    answers.push(states(&engine, &ids));

    // Three of the agents move to one prop's places; the prop is then pushed from under them.
    let three = &ids[..3];
    let mut at = PUSHED;
    let mut pushing = Vec::new();
    for round in 0..ROUNDS {
        for &id in three {
            set_want(&mut engine, id, None);
        }
        engine.advance_live();
        for (&id, spot) in three.iter().zip(three_spots(&engine, at)) {
            set_want(&mut engine, id, Some(spot));
        }
        engine.advance_live();
        answers.push(states(&engine, &ids));
        let prop = entity_at(&engine, at);
        at[2] += if round % 2 == 0 { 1.5 } else { -1.5 };
        engine
            .world_mut()
            .component_mut::<Transform>(prop)
            .expect("the prop")
            .translation = at;
        let mut ticks = 0;
        loop {
            engine.advance_live();
            let lost = engine.world().resource::<CoverEvents>().expect("cover ran");
            if !lost.lost().is_empty() {
                assert_eq!(lost.lost().len(), 3, "round {round}");
                break;
            }
            ticks += 1;
            assert!(ticks < 4, "never lost");
        }
        pushing.push(cover_ms(&engine));
        answers.push(states(&engine, &ids));
        // The pushed prop's places exist again before the next round.
        engine.advance_live();
    }
    ([none, holding, median(choosing), median(pushing)], answers)
}

fn entity_at(engine: &Engine, at: [f32; 3]) -> EntityId {
    let world = engine.world();
    world
        .entities()
        .find(|&id| {
            world
                .component::<Transform>(id)
                .is_some_and(|t| t.translation == at)
        })
        .expect("the prop")
}

#[test]
#[ignore = "benchmark: run explicitly in release with --ignored --nocapture"]
fn cover_hold_bench() {
    let mut answers = Vec::new();
    for threads in [1, 8] {
        let ([none, holding, choosing, pushing], states) = par::with_threads(threads, rows);
        println!(
            "{threads} thread(s), {PROPS} props, {ASKERS} agents, medians of {ROUNDS}:\n  \
             idle cover_update: {holding:.3} ms with {ASKERS} holds, {none:.3} ms with none\n  \
             choosing tick (queries, claims, cover_update): {choosing:.3} ms\n  \
             cover_update losing 3 holds to a pushed prop: {pushing:.3} ms"
        );
        answers.push(states);
    }
    assert_eq!(answers[0], answers[1], "1 and 8 threads hold the same");
}
