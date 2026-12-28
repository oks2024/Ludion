//! Agents hold cover spots: claims, conflicts, the anchor that follows its place, losses and their
//! events, and that the whole thing is carried by hashes, snapshots, checkpoints and replays.

use std::collections::BTreeMap;
use std::io::Write;
use std::sync::{Arc, Mutex};

use ludion_core::codes::code;
use ludion_core::ids::EntityId;
use ludion_core::par;
use ludion_core::rng::DeterministicRng;
use ludion_core::time::{FrameIndex, GameClock};
use ludion_ecs::{SystemCtx, World};
use ludion_engine::{
    CheckpointConfig, Cover, CoverConfig, CoverEvents, CoverHoldReason, CoverHoldState,
    CoverHolder, CoverLost, CoverRequest, CoverSpot, CoverThreat, Engine, EngineBuilder,
    KEYFRAME_INTERVAL, Name, Transform, cover_candidates, scene_cover_config,
};
use ludion_protocol::command::{EngineRestoreParams, SimStepParams};
use ludion_protocol::replay::{ReplayReader, ReplayRecord};
use ludion_protocol::{Command, ResponseBody};
use ludion_spatial::{Body, Collider};

use crate::cover::{
    Thing, builder, capture, config, cover, empty_scene, entity, floor, log_lines, restore, spawn,
    thing, transform, wall,
};
use crate::cover_rest::moving_engine;

/// The default `rest_ticks` plus the two ticks a spawned body takes to be seen.
const FROM_SPAWN: u64 = 17;
/// A point of the standing line on the `-z` side of a wall at the origin.
pub(crate) const AT_WALL: [f32; 3] = [0.0, 0.0, -0.65];

// --- the rig ---------------------------------------------------------------------------------

/// The gameplay tick of the last frame, and whether it advanced.
#[derive(Clone, Copy, Default)]
struct Now {
    tick: u64,
    advanced: bool,
}

fn probe(world: &mut World, ctx: &SystemCtx) {
    world.insert_resource(Now {
        tick: ctx.game_time.ticks(),
        advanced: ctx.game_advanced(),
    });
}

/// Set to have the clock held from the next frame on.
struct Holding;

fn holding(world: &mut World, _ctx: &SystemCtx) {
    if world.resource::<Holding>().is_some() {
        world.resource_mut::<GameClock>().unwrap().hold();
    }
}

fn hold_builder() -> EngineBuilder {
    hold_builder_with(config())
}

fn hold_builder_with(config: CoverConfig) -> EngineBuilder {
    builder(config)
        .system("probe", probe)
        .system("holding", holding)
}

/// An engine with `things`, ticked twice so that the static places exist.
fn rig(things: &[Thing]) -> Engine {
    rig_with(config(), things)
}

fn rig_with(config: CoverConfig, things: &[Thing]) -> Engine {
    let mut engine = hold_builder_with(config).build().expect("boots");
    engine.load_inline_scene(&empty_scene(&["other"])).unwrap();
    for thing in things {
        spawn(&mut engine, thing);
    }
    advance(&mut engine, 2);
    engine
}

fn advance(engine: &mut Engine, ticks: u64) {
    for _ in 0..ticks {
        engine.advance_live();
    }
}

fn now(engine: &Engine) -> Now {
    *engine.world().resource::<Now>().unwrap()
}

fn hash(engine: &mut Engine) -> u64 {
    engine.world_hash().unwrap().as_u64()
}

/// The spot of the standing line through `point`.
pub(crate) fn spot_at(engine: &Engine, point: [f32; 3]) -> CoverSpot {
    cover(engine)
        .spot_at(point, 0.3)
        .unwrap_or_else(|| panic!("no place at {point:?}: {:#?}", cover(engine).places()))
}

fn length(engine: &Engine, place: u64) -> f32 {
    let place = cover(engine).place(place).expect("the place");
    let [dx, dz] = [place.b[0] - place.a[0], place.b[2] - place.a[2]];
    (dx * dx + dz * dz).sqrt()
}

/// A holder named `name` wanting `want`.
pub(crate) fn holder(engine: &mut Engine, name: &str, want: Option<CoverSpot>) -> EntityId {
    let world = engine.world_mut();
    let id = world.spawn();
    world.insert(id, Name(name.to_owned())).unwrap();
    let holder = CoverHolder {
        want,
        ..CoverHolder::default()
    };
    world.insert(id, holder).unwrap();
    id
}

fn held(engine: &Engine, id: EntityId) -> CoverHolder {
    engine
        .world()
        .get::<CoverHolder>(id)
        .unwrap()
        .expect("a holder")
        .clone()
}

pub(crate) fn want(engine: &mut Engine, id: EntityId, want: Option<CoverSpot>) {
    engine
        .world_mut()
        .component_mut::<CoverHolder>(id)
        .expect("a holder")
        .want = want;
}

fn state(engine: &Engine, id: EntityId) -> (CoverHoldState, Option<CoverHoldReason>) {
    let holder = held(engine, id);
    (holder.state, holder.reason)
}

const HELD: (CoverHoldState, Option<CoverHoldReason>) = (CoverHoldState::Held, None);
const TAKEN: (CoverHoldState, Option<CoverHoldReason>) =
    (CoverHoldState::Refused, Some(CoverHoldReason::Taken));

fn lost_as(reason: CoverHoldReason) -> (CoverHoldState, Option<CoverHoldReason>) {
    (CoverHoldState::Lost, Some(reason))
}

fn events(engine: &Engine) -> Vec<CoverLost> {
    engine
        .world()
        .resource::<CoverEvents>()
        .expect("cover ran")
        .lost()
        .to_vec()
}

fn near(a: [f32; 3], b: [f32; 3], within: f32) -> bool {
    (0..3).all(|i| (a[i] - b[i]).abs() <= within)
}

pub(crate) fn statics() -> Vec<Thing> {
    vec![floor(), wall("a", 0.0, 0.0)]
}

/// A kinematic crate, 2 m long.
fn parked(name: &'static str, x: f32, z: f32) -> Thing {
    let mut body = thing(name, [x, 0.75, z], [1.0, 0.75, 0.25]);
    body.body = Body::new_kinematic();
    body
}

// --- O1: claims ------------------------------------------------------------------------------

#[test]
fn the_earlier_claim_holds_then_the_lower_entity() {
    let mut engine = rig(&statics());
    let spot = spot_at(&engine, AT_WALL);
    let along = |along| Some(CoverSpot { along, ..spot });
    let long = length(&engine, spot.place);
    assert!(long > 2.0, "{long}");

    // The same tick: the lower entity.
    let low = holder(&mut engine, "low", along(0.1));
    let high = holder(&mut engine, "high", along(0.1));
    assert!(low < high);
    advance(&mut engine, 1);
    assert_eq!(state(&engine, low), HELD);
    assert_eq!(state(&engine, high), TAKEN);
    assert_eq!(held(&engine, low).since, now(&engine).tick);
    assert_eq!(held(&engine, high).since, now(&engine).tick);
    let point = held(&engine, low).point.unwrap();
    assert_eq!(
        cover(&engine).position(held(&engine, low).spot.unwrap()),
        Some(point)
    );

    // Just closer than `spot_spacing` and just farther.
    let close = holder(&mut engine, "close", along(0.1 + 0.79));
    let clear = holder(&mut engine, "clear", along(0.1 + 0.81));
    advance(&mut engine, 1);
    assert_eq!(state(&engine, close), TAKEN);
    assert_eq!(state(&engine, clear), HELD);

    // Another place never conflicts.
    let behind = spot_at(&engine, [0.0, 0.0, 0.65]);
    assert_ne!(behind.place, spot.place);
    let other = holder(
        &mut engine,
        "other",
        Some(CoverSpot {
            along: 0.1,
            ..behind
        }),
    );
    advance(&mut engine, 1);
    assert_eq!(state(&engine, other), HELD);

    // A release frees the spot; a refused claim is not tried again by itself.
    let next = holder(&mut engine, "next", None);
    advance(&mut engine, 1);
    want(&mut engine, low, None);
    want(&mut engine, next, along(0.1));
    advance(&mut engine, 1);
    assert_eq!(held(&engine, low), CoverHolder::default());
    assert_eq!(state(&engine, next), HELD);
    assert_eq!(state(&engine, high), TAKEN);

    // Another want is another claim; an `along` past an end is clamped.
    want(&mut engine, high, along(100.0));
    advance(&mut engine, 1);
    assert_eq!(state(&engine, high), HELD);
    assert_eq!(held(&engine, high).spot.unwrap().along, long);
    let far = holder(
        &mut engine,
        "far",
        Some(CoverSpot {
            place: 1,
            along: 0.0,
        }),
    );
    advance(&mut engine, 1);
    assert_eq!(
        state(&engine, far),
        (CoverHoldState::Refused, Some(CoverHoldReason::UnknownPlace))
    );
    assert!(events(&engine).is_empty(), "nothing held was lost");
}

#[test]
fn a_later_claim_by_a_lower_entity_is_refused() {
    let mut engine = rig(&statics());
    let spot = Some(spot_at(&engine, AT_WALL));
    let low = holder(&mut engine, "low", None);
    let high = holder(&mut engine, "high", spot);
    advance(&mut engine, 1);
    let since = held(&engine, high).since;
    want(&mut engine, low, spot);
    advance(&mut engine, 1);
    assert_eq!(state(&engine, high), HELD);
    assert_eq!(held(&engine, high).since, since);
    assert_eq!(state(&engine, low), TAKEN);
}

#[test]
fn a_switching_holder_frees_its_old_spot_and_may_copy_its_spot() {
    let mut engine = rig(&statics());
    let spot = spot_at(&engine, AT_WALL);
    let along = |along| Some(CoverSpot { along, ..spot });
    let a = holder(&mut engine, "a", along(0.0));
    let b = holder(&mut engine, "b", None);
    advance(&mut engine, 1);
    want(&mut engine, b, along(0.0));
    want(&mut engine, a, along(2.0));
    advance(&mut engine, 1);
    assert_eq!((state(&engine, a), state(&engine, b)), (HELD, HELD));

    let before = held(&engine, a);
    want(&mut engine, a, before.spot);
    advance(&mut engine, 3);
    assert_eq!(held(&engine, a), before, "the same hold");
}

/// Claims made while everything is inserted in an order given by `seed`; entity ids are fixed.
fn shuffled_claims(threads: usize, seed: u64) -> (Vec<CoverHolder>, Vec<u64>) {
    par::with_threads(threads, || {
        let mut rng = DeterministicRng::new(seed);
        let mut shuffled = move |count: usize| {
            let mut order: Vec<usize> = (0..count).collect();
            for i in (1..count).rev() {
                let j = (rng.next_f32() * (i + 1) as f32) as usize % (i + 1);
                order.swap(i, j);
            }
            order
        };
        let things = [floor(), wall("a", 0.0, 0.0), wall("b", 7.0, 5.0)];
        let mut engine = hold_builder().build().expect("boots");
        engine.load_inline_scene(&empty_scene(&[])).unwrap();
        let bodies: Vec<EntityId> = things.iter().map(|_| engine.world_mut().spawn()).collect();
        let holders: Vec<EntityId> = (0..12).map(|_| engine.world_mut().spawn()).collect();
        for i in shuffled(things.len()) {
            let thing = &things[i];
            let world = engine.world_mut();
            world
                .insert(bodies[i], Name(thing.name.to_owned()))
                .unwrap();
            let transform = Transform {
                translation: thing.at,
                ..Transform::default()
            };
            world.insert(bodies[i], transform).unwrap();
            let collider = Collider {
                shape: thing.shape.clone(),
                body: thing.body,
                layer: None,
                sensor: false,
            };
            world.insert(bodies[i], collider).unwrap();
        }
        advance(&mut engine, 2);
        let spots = [
            spot_at(&engine, AT_WALL),
            spot_at(&engine, [7.0, 0.0, 4.35]),
        ];
        for i in shuffled(holders.len()) {
            let spot = spots[i % 2];
            let want = Some(CoverSpot {
                along: (i / 2) as f32 * 0.5,
                ..spot
            });
            let holder = CoverHolder {
                want,
                ..CoverHolder::default()
            };
            engine.world_mut().insert(holders[i], holder).unwrap();
        }
        let mut hashes = Vec::new();
        for tick in 0..6 {
            if tick == 3 {
                want(&mut engine, holders[0], None);
                want(
                    &mut engine,
                    holders[2],
                    Some(CoverSpot {
                        along: 0.1,
                        ..spots[0]
                    }),
                );
            }
            advance(&mut engine, 1);
            hashes.push(hash(&mut engine));
        }
        let ends: Vec<CoverHolder> = holders.iter().map(|&id| held(&engine, id)).collect();
        assert!(ends.iter().any(|h| h.state == CoverHoldState::Held));
        assert!(ends.iter().any(|h| h.state == CoverHoldState::Refused));
        (ends, hashes)
    })
}

#[test]
fn claims_do_not_depend_on_threads_or_insertion_order() {
    let serial = shuffled_claims(1, 1);
    for (threads, seed) in [(8, 1), (1, 2), (8, 3)] {
        assert_eq!(shuffled_claims(threads, seed), serial, "{threads} {seed}");
    }
}

// --- O2: a pushed, despawned and re-layered crate --------------------------------------------

/// Holds a spot on a crate, applies `change`, and returns the engine on the tick of the loss with
/// how many advances that took.
fn loses(change: impl FnOnce(&mut Engine), reason: CoverHoldReason) -> u64 {
    let mut engine = rig(&[floor(), wall("a", 0.0, 0.0), parked("crate", 0.0, 6.0)]);
    advance(&mut engine, FROM_SPAWN);
    let spot = spot_at(&engine, [0.0, 0.0, 5.35]);
    let id = holder(&mut engine, "h", Some(spot));
    advance(&mut engine, 1);
    assert_eq!(state(&engine, id), HELD);
    let since = now(&engine).tick;

    change(&mut engine);
    let mut taken = 0;
    while events(&engine).is_empty() {
        assert_eq!(state(&engine, id), HELD);
        advance(&mut engine, 1);
        taken += 1;
        assert!(taken < 5, "never lost");
    }
    assert_eq!(state(&engine, id), lost_as(reason));
    let lost = held(&engine, id);
    assert_eq!(lost.since, now(&engine).tick);
    assert_eq!(lost.since, since + taken);
    assert_eq!(
        (lost.claimed, lost.spot, lost.point),
        (Some(spot), None, None)
    );
    let loss = CoverLost {
        entity: id,
        spot,
        reason,
    };
    assert_eq!(events(&engine), [loss]);
    advance(&mut engine, 1);
    assert!(events(&engine).is_empty(), "one tick only");
    assert_eq!(held(&engine, id), lost, "no retry");
    taken
}

#[test]
fn a_lost_hold_says_why() {
    let push = |e: &mut Engine| transform(e, "crate", |t| t.translation[0] += 0.5);
    // The push reaches physics at the end of the first tick; the second sees it.
    assert_eq!(loses(push, CoverHoldReason::Moving), 2);
    let despawn = |e: &mut Engine| {
        let id = entity(e, "crate");
        e.world_mut().despawn(id).unwrap();
    };
    assert_eq!(loses(despawn, CoverHoldReason::Removed), 1);
    let relayer = |e: &mut Engine| {
        let id = entity(e, "crate");
        let collider = e.world_mut().component_mut::<Collider>(id).unwrap();
        collider.layer = Some("other".to_owned());
    };
    assert_eq!(loses(relayer, CoverHoldReason::Layers), 2);
}

// --- O3: a growing wall ----------------------------------------------------------------------

fn tile(name: &'static str, x: f32) -> Thing {
    thing(name, [x, 0.75, 0.0], [0.5, 0.75, 0.25])
}

#[test]
fn a_hold_follows_a_wall_that_grows() {
    let mut engine = rig(&[floor(), tile("t0", -1.0), tile("t1", 0.0), tile("t2", 1.0)]);
    let spot = spot_at(&engine, AT_WALL);
    let id = holder(&mut engine, "h", Some(spot));
    advance(&mut engine, 1);
    let first = held(&engine, id);
    let origin = first.point.unwrap();

    let mut alongs = vec![spot.along];
    let mut last = spot.place;
    for (name, x) in [("l", -2.0), ("r", 2.0), ("ll", -3.0), ("rr", 3.0)] {
        spawn(&mut engine, &tile(name, x));
        advance(&mut engine, 2);
        assert_eq!(state(&engine, id), HELD, "{name}");
        let after = held(&engine, id);
        assert_eq!(after.since, first.since, "{name}");
        let point = after.point.unwrap();
        assert!(near(point, origin, 1e-5), "{name}: {point:?} {origin:?}");
        let new = after.spot.unwrap();
        assert_ne!(new.place, last, "{name}: the wall is another place");
        assert!(near(cover(&engine).position(new).unwrap(), point, 1e-5));
        assert_eq!((after.want, after.claimed), (Some(spot), Some(spot)));
        assert_eq!(
            after.sources.len(),
            cover(&engine).place(new.place).unwrap().sources.len()
        );
        alongs.push(new.along);
        last = new.place;
    }
    assert!(
        alongs.windows(2).any(|w| (w[0] - w[1]).abs() > 0.5),
        "{alongs:?}"
    );
    assert!(events(&engine).is_empty());
}

// --- O4: creep -------------------------------------------------------------------------------

/// A hold on the wall, and after each tick that `edit` ran before, `check`.
fn creeping(edit: impl Fn(&mut Transform), ticks: u64) -> Vec<CoverHolder> {
    let mut engine = rig(&statics());
    let spot = spot_at(&engine, AT_WALL);
    let id = holder(&mut engine, "h", Some(spot));
    advance(&mut engine, 1);
    assert_eq!(state(&engine, id), HELD);
    (0..ticks)
        .map(|_| {
            transform(&mut engine, "a", &edit);
            advance(&mut engine, 1);
            held(&engine, id)
        })
        .collect()
}

#[test]
fn a_creeping_wall_drifts_a_hold_away() {
    // Tick `k` sees `k - 1` moves of 9 cm: the fifth passes `hold_drift` 0.4.
    let after = creeping(|t| t.translation[2] += 0.09, 7);
    let origin = after[0].origin.unwrap();
    for (k, holder) in after.iter().enumerate().take(5) {
        assert_eq!(holder.state, CoverHoldState::Held, "tick {k}");
        let moved = holder.point.unwrap()[2] - origin[2];
        assert!((moved - 0.09 * k as f32).abs() < 1e-4, "tick {k}: {moved}");
        assert_eq!(holder.origin, Some(origin));
    }
    assert_eq!(after[5].reason, Some(CoverHoldReason::Drift), "{after:#?}");
}

#[test]
fn a_turning_wall_is_lost_past_the_join_angle() {
    // Tick `k` sees `k - 1` turns of 3 degrees: the fourth passes `join_angle_deg` 10.
    let after = creeping(|t| t.rotation[1] += 3.0, 6);
    for holder in &after[..4] {
        assert_eq!(holder.state, CoverHoldState::Held, "{after:#?}");
        assert_eq!(holder.facing, after[0].facing, "the claim's");
    }
    assert_eq!(
        after[4].reason,
        Some(CoverHoldReason::Changed),
        "{after:#?}"
    );
}

#[test]
fn a_wall_that_jumps_is_lost_at_once() {
    let after = creeping(|t| t.translation[2] = 1.0, 2);
    assert_eq!(after[0].state, CoverHoldState::Held, "not seen yet");
    assert_eq!(after[1].reason, Some(CoverHoldReason::Changed));
}

// --- O5: a merge -----------------------------------------------------------------------------

/// Two walls with a gap and a hold at each facing end, the second claimed `later` ticks after the
/// first, the first being the right one when `right_first`; then the gap is filled.
fn merged(later: u64, right_first: bool) -> [(CoverHoldState, Option<CoverHoldReason>); 2] {
    // The facing ends of two walls stand a gap and two radii apart, so the spacing is wider than
    // that.
    let wide = CoverConfig {
        spot_spacing: 1.6,
        ..config()
    };
    let mut engine = rig_with(wide, &[floor(), wall("l", -2.3, 0.0), wall("r", 2.3, 0.0)]);
    let ends = [[-0.7, 0.0, -0.65], [0.7, 0.0, -0.65]].map(|at| spot_at(&engine, at));
    assert_ne!(ends[0].place, ends[1].place, "two walls");
    let points = ends.map(|spot| cover(&engine).position(spot).unwrap());
    let apart = (points[1][0] - points[0][0]).abs();
    assert!(apart > 0.8 && apart < 1.6, "{points:?}");

    let left = holder(&mut engine, "left", None);
    let right = holder(&mut engine, "right", None);
    let (first, second) = if right_first {
        ((right, ends[1]), (left, ends[0]))
    } else {
        ((left, ends[0]), (right, ends[1]))
    };
    want(&mut engine, first.0, Some(first.1));
    if later > 0 {
        advance(&mut engine, later);
    }
    want(&mut engine, second.0, Some(second.1));
    advance(&mut engine, 1);
    assert_eq!((state(&engine, left), state(&engine, right)), (HELD, HELD));

    spawn(
        &mut engine,
        &thing("filler", [0.0, 0.75, 0.0], [0.3, 0.75, 0.25]),
    );
    advance(&mut engine, 2);
    let lost: Vec<EntityId> = [left, right]
        .into_iter()
        .filter(|&id| held(&engine, id).state == CoverHoldState::Lost)
        .collect();
    assert_eq!(lost.len(), 1, "{lost:?}");
    let kept = if lost[0] == left { right } else { left };
    assert_eq!(
        held(&engine, kept).spot.unwrap().place,
        spot_at(&engine, AT_WALL).place
    );
    [state(&engine, left), state(&engine, right)]
}

#[test]
fn a_merge_keeps_the_earlier_hold() {
    let conflict = lost_as(CoverHoldReason::Conflict);
    assert_eq!(merged(1, false), [HELD, conflict]);
    assert_eq!(merged(1, true), [conflict, HELD]);
    // The same tick: the higher entity, `right`, is lost.
    assert_eq!(merged(0, false), [HELD, conflict]);
    assert_eq!(merged(0, true), [HELD, conflict]);
}

// --- O6: a snapshot, a checkpoint and a replay -----------------------------------------------

/// What a tick leaves: the hash, the holders by name and the losses.
type Seen = (
    u64,
    BTreeMap<String, CoverHolder>,
    Vec<(EntityId, CoverHoldReason)>,
);

fn seen(engine: &mut Engine) -> Seen {
    let hash = hash(engine);
    let world = engine.world();
    let holders = world
        .entities()
        .filter_map(|id| {
            let holder = world.get::<CoverHolder>(id).unwrap()?.clone();
            Some((world.get::<Name>(id).unwrap().unwrap().0.clone(), holder))
        })
        .collect();
    let lost = events(engine)
        .iter()
        .map(|l| (l.entity, l.reason))
        .collect();
    (hash, holders, lost)
}

fn scenario_things() -> Vec<Thing> {
    vec![
        floor(),
        wall("a", 0.0, 0.0),
        wall("b", 7.0, 5.0),
        parked("crate", 0.0, 6.0),
    ]
}

const SCENARIO_HOLDERS: [&str; 4] = ["held", "refused", "lost", "crated"];

/// The wants of [`SCENARIO_HOLDERS`], in order.
fn scenario_wants(engine: &Engine) -> [CoverSpot; 4] {
    let a = spot_at(engine, AT_WALL);
    [
        a,
        a,
        spot_at(engine, [7.0, 0.0, 4.35]),
        spot_at(engine, [0.0, 0.0, 5.35]),
    ]
}

/// One holder held, one refused, one lost and one on the crate, all named.
fn set_up_holds(engine: &mut Engine) {
    advance(engine, FROM_SPAWN);
    let wants = scenario_wants(engine);
    for (name, spot) in SCENARIO_HOLDERS.into_iter().zip(wants) {
        holder(engine, name, Some(spot));
    }
    advance(engine, 1);
    transform(engine, "b", |t| t.translation[2] += 3.0);
    advance(engine, 3);
    let (_, holders, _) = seen(engine);
    assert_eq!(holders["held"].state, CoverHoldState::Held);
    assert_eq!(holders["refused"].state, CoverHoldState::Refused);
    assert_eq!(holders["lost"].state, CoverHoldState::Lost);
    assert_eq!(holders["crated"].state, CoverHoldState::Held);
}

fn record(engine: &mut Engine, ticks: u64) -> Vec<Seen> {
    (0..ticks)
        .map(|_| {
            engine.advance_live();
            seen(engine)
        })
        .collect()
}

fn push(engine: &mut Engine) {
    transform(engine, "crate", |t| t.translation[0] += 1.0);
}

fn lost_on_the_way(run: &[Seen]) -> bool {
    run.iter()
        .any(|(_, holders, _)| holders["crated"].reason == Some(CoverHoldReason::Moving))
}

#[test]
fn a_restored_snapshot_continues_the_holds() {
    let mut uninterrupted = rig(&scenario_things());
    set_up_holds(&mut uninterrupted);
    assert_eq!(
        seen(&mut uninterrupted).1["crated"].state,
        CoverHoldState::Held
    );
    let ResponseBody::Snapshot { snapshot } =
        uninterrupted.execute(Command::EngineSnapshot).unwrap().body
    else {
        panic!("expected a snapshot");
    };
    let text = serde_json::to_string(&snapshot).unwrap();
    let mut resumed = hold_builder().build().expect("boots");
    let snapshot = serde_json::from_str(&text).unwrap();
    resumed
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .unwrap();

    push(&mut uninterrupted);
    push(&mut resumed);
    let expected = record(&mut uninterrupted, 40);
    let actual = record(&mut resumed, 40);
    assert!(lost_on_the_way(&expected));
    assert_eq!(actual, expected);
    for (_, holders, _) in expected.iter().chain(&actual) {
        assert_eq!(holders["held"].state, CoverHoldState::Held);
    }
}

fn checkpoint_rig() -> Engine {
    let mut engine = hold_builder()
        .checkpoints(CheckpointConfig::default())
        .build()
        .expect("boots");
    engine.load_inline_scene(&empty_scene(&[])).unwrap();
    for thing in &scenario_things() {
        spawn(&mut engine, thing);
    }
    set_up_holds(&mut engine);
    engine
}

#[test]
fn a_checkpoint_with_the_cover_kept_continues_the_holds() {
    let mut engine = checkpoint_rig();
    let rebuilds = cover(&engine).rebuilds();
    capture(&mut engine);
    let expected = record(&mut engine, 40);
    restore(&mut engine);
    assert_eq!(cover(&engine).rebuilds(), rebuilds, "kept");
    assert_eq!(record(&mut engine, 40), expected);
}

#[test]
fn a_checkpoint_with_the_cover_rebuilt_continues_the_holds() {
    let mut engine = checkpoint_rig();
    push(&mut engine);
    capture(&mut engine);
    let expected = record(&mut engine, 40);
    assert!(lost_on_the_way(&expected));
    let rebuilds = cover(&engine).rebuilds();
    restore(&mut engine);
    assert_ne!(cover(&engine).rebuilds(), rebuilds, "rebuilt");
    assert_eq!(record(&mut engine, 40), expected);
}

#[derive(Clone, Default)]
struct SharedSink(Arc<Mutex<Vec<u8>>>);

impl Write for SharedSink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The scenario as a system, so that a replay runs it: claims, moves wall `b`, and pushes the
/// crate on the keyframe's tick.
fn script(world: &mut World, ctx: &SystemCtx) {
    let frame = ctx.frame.as_u64();
    let by_name = |world: &World, name: &str| {
        world
            .entities()
            .find(|&e| matches!(world.get::<Name>(e), Ok(Some(n)) if n.0 == name))
            .unwrap_or_else(|| panic!("no `{name}`"))
    };
    let shift = |world: &mut World, name: &str, by: [f32; 3]| {
        let id = by_name(world, name);
        let t = world.get_mut::<Transform>(id).unwrap().unwrap();
        t.translation = std::array::from_fn(|i| t.translation[i] + by[i]);
    };
    if frame == 30 {
        let points = [AT_WALL, AT_WALL, [7.0, 0.0, 4.35], [0.0, 0.0, 5.35]];
        for (name, point) in SCENARIO_HOLDERS.into_iter().zip(points) {
            let spot = world.resource::<Cover>().unwrap().spot_at(point, 0.3);
            let id = by_name(world, name);
            world.component_mut::<CoverHolder>(id).unwrap().want = spot;
        }
    }
    if frame == 40 {
        shift(world, "b", [0.0, 0.0, 3.0]);
    }
    if frame == KEYFRAME_INTERVAL - 1 {
        shift(world, "crate", [1.0, 0.0, 0.0]);
    }
}

fn replay_builder() -> EngineBuilder {
    hold_builder().system("script", script)
}

#[test]
fn a_replay_from_a_keyframe_continues_the_holds() {
    let sink = SharedSink::default();
    let mut engine = replay_builder().build().expect("boots");
    engine.load_inline_scene(&empty_scene(&[])).unwrap();
    for thing in &scenario_things() {
        spawn(&mut engine, thing);
    }
    for name in SCENARIO_HOLDERS {
        holder(&mut engine, name, None);
    }
    engine.set_recording(sink.clone()).unwrap();
    let mut recorded: BTreeMap<u64, Seen> = BTreeMap::new();
    for _ in 0..KEYFRAME_INTERVAL + 40 {
        engine.advance_live();
        let state = seen(&mut engine);
        recorded.insert(engine.frame().as_u64(), state);
    }
    engine.stop_recording().unwrap();
    let at_key = &recorded[&KEYFRAME_INTERVAL].1;
    assert_eq!(at_key["held"].state, CoverHoldState::Held);
    assert_eq!(at_key["refused"].state, CoverHoldState::Refused);
    assert_eq!(at_key["lost"].state, CoverHoldState::Lost);
    assert_eq!(at_key["crated"].state, CoverHoldState::Held);

    let bytes = sink.0.lock().unwrap().clone();
    let reader = ReplayReader::new(&bytes).unwrap();
    let seek = reader
        .seek(FrameIndex::new(KEYFRAME_INTERVAL + 30))
        .unwrap();
    let (at, snapshot) = seek.keyframe.expect("a keyframe");
    assert_eq!(at.as_u64(), KEYFRAME_INTERVAL);
    let mut replayed = replay_builder().build().expect("boots");
    replayed.load_inline_scene(&empty_scene(&[])).unwrap();
    replayed
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .unwrap();
    let ticks: u64 = seek
        .deltas
        .iter()
        .map(|delta| match delta {
            ReplayRecord::Command {
                command: Command::SimStep(step),
                ..
            } => step.ticks,
            other => panic!("not a step: {other:?}"),
        })
        .sum();
    assert!(ticks >= 30, "{ticks}");
    let mut lost = false;
    for after in 1..=30 {
        replayed
            .execute(Command::SimStep(SimStepParams {
                ticks: 1,
                hash: false,
            }))
            .unwrap();
        let frame = replayed.frame().as_u64();
        assert_eq!(frame, KEYFRAME_INTERVAL + after);
        let now = seen(&mut replayed);
        assert_eq!(now, recorded[&frame], "frame {frame}");
        lost |= now.2.iter().any(|&(_, r)| r == CoverHoldReason::Moving);
    }
    assert!(lost, "the loss is after the keyframe");
}

// --- O7: `held_by` against a scan ------------------------------------------------------------

#[test]
fn held_by_matches_a_scan_of_every_holder() {
    let (mut shown, mut hidden_own) = (0, 0);
    for seed in 0..20 {
        let mut rng = DeterministicRng::new(seed);
        let mut range = move |low: f32, high: f32| low + rng.next_f32() * (high - low);
        let mut things = vec![floor()];
        for name in ["a", "b", "c", "d"] {
            things.push(wall(name, range(-14.0, 14.0), range(-14.0, 14.0)));
        }
        let mut engine = rig(&things);
        let places: Vec<(u64, f32)> = cover(&engine)
            .places()
            .iter()
            .map(|p| (p.id, length(&engine, p.id)))
            .collect();
        assert!(!places.is_empty(), "seed {seed}");
        let ids: Vec<EntityId> = (0..30)
            .map(|i| {
                let (place, long) = places[range(0.0, places.len() as f32) as usize % places.len()];
                let spot = CoverSpot {
                    place,
                    along: range(-0.2, long + 0.2),
                };
                holder(&mut engine, &format!("h{i}"), Some(spot))
            })
            .collect();
        advance(&mut engine, 1);
        let asker = ids
            .iter()
            .copied()
            .find(|&id| held(&engine, id).state == CoverHoldState::Held)
            .expect("one is held");

        let posture = vec![ludion_components::SightPoint {
            offset: [0.0, 1.0, 0.0],
            blocked_by: Vec::new().into(),
        }];
        let threat = CoverThreat {
            eye: [0.0, 1.6, 30.0],
            entity: None,
        };
        let mut request = CoverRequest::new(
            [0.0; 3],
            [-20.0, -1.0, -20.0],
            [20.0, 3.0, 20.0],
            vec![threat],
            vec![posture],
        );
        request.spacing = 0.25;
        request.max_results = 256;
        for body in [None, Some(asker)] {
            request.body = body;
            let found = cover_candidates(engine.world(), &request).unwrap();
            assert!(!found.is_empty());
            for candidate in found {
                let scan = |skip: Option<EntityId>| {
                    ids.iter()
                        .filter(|&&id| Some(id) != skip)
                        .filter_map(|&id| {
                            let holder = held(&engine, id);
                            let spot = holder
                                .spot
                                .filter(|_| holder.state == CoverHoldState::Held)?;
                            let apart = (spot.along - candidate.spot.along).abs();
                            (spot.place == candidate.spot.place && apart < 0.8)
                                .then_some((apart, id))
                        })
                        .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)))
                        .map(|(_, id)| id)
                };
                assert_eq!(candidate.held_by, scan(body), "seed {seed}: {candidate:?}");
                shown += u32::from(candidate.held_by.is_some());
                hidden_own += u32::from(body.is_some() && scan(None) == body);
            }
        }
    }
    assert!(shown > 100 && hidden_own > 10, "{shown} {hidden_own}");
}

// --- O8: hashes ------------------------------------------------------------------------------

/// The hash every ten ticks over sixty.
fn every_ten(mut engine: Engine) -> Vec<u64> {
    (0..6)
        .map(|_| {
            for _ in 0..10 {
                engine.advance_live();
            }
            engine.world_hash().unwrap().as_u64()
        })
        .collect()
}

#[test]
fn a_world_with_no_holder_hashes_as_before() {
    // Written down from the tree without `CoverHolder`.
    const WITH_COVER: [u64; 6] = [
        0x6f39_e9d6_bf72_97e5,
        0x6c5e_e1bd_d493_c0d3,
        0x07df_bea1_338f_eb44,
        0x386e_45ec_a746_03ae,
        0x1ec7_2f60_59fb_956b,
        0x9aed_dd01_b851_7d08,
    ];
    const WITHOUT_COVER: [u64; 6] = [
        0x4a50_f581_5c6f_59d5,
        0x37f8_b193_6b52_3f86,
        0x685e_7c76_3ec8_b780,
        0x0845_25e2_5cd2_4e43,
        0x5bed_df76_fb3e_34cf,
        0x4cbe_fda2_8767_3719,
    ];
    assert_eq!(every_ten(moving_engine(Some(config()))), WITH_COVER);
    assert_eq!(every_ten(moving_engine(None)), WITHOUT_COVER);
}

#[test]
fn a_tick_that_changes_nothing_writes_no_holder() {
    let mut engine = rig(&statics());
    let spot = Some(spot_at(&engine, AT_WALL));
    for (name, want) in [("held", spot), ("refused", spot), ("idle", None)] {
        holder(&mut engine, name, want);
    }
    engine.world_mut().watch_with::<CoverHolder>();
    advance(&mut engine, 1);
    let written = engine.world_mut().drain_watched::<CoverHolder>();
    assert!(!written.is_empty(), "the watch sees the claims");
    advance(&mut engine, 5);
    assert_eq!(engine.world_mut().drain_watched::<CoverHolder>(), []);
}

// --- O9: faults ------------------------------------------------------------------------------

/// Changes the NaN want of `nan1` every tick, so that it is a new claim each time.
fn rewrite(world: &mut World, ctx: &SystemCtx) {
    let found = world
        .entities()
        .find(|&e| matches!(world.get::<Name>(e), Ok(Some(n)) if n.0 == "nan1"));
    if let Some(id) = found {
        let want = Some(CoverSpot {
            place: ctx.frame.as_u64(),
            along: f32::NAN,
        });
        world.component_mut::<CoverHolder>(id).unwrap().want = want;
    }
}

#[test]
fn a_want_with_no_distance_is_reported_once() {
    let mut engine = builder(config())
        .system("rewrite", rewrite)
        .build()
        .expect("boots");
    engine.load_inline_scene(&empty_scene(&[])).unwrap();
    for thing in &statics() {
        spawn(&mut engine, thing);
    }
    let nan = Some(CoverSpot {
        place: 1,
        along: f32::NAN,
    });
    holder(&mut engine, "nan0", nan);
    holder(&mut engine, "nan1", nan);
    let lines = log_lines(engine, 10);
    let found: Vec<&str> = lines
        .iter()
        .filter(|line| {
            let code = line.diagnostic.as_ref().map(|d| d.code.as_str());
            code == Some(code::COVER_HOLDER_INVALID.as_str())
        })
        .map(|line| line.message.as_str())
        .collect();
    assert_eq!(found.len(), 1, "{lines:?}");
    assert!(
        found[0].contains("`nan0`") && found[0].contains("along = NaN"),
        "{}",
        found[0]
    );
}

#[test]
fn a_refused_nan_want_is_not_claimed_again() {
    let mut engine = rig(&statics());
    let id = holder(
        &mut engine,
        "nan",
        Some(CoverSpot {
            place: 1,
            along: f32::NAN,
        }),
    );
    advance(&mut engine, 1);
    let since = held(&engine, id).since;
    advance(&mut engine, 5);
    let after = held(&engine, id);
    assert_eq!(after.reason, Some(CoverHoldReason::Invalid));
    assert_eq!(after.since, since);
}

#[test]
fn the_two_distances_are_checked_and_the_scene_block_takes_them() {
    type Edit = fn(&mut CoverConfig);
    let cases: [(&str, Edit); 4] = [
        ("/spot_spacing", |c| c.spot_spacing = 0.0),
        ("/spot_spacing", |c| c.spot_spacing = f32::NAN),
        ("/hold_drift", |c| c.hold_drift = -1.0),
        ("/hold_drift", |c| c.hold_drift = f32::INFINITY),
    ];
    for (path, edit) in cases {
        let mut config = config();
        edit(&mut config);
        let fault = config.validate().unwrap_err();
        assert_eq!(fault.code, code::COVER_CONFIG_INVALID);
        assert_eq!(fault.path.as_deref(), Some(path));
    }
    let text = "format: 1\nphysics:\n  space: free\ncover:\n  spot_spacing: 0.5\n  hold_drift: 0.0\nentities: []\n";
    let scene = ludion_scene::parse(text).unwrap();
    let read = scene_cover_config(&scene).expect("valid").expect("a block");
    assert_eq!((read.spot_spacing, read.hold_drift), (0.5, 0.0));
}

// --- O10: held frames ------------------------------------------------------------------------

#[test]
fn a_held_frame_resolves_nothing_and_repeats_no_event() {
    let mut engine = rig(&[floor(), wall("a", 0.0, 0.0), parked("crate", 0.0, 6.0)]);
    advance(&mut engine, FROM_SPAWN);
    let spot = Some(spot_at(&engine, [0.0, 0.0, 5.35]));
    let id = holder(&mut engine, "h", None);
    engine.world_mut().insert_resource(Holding);
    advance(&mut engine, 2);
    assert!(!now(&engine).advanced);
    want(&mut engine, id, spot);
    advance(&mut engine, 3);
    assert!(!now(&engine).advanced);
    assert_eq!(state(&engine, id), (CoverHoldState::Idle, None));
    engine.world_mut().remove_resource::<Holding>();
    let mut waited = 0;
    while !now(&engine).advanced {
        assert_eq!(state(&engine, id), (CoverHoldState::Idle, None));
        advance(&mut engine, 1);
        waited += 1;
        assert!(waited < 4);
    }
    assert_eq!(state(&engine, id), HELD, "on the first advancing tick");

    // A loss, then three held frames, then an advancing one.
    let despawned = entity(&engine, "crate");
    engine.world_mut().despawn(despawned).unwrap();
    engine.world_mut().insert_resource(Holding);
    advance(&mut engine, 1);
    assert!(now(&engine).advanced);
    assert_eq!(events(&engine).len(), 1, "tick N");
    for frame in 1..=3 {
        advance(&mut engine, 1);
        assert!(!now(&engine).advanced, "frame {frame}");
        assert!(events(&engine).is_empty(), "frame {frame}");
    }
    engine.world_mut().remove_resource::<Holding>();
    advance(&mut engine, 2);
    assert!(now(&engine).advanced);
    assert!(events(&engine).is_empty());
}

#[test]
fn a_holder_in_a_game_without_cover_is_left_as_written() {
    let mut engine = Engine::builder().build().expect("boots");
    engine.load_inline_scene(&empty_scene(&[])).unwrap();
    let want = Some(CoverSpot {
        place: 3,
        along: 1.0,
    });
    let id = holder(&mut engine, "h", want);
    advance(&mut engine, 5);
    let expected = CoverHolder {
        want,
        ..CoverHolder::default()
    };
    assert_eq!(held(&engine, id), expected);
    assert!(engine.world().resource::<CoverEvents>().is_none());
}

// --- a game with no scene --------------------------------------------------------------------

/// Wants the wall as soon as there is a place there.
fn claim_when_found(world: &mut World, _ctx: &SystemCtx) {
    let Some(spot) = world
        .resource::<Cover>()
        .and_then(|cover| cover.spot_at(AT_WALL, 0.3))
    else {
        return;
    };
    let idle: Vec<EntityId> = world
        .query_ids::<(&CoverHolder,)>()
        .filter(|(_, (holder,))| holder.state == CoverHoldState::Idle && holder.want.is_none())
        .map(|(id, _)| id)
        .collect();
    for id in idle {
        if let Some(holder) = world.component_mut::<CoverHolder>(id) {
            holder.want = Some(spot);
        }
    }
}

#[test]
fn a_hold_claimed_at_tick_zero_holds_once_physics_exists() {
    let mut engine = builder(config())
        .system("claim_when_found", claim_when_found)
        .build()
        .expect("boots");
    engine.load_inline_scene(&empty_scene(&[])).unwrap();
    spawn(&mut engine, &floor());
    spawn(&mut engine, &wall("a", 0.0, 0.0));
    let id = holder(&mut engine, "h", None);
    for tick in 0..30 {
        advance(&mut engine, 1);
        assert_ne!(held(&engine, id).state, CoverHoldState::Lost, "tick {tick}");
        assert!(events(&engine).is_empty(), "tick {tick}");
    }
    assert_eq!(state(&engine, id), HELD);
}

#[test]
fn a_hold_whose_wall_is_gone_saves_loads_and_is_lost() {
    let mut engine = rig(&[floor(), wall("wall", 0.0, 0.0)]);
    let spot = spot_at(&engine, AT_WALL);
    let id = holder(&mut engine, "agent", Some(spot));
    advance(&mut engine, 1);
    assert_eq!(state(&engine, id).0, CoverHoldState::Held);
    let wall = crate::cover::entity(&engine, "wall");
    engine.world_mut().despawn(wall).unwrap();
    let text = engine.scene_text().expect("the world saves");
    let mut loaded = hold_builder().build().expect("boots");
    loaded.load_inline_scene(&text).expect("the save loads");
    advance(&mut loaded, 1);
    let agent = crate::cover::entity(&loaded, "agent");
    assert_eq!(state(&loaded, agent).0, CoverHoldState::Lost);
}
