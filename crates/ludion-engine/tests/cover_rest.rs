//! Bodies that move on a cover layer give cover while they rest and none while they move, and the
//! rest state is carried by hashes, snapshots, checkpoints and replays.

use std::collections::BTreeMap;
use std::io::Write;
use std::sync::{Arc, Mutex};

use ludion_core::ids::EntityId;
use ludion_core::par;
use ludion_core::time::{FrameIndex, GameClock};
use ludion_cover::Place;
use ludion_ecs::{Parent, SystemCtx, World};
use ludion_engine::{
    CoverConfig, CoverRest, Engine, EngineBuilder, KEYFRAME_INTERVAL, Name, TraceChannel,
    Transform, cover_update, trace, write_jsonl,
};
use ludion_physics::{CharacterMotor, PhysicsWorld, QueryLayers, ThrustMotor};
use ludion_protocol::command::{EngineRestoreParams, SimStepParams};
use ludion_protocol::replay::{ReplayReader, ReplayRecord};
use ludion_protocol::{Command, ResponseBody};
use ludion_sim::InputScript;
use ludion_spatial::{Body, Collider, RigidBody};

use crate::cover::{
    Thing, builder, built, capture, checked, checkpoint_engine, config, cover, empty_scene,
    engine_of, entity, floor, named, names, restore, spawn, thing, transform, wall,
};

/// The default `rest_ticks`.
const REST: u64 = 15;
/// Advances from a spawn to the places of a body that never moves: the body exists after the first,
/// `cover_update` sees it on the second and settles it `REST` later.
const FROM_SPAWN: u64 = REST + 2;

type Named = Vec<(Place, Vec<String>)>;

/// A kinematic crate, 2 m long and 1.5 m high.
fn parked(name: &'static str, x: f32, z: f32) -> Thing {
    let mut body = thing(name, [x, 0.75, z], [1.0, 0.75, 0.25]);
    body.body = Body::new_kinematic();
    body
}

/// The floor and a static wall at the origin.
fn statics() -> Vec<Thing> {
    vec![floor(), wall("a", 0.0, 0.0)]
}

fn with(mut things: Vec<Thing>, more: &[Thing]) -> Vec<Thing> {
    things.extend_from_slice(more);
    things
}

/// The places `name` is a source of.
fn places_of(engine: &Engine, name: &str) -> Vec<Place> {
    named(engine)
        .into_iter()
        .filter(|(_, sources)| sources.iter().any(|source| source == name))
        .map(|(place, _)| place)
        .collect()
}

fn gives(engine: &Engine, name: &str) -> bool {
    !places_of(engine, name).is_empty()
}

fn rest_of(engine: &Engine, name: &str) -> Option<CoverRest> {
    let id = entity(engine, name);
    engine.world().get::<CoverRest>(id).unwrap().copied()
}

fn translation(engine: &Engine, name: &str) -> [f32; 3] {
    let id = entity(engine, name);
    engine
        .world()
        .get::<Transform>(id)
        .unwrap()
        .unwrap()
        .translation
}

fn hash(engine: &mut Engine) -> u64 {
    engine.world_hash().unwrap().as_u64()
}

fn advance(engine: &mut Engine, ticks: u64) {
    for _ in 0..ticks {
        engine.advance_live();
    }
}

// --- M2: a pushed crate ----------------------------------------------------------------------

/// Runs M2 and returns the list after every tick.
fn pushed_crate() -> Vec<Named> {
    let things = with(statics(), &[parked("crate", 0.0, 6.0)]);
    let mut engine = engine_of(config(), &[], &things);
    let mut lists = Vec::new();
    let mut tick = |engine: &mut Engine| {
        engine.advance_live();
        lists.push(named(engine));
    };
    for n in 1..FROM_SPAWN {
        tick(&mut engine);
        assert!(!gives(&engine, "crate"), "advance {n}");
    }
    tick(&mut engine);
    assert!(gives(&engine, "crate"));
    let before = places_of(&engine, "crate");

    let push = |engine: &mut Engine| transform(engine, "crate", |t| t.translation[0] += 0.1);
    push(&mut engine);
    // Physics takes the push in at the end of this tick.
    tick(&mut engine);
    assert_eq!(places_of(&engine, "crate"), before);
    for n in 0..10 {
        push(&mut engine);
        tick(&mut engine);
        assert!(!gives(&engine, "crate"), "gone on the next tick, {n}");
    }
    assert!(translation(&engine, "crate")[0] > 1.0, "it moved");
    for n in 1..=REST {
        tick(&mut engine);
        assert!(!gives(&engine, "crate"), "still counting, {n}");
    }
    tick(&mut engine);
    assert!(gives(&engine, "crate"), "back after `rest_ticks` at rest");
    assert_ne!(places_of(&engine, "crate"), before, "at the new pose");

    let mut fixed = thing("crate", translation(&engine, "crate"), [1.0, 0.75, 0.25]);
    fixed.body = Body::new_static();
    let fresh = built(config(), &[], &with(statics(), &[fixed]));
    assert!(gives(&fresh, "crate"));
    assert_eq!(checked(&engine), checked(&fresh));
    lists
}

#[test]
fn a_pushed_crate_gives_places_again_where_it_stops() {
    pushed_crate();
}

// --- M3: a tipped table ----------------------------------------------------------------------

fn levels(engine: &Engine, name: &str) -> Vec<usize> {
    let mut levels: Vec<usize> = places_of(engine, name).iter().map(|p| p.level).collect();
    levels.sort_unstable();
    levels.dedup();
    levels
}

/// Runs M3 and returns the list after every tick.
fn tipped_table() -> Vec<Named> {
    const LOW: usize = 0;
    const HIGH: usize = 1;
    let mut table = thing("table", [0.0, 0.95, 6.0], [0.8, 0.95, 0.45]);
    table.body = Body::Rigid(RigidBody {
        mass: 10.0,
        ..RigidBody::default()
    });
    let mut engine = engine_of(config(), &[], &with(statics(), &[table]));
    let mut lists = Vec::new();
    let mut tick = |engine: &mut Engine| {
        engine.advance_live();
        lists.push(named(engine));
    };
    while !gives(&engine, "table") {
        tick(&mut engine);
        assert!(engine.frame().as_u64() < 200, "the table never rested");
    }
    assert!(levels(&engine, "table").contains(&HIGH), "a high place");
    let id = entity(&engine, "table");
    let upright = engine
        .world()
        .resource::<PhysicsWorld>()
        .unwrap()
        .solid_pose(id)
        .unwrap()
        .1;

    engine
        .world_mut()
        .resource_mut::<PhysicsWorld>()
        .unwrap()
        .apply_impulse_at_point(id, [0.0, 0.0, 16.0], [0.0, 1.85, 6.0])
        .unwrap();
    let mut gone = 0;
    for _ in 0..600 {
        tick(&mut engine);
        if !gives(&engine, "table") {
            gone += 1;
        } else if gone > 0 {
            break;
        }
    }
    assert!(gone > REST, "no place while it falls: {gone}");
    assert_eq!(levels(&engine, "table"), [LOW], "at rest, lying");
    let lying = engine
        .world()
        .resource::<PhysicsWorld>()
        .unwrap()
        .solid_pose(id)
        .unwrap()
        .1;
    let dot: f32 = (0..4).map(|i| upright[i] * lying[i]).sum();
    assert!(dot.abs() < 0.866, "turned more than 60 degrees: {dot}");
    lists
}

#[test]
fn a_tipped_table_gives_low_places_where_it_lies() {
    tipped_table();
}

// --- M4: no flicker --------------------------------------------------------------------------

/// How often the places of a settled crate appear or vanish over 300 ticks in which its x is
/// `offset(tick)` from where it settled.
fn flickers(offset: impl Fn(u32) -> f32) -> u32 {
    let things = with(statics(), &[parked("crate", 0.0, 6.0)]);
    let mut engine = engine_of(config(), &[], &things);
    advance(&mut engine, FROM_SPAWN);
    let mut there = gives(&engine, "crate");
    assert!(there);
    let mut changes = 0;
    for tick in 0..300 {
        transform(&mut engine, "crate", |t| t.translation[0] = offset(tick));
        engine.advance_live();
        let now = gives(&engine, "crate");
        changes += u32::from(now != there);
        there = now;
    }
    assert!(rest_of(&engine, "crate").is_some());
    changes
}

#[test]
fn a_rocking_body_does_not_flicker() {
    let alternate = |amplitude: f32| move |tick: u32| amplitude * (tick % 2) as f32;
    assert_eq!(flickers(alternate(0.019)), 0, "inside the drift limit");
    assert_eq!(flickers(alternate(0.021)), 1, "just over it");
    // Shoved off, then rocking with every other step over `rest_speed`, within a millimetre.
    let step = 0.05 / 60.0;
    let around = move |tick: u32| {
        let at = [0.0, 1.1, 0.2, 1.1][(tick % 4) as usize];
        0.03 + at * step
    };
    assert_eq!(flickers(around), 1, "around the speed limit");
}

// --- M5: a snapshot --------------------------------------------------------------------------

/// A settled crate and one in the middle of its count.
fn old_and_late(engine: &mut Engine) {
    advance(engine, 20);
    spawn(engine, &parked("late", 6.0, 6.0));
    advance(engine, 10);
    assert!(gives(engine, "old") && !gives(engine, "late"));
    let late = rest_of(engine, "late").expect("counting");
    assert!(!late.settled && late.rest > 0, "{late:?}");
}

#[test]
fn a_restored_snapshot_continues_the_count() {
    let things = with(statics(), &[parked("old", -6.0, 6.0)]);
    let mut uninterrupted = engine_of(config(), &[], &things);
    old_and_late(&mut uninterrupted);
    let ResponseBody::Snapshot { snapshot } =
        uninterrupted.execute(Command::EngineSnapshot).unwrap().body
    else {
        panic!("expected a snapshot");
    };
    let text = serde_json::to_string(&snapshot).unwrap();
    let mut resumed = builder(config()).build().expect("boots");
    let snapshot = serde_json::from_str(&text).unwrap();
    resumed
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .unwrap();

    let mut settled_on = None;
    for tick in 1..=40 {
        uninterrupted.advance_live();
        resumed.advance_live();
        assert_eq!(hash(&mut resumed), hash(&mut uninterrupted), "tick {tick}");
        assert_eq!(named(&resumed), named(&uninterrupted), "tick {tick}");
        assert!(gives(&resumed, "old"), "tick {tick}");
        if gives(&resumed, "late") {
            settled_on.get_or_insert(tick);
        }
    }
    let tick = settled_on.expect("the late crate settled");
    assert!(tick > 1 && tick < REST, "{tick}");
}

// --- M6: a checkpoint ------------------------------------------------------------------------

/// The list after each frame.
fn live(engine: &mut Engine, ticks: u64, into: &mut BTreeMap<u64, Named>) {
    for _ in 0..ticks {
        engine.advance_live();
        into.insert(engine.frame().as_u64(), named(engine));
    }
}

#[test]
fn a_checkpoint_with_movers_untouched_keeps_the_cover() {
    let things = with(statics(), &[parked("old", -6.0, 6.0)]);
    let mut engine = checkpoint_engine(&things);
    advance(&mut engine, FROM_SPAWN);
    assert!(gives(&engine, "old"));
    let (before, rebuilds) = (named(&engine), cover(&engine).rebuilds());
    capture(&mut engine);
    advance(&mut engine, 3);
    restore(&mut engine);
    assert_eq!(cover(&engine).rebuilds(), rebuilds, "kept");
    assert_eq!(named(&engine), before);
}

#[test]
fn a_checkpoint_after_a_mover_moved_rebuilds_the_cover() {
    let things = with(statics(), &[parked("old", -6.0, 6.0)]);
    let mut engine = checkpoint_engine(&things);
    advance(&mut engine, FROM_SPAWN);
    capture(&mut engine);
    let mut seen = BTreeMap::new();
    live(&mut engine, 4, &mut seen);
    let at_capture = seen.values().next().unwrap().clone();
    transform(&mut engine, "old", |t| t.translation[0] += 2.0);
    advance(&mut engine, 3);
    assert!(!gives(&engine, "old"), "it moved");

    restore(&mut engine);
    engine.advance_live();
    assert!(gives(&engine, "old"), "on the first tick after the restore");
    assert_eq!(named(&engine), at_capture);
}

#[test]
fn a_checkpoint_taken_in_mid_count_finishes_it_on_time() {
    let things = with(statics(), &[parked("old", -6.0, 6.0)]);
    let mut engine = checkpoint_engine(&things);
    old_and_late(&mut engine);
    capture(&mut engine);
    let uninterrupted: Vec<Named> = (0..30)
        .map(|_| {
            engine.advance_live();
            named(&engine)
        })
        .collect();
    assert!(gives(&engine, "late"), "settled before the restore");

    restore(&mut engine);
    assert!(!gives(&engine, "late"), "back in mid-count");
    let mut settled_on = None;
    for (tick, list) in (1..).zip(&uninterrupted) {
        engine.advance_live();
        assert_eq!(&named(&engine), list, "tick {tick}");
        assert!(gives(&engine, "old"), "tick {tick}");
        if gives(&engine, "late") {
            settled_on.get_or_insert(tick);
        }
    }
    let tick = settled_on.expect("the late crate settled");
    assert!(tick > 1 && tick < REST, "{tick}");
}

// --- M6b: a replay from a keyframe -----------------------------------------------------------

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

/// Pushes `late` once, ten ticks before the second keyframe.
fn push_late(world: &mut World, ctx: &SystemCtx) {
    if ctx.frame.as_u64() != 2 * KEYFRAME_INTERVAL - 10 {
        return;
    }
    let id = world
        .entities()
        .find(|&e| matches!(world.get::<Name>(e), Ok(Some(n)) if n.0 == "late"))
        .expect("`late`");
    world.get_mut::<Transform>(id).unwrap().unwrap().translation[0] += 1.0;
}

fn replay_builder() -> EngineBuilder {
    builder(config()).system("push_late", push_late)
}

#[test]
fn a_replay_from_a_keyframe_has_the_recorded_places() {
    let sink = SharedSink::default();
    let mut engine = replay_builder().build().expect("boots");
    engine.load_inline_scene(&empty_scene(&[])).unwrap();
    for thing in &with(
        statics(),
        &[parked("old", -6.0, 6.0), parked("late", 6.0, 6.0)],
    ) {
        spawn(&mut engine, thing);
    }
    engine.set_recording(sink.clone()).unwrap();
    let mut recorded: BTreeMap<u64, (u64, Named)> = BTreeMap::new();
    for _ in 0..2 * KEYFRAME_INTERVAL + 40 {
        engine.advance_live();
        let state = (hash(&mut engine), named(&engine));
        recorded.insert(engine.frame().as_u64(), state);
    }
    engine.stop_recording().unwrap();
    let bytes = sink.0.lock().unwrap().clone();
    let reader = ReplayReader::new(&bytes).unwrap();
    let late_in = |list: &Named| list.iter().any(|(_, s)| s.iter().any(|n| n == "late"));

    for (keyframe, settled) in [(KEYFRAME_INTERVAL, true), (2 * KEYFRAME_INTERVAL, false)] {
        let seek = reader.seek(FrameIndex::new(keyframe + 30)).unwrap();
        let (at, snapshot) = seek.keyframe.expect("a keyframe");
        assert_eq!(at.as_u64(), keyframe);
        let mut replayed = replay_builder().build().expect("boots");
        replayed.load_inline_scene(&empty_scene(&[])).unwrap();
        replayed
            .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
            .unwrap();
        // The recorded steps, taken one tick at a time so each frame can be compared.
        let ticks: u64 = seek
            .deltas
            .iter()
            .map(|record| match record {
                ReplayRecord::Command {
                    command: Command::SimStep(step),
                    ..
                } => step.ticks,
                other => panic!("not a step: {other:?}"),
            })
            .sum();
        assert!(ticks >= 30, "{ticks}");
        let mut settled_on = None;
        for after in 1..=30 {
            replayed
                .execute(Command::SimStep(SimStepParams {
                    ticks: 1,
                    hash: false,
                }))
                .unwrap();
            let frame = replayed.frame().as_u64();
            assert_eq!(frame, keyframe + after);
            let (live_hash, list) = &recorded[&frame];
            assert_eq!(hash(&mut replayed), *live_hash, "frame {frame}");
            assert_eq!(&named(&replayed), list, "frame {frame}");
            if late_in(&named(&replayed)) {
                settled_on.get_or_insert(after);
            }
        }
        let after = settled_on.expect("`late` gives places");
        if settled {
            assert_eq!(after, 1, "a settled crate, on the first tick");
        } else {
            assert!(after > 1 && after < REST, "{after}");
        }
    }
}

// --- M7: hashes ------------------------------------------------------------------------------

/// Slides the body named `sliding` along x, every tick.
fn slide(world: &mut World, _ctx: &SystemCtx) {
    let found = world
        .entities()
        .find(|&e| matches!(world.get::<Name>(e), Ok(Some(n)) if n.0 == "sliding"));
    if let Some(id) = found {
        world.get_mut::<Transform>(id).unwrap().unwrap().translation[0] += 0.03;
    }
}

fn moving_bodies() -> Vec<Thing> {
    let mut falling = thing("falling", [6.0, 4.0, 0.0], [0.5, 0.5, 0.5]);
    falling.body = Body::Rigid(RigidBody::default());
    let mut tumbling = thing("tumbling", [6.3, 6.0, 0.2], [0.5, 0.5, 0.5]);
    tumbling.body = Body::Rigid(RigidBody::default());
    let mut sliding = thing("sliding", [-6.0, 0.5, 4.0], [0.5, 0.5, 0.5]);
    sliding.body = Body::new_kinematic();
    vec![floor(), wall("a", 0.0, 0.0), falling, tumbling, sliding]
}

pub(crate) fn moving_engine(cover: Option<CoverConfig>) -> Engine {
    let mut builder = Engine::builder()
        .system("slide", slide)
        .system("cover_update", cover_update);
    if let Some(cover) = cover {
        builder = builder.cover(cover);
    }
    let mut engine = builder.build().expect("boots");
    engine.load_inline_scene(&empty_scene(&[])).unwrap();
    for thing in &moving_bodies() {
        spawn(&mut engine, thing);
    }
    engine
}

#[test]
fn a_world_without_cover_hashes_as_before() {
    // Written down from the tree without `CoverRest`.
    const BEFORE: [u64; 6] = [
        0x4a50_f581_5c6f_59d5,
        0x37f8_b193_6b52_3f86,
        0x685e_7c76_3ec8_b780,
        0x0845_25e2_5cd2_4e43,
        0x5bed_df76_fb3e_34cf,
        0x4cbe_fda2_8767_3719,
    ];
    let mut engine = moving_engine(None);
    let hashes: Vec<u64> = (0..BEFORE.len())
        .map(|_| {
            advance(&mut engine, 10);
            hash(&mut engine)
        })
        .collect();
    assert_eq!(hashes, BEFORE);
    assert_eq!(engine.world().component_count::<CoverRest>(), 0);
}

#[test]
fn the_cover_trace_moves_no_hash() {
    let mut plain = moving_engine(Some(config()));
    advance(&mut plain, 60);
    let mut traced = moving_engine(Some(config()));
    let lines = trace(&mut traced, &InputScript::new(), 60, &[TraceChannel::Cover]).unwrap();
    assert!(!lines.is_empty());
    assert!(traced.world().component_count::<CoverRest>() > 0);
    assert_eq!(hash(&mut traced), hash(&mut plain));
}

// --- M8: who counts --------------------------------------------------------------------------

#[test]
fn motors_sensors_and_other_layers_do_not_count() {
    const LAYERS: &[&str] = &["cover"];
    let config = CoverConfig {
        layers: names(&["cover"]),
        ..config()
    };
    let mut a = wall("a", 0.0, 0.0);
    a.layer = Some("cover");
    let statics = [floor(), a];
    let plain = checked(&built(config.clone(), LAYERS, &statics));

    let spot = [0.0, 0.5, -0.75];
    let mut kinematic = thing("kinematic", spot, [0.4, 0.5, 0.2]);
    kinematic.body = Body::new_kinematic();
    let mut rigid = thing("rigid", [1.2, 0.5, -0.75], [0.4, 0.5, 0.2]);
    rigid.body = Body::Rigid(RigidBody::default());
    let mut thrust = thing("thrust", [-1.2, 0.5, -0.75], [0.3, 0.5, 0.2]);
    thrust.body = Body::new_kinematic();
    thrust.layer = Some("cover");
    let mut engine = engine_of(config, LAYERS, &statics);
    spawn(&mut engine, &kinematic);
    spawn(&mut engine, &rigid);
    let thrust = spawn(&mut engine, &thrust);
    let world = engine.world_mut();
    world.insert(thrust, ThrustMotor::default()).unwrap();
    let motor = world.spawn();
    world.insert(motor, Name("motor".to_owned())).unwrap();
    let at = Transform {
        translation: [2.4, 0.0, -0.7],
        ..Transform::default()
    };
    world.insert(motor, at).unwrap();
    world.insert(motor, CharacterMotor::default()).unwrap();
    let layers = names(&["cover"]);
    world.insert(motor, QueryLayers { layers }).unwrap();
    let mut sensor = thing("sensor", [0.0, 0.5, 0.75], [0.4, 0.5, 0.2]);
    sensor.body = Body::new_kinematic();
    sensor.layer = Some("cover");
    let sensor = spawn(&mut engine, &sensor);
    engine
        .world_mut()
        .get_mut::<Collider>(sensor)
        .unwrap()
        .unwrap()
        .sensor = true;
    for tick in 1..=3 * REST + 2 {
        engine.advance_live();
        if tick > 2 {
            assert_eq!(checked(&engine), plain, "tick {tick}");
        }
        assert_eq!(engine.world().component_count::<CoverRest>(), 0, "{tick}");
    }
    let physics = engine.world().resource::<PhysicsWorld>().unwrap();
    assert!(physics.solid_pose(motor).is_some() && physics.solid_pose(thrust).is_some());

    // The control: the same kinematic body on the layer.
    let id = entity(&engine, "kinematic");
    let layers = names(&["cover"]);
    engine
        .world_mut()
        .insert(id, QueryLayers { layers })
        .unwrap();
    advance(&mut engine, FROM_SPAWN);
    assert_ne!(named(&engine), plain);
    assert_eq!(engine.world().component_count::<CoverRest>(), 1);
}

#[test]
fn bodies_below_a_motor_do_not_count() {
    const LAYERS: &[&str] = &["cover"];
    let config = CoverConfig {
        layers: names(&["cover"]),
        ..config()
    };
    let mut a = wall("a", 0.0, 0.0);
    a.layer = Some("cover");
    let statics = [floor(), a];
    let plain = checked(&built(config.clone(), LAYERS, &statics));
    let mut engine = engine_of(config, LAYERS, &statics);
    let part = |name, at| {
        let mut body = thing(name, at, [0.4, 0.5, 0.2]);
        body.body = Body::new_kinematic();
        body.layer = Some("cover");
        body
    };
    let node = |world: &mut World, name: &str, translation: [f32; 3]| {
        let id = world.spawn();
        world.insert(id, Name(name.to_owned())).unwrap();
        let at = Transform {
            translation,
            ..Transform::default()
        };
        world.insert(id, at).unwrap();
        id
    };
    let hang = |engine: &mut Engine, child, parent| {
        engine.world_mut().insert(child, Parent(parent)).unwrap();
    };

    let motor = node(engine.world_mut(), "motor", [-5.0, 0.0, -3.0]);
    let world = engine.world_mut();
    world.insert(motor, CharacterMotor::default()).unwrap();
    let child = spawn(&mut engine, &part("child", [0.0, 0.5, 1.5]));
    hang(&mut engine, child, motor);

    let thrust = spawn(&mut engine, &part("thrust", [5.0, 0.5, -3.0]));
    let world = engine.world_mut();
    world.insert(thrust, ThrustMotor::default()).unwrap();
    let link = node(world, "link", [0.0; 3]);
    hang(&mut engine, link, thrust);
    let grandchild = spawn(&mut engine, &part("grandchild", [0.0, 0.0, 1.5]));
    hang(&mut engine, grandchild, link);

    for tick in 1..=3 * REST + 2 {
        engine.advance_live();
        if tick > 2 {
            assert_eq!(checked(&engine), plain, "tick {tick}");
        }
        assert_eq!(engine.world().component_count::<CoverRest>(), 0, "{tick}");
    }
    let physics = engine.world().resource::<PhysicsWorld>().unwrap();
    assert!(physics.solid_pose(child).is_some() && physics.solid_pose(grandchild).is_some());

    // The control: a crate that carries a motor counts.
    let carrier = spawn(&mut engine, &part("carrier", [0.0, 0.5, 6.0]));
    let rider = node(engine.world_mut(), "rider", [0.0, 0.5, 0.0]);
    let world = engine.world_mut();
    world.insert(rider, CharacterMotor::default()).unwrap();
    hang(&mut engine, rider, carrier);
    advance(&mut engine, FROM_SPAWN);
    assert!(gives(&engine, "carrier"));
    assert_eq!(engine.world().component_count::<CoverRest>(), 1);
}

/// What [`kill`] does once, in the tick it runs in.
#[derive(Default)]
struct Kill {
    despawn: Vec<EntityId>,
    /// Spawned right after, into the slot freed last.
    then: Option<Thing>,
}

/// Runs before `cover_update`, so physics still holds the bodies of what it despawns.
fn kill(world: &mut World, _ctx: &SystemCtx) {
    let Some(kill) = world.remove_resource::<Kill>() else {
        return;
    };
    for id in kill.despawn {
        world.despawn(id).unwrap();
    }
    if let Some(thing) = kill.then {
        let id = world.spawn();
        world.insert(id, Name(thing.name.to_owned())).unwrap();
        let at = Transform {
            translation: thing.at,
            ..Transform::default()
        };
        world.insert(id, at).unwrap();
        let collider = Collider {
            shape: thing.shape,
            body: thing.body,
            layer: None,
            sensor: false,
        };
        world.insert(id, collider).unwrap();
    }
}

/// Crates `old` and `kept`, settled, and `late`, counting, under a [`kill`] that runs before
/// `cover_update`.
fn three_crates() -> Engine {
    let mut engine = Engine::builder()
        .cover(config())
        .system("kill", kill)
        .system("cover_update", cover_update)
        .build()
        .expect("boots");
    engine.load_inline_scene(&empty_scene(&[])).unwrap();
    let parked = [parked("old", -6.0, 6.0), parked("kept", 0.0, 12.0)];
    for thing in &with(statics(), &parked) {
        spawn(&mut engine, thing);
    }
    old_and_late(&mut engine);
    engine
}

/// The list of a world that was built with `parked` and has let them settle.
fn fresh(parked: &[Thing]) -> Named {
    let mut engine = engine_of(config(), &[], &with(statics(), parked));
    advance(&mut engine, FROM_SPAWN);
    for body in parked {
        assert!(gives(&engine, body.name), "{}", body.name);
    }
    checked(&engine)
}

#[test]
fn a_mover_despawned_before_cover_update_leaves() {
    let mut engine = three_crates();
    let without = fresh(&[parked("kept", 0.0, 12.0)]);
    let despawn = vec![entity(&engine, "old"), entity(&engine, "late")];
    engine.world_mut().insert_resource(Kill {
        despawn,
        then: None,
    });
    for tick in 1..=3 * REST {
        engine.advance_live();
        assert_eq!(named(&engine), without, "tick {tick}");
    }
}

#[test]
fn a_new_entity_in_a_despawned_movers_slot_is_not_that_mover() {
    let mut engine = three_crates();
    advance(&mut engine, REST);
    assert!(gives(&engine, "late"), "all three settled");
    let remaining = [parked("kept", 0.0, 12.0), parked("late", 6.0, 6.0)];
    let without = fresh(&remaining);
    let new = parked("new", 6.0, -6.0);
    let with_new = fresh(&[remaining[0].clone(), remaining[1].clone(), new.clone()]);
    let old = entity(&engine, "old");
    engine.world_mut().insert_resource(Kill {
        despawn: vec![old],
        then: Some(new),
    });
    for tick in 1..=3 * REST {
        engine.advance_live();
        let reused = entity(&engine, "new");
        assert_eq!(reused.index(), old.index(), "the slot was not reused");
        assert_ne!(reused.generation(), old.generation());
        // Spawned during tick 1, after that tick's bodies were read.
        let expected = if tick < FROM_SPAWN {
            &without
        } else {
            &with_new
        };
        assert_eq!(&named(&engine), expected, "tick {tick}");
    }
}

// --- M9: clocks ------------------------------------------------------------------------------

/// What [`clocks`] does to the tick it runs in.
#[derive(Clone, Copy, Default, PartialEq)]
enum Clock {
    #[default]
    Run,
    Hold,
    Freeze,
    Scale,
}

fn clocks(world: &mut World, _ctx: &SystemCtx) {
    let what = world.resource::<Clock>().copied().unwrap_or_default();
    match what {
        Clock::Run => {}
        Clock::Hold => world.resource_mut::<GameClock>().unwrap().hold(),
        Clock::Scale => world.resource_mut::<GameClock>().unwrap().scale(0.25),
        Clock::Freeze => world.resource_mut::<PhysicsWorld>().unwrap().freeze(),
    }
}

/// The advance on which a parked crate gives places, with `ticks` advances under `what` after the
/// seventh.
fn settles_on(what: Clock, ticks: u64) -> u64 {
    let mut engine = builder(config())
        .system("clocks", clocks)
        .build()
        .expect("boots");
    engine.load_inline_scene(&empty_scene(&[])).unwrap();
    for thing in &with(statics(), &[parked("crate", 0.0, 6.0)]) {
        spawn(&mut engine, thing);
    }
    for tick in 1..=200 {
        let now = if (8..8 + ticks).contains(&tick) {
            what
        } else {
            Clock::Run
        };
        engine.world_mut().insert_resource(now);
        engine.advance_live();
        if gives(&engine, "crate") {
            return tick;
        }
    }
    panic!("the crate never settled");
}

#[test]
fn held_frozen_and_slowed_ticks_count_gameplay_time() {
    assert_eq!(settles_on(Clock::Run, 0), FROM_SPAWN);
    // Ten: a longer hold lets the physics put the crate to sleep, which settles it at once.
    assert_eq!(settles_on(Clock::Hold, 10), FROM_SPAWN + 10);
    assert_eq!(settles_on(Clock::Freeze, 30), FROM_SPAWN + 30);
    // Twenty ticks at a quarter are five of gameplay, fifteen lost; the physics step, a tick
    // behind the gameplay clock, loses one more as the slowdown ends.
    assert_eq!(settles_on(Clock::Scale, 20), FROM_SPAWN + 16);
}

#[test]
fn motion_is_noticed_while_the_clock_is_held() {
    let mut engine = builder(config())
        .system("clocks", clocks)
        .build()
        .expect("boots");
    engine.load_inline_scene(&empty_scene(&[])).unwrap();
    for thing in &with(statics(), &[parked("crate", 0.0, 6.0)]) {
        spawn(&mut engine, thing);
    }
    advance(&mut engine, FROM_SPAWN);
    assert!(gives(&engine, "crate"));
    engine.world_mut().insert_resource(Clock::Hold);
    engine.advance_live();
    transform(&mut engine, "crate", |t| t.translation[0] += 1.0);
    advance(&mut engine, 2);
    assert!(!gives(&engine, "crate"), "pushed under a hold");
    advance(&mut engine, REST);
    assert!(!gives(&engine, "crate"), "and counts nothing");
}

// --- M10: thread counts ----------------------------------------------------------------------

#[test]
fn movers_do_not_depend_on_the_thread_count() {
    let pushed = |threads| par::with_threads(threads, pushed_crate);
    assert_eq!(pushed(1), pushed(8));
    let tipped = |threads| par::with_threads(threads, tipped_table);
    assert_eq!(tipped(1), tipped(8));
}

// --- M11: the trace --------------------------------------------------------------------------

/// Pushes `crate` on frames 20 to 30.
fn push_crate(world: &mut World, ctx: &SystemCtx) {
    if !(20..=30).contains(&ctx.frame.as_u64()) {
        return;
    }
    let found = world
        .entities()
        .find(|&e| matches!(world.get::<Name>(e), Ok(Some(n)) if n.0 == "crate"));
    if let Some(id) = found {
        world.get_mut::<Transform>(id).unwrap().unwrap().translation[0] += 0.1;
    }
}

#[test]
fn the_cover_trace_says_why() {
    let mut engine = builder(config())
        .system("push_crate", push_crate)
        .build()
        .expect("boots");
    engine.load_inline_scene(&empty_scene(&[])).unwrap();
    for thing in &with(statics(), &[parked("crate", 0.0, 6.0)]) {
        spawn(&mut engine, thing);
    }
    let records = trace(&mut engine, &InputScript::new(), 60, &[TraceChannel::Cover]).unwrap();
    let mut text = Vec::new();
    write_jsonl(&records, &mut text).unwrap();
    let text = String::from_utf8(text).unwrap();
    let line =
        |tick: u32, rest: &str| format!("{{\"channel\":\"cover\",\"tick\":{tick},{rest}}}\n");
    let changed = |tick, places: u32, removed: u32, added: u32, why: &str| {
        let causes = format!("[{{\"entity\":\"crate\",\"why\":\"{why}\"}}]");
        line(
            tick,
            &format!(
                "\"places\":{places},\"removed\":{removed},\"added\":{added},\"causes\":{causes}"
            ),
        )
    };
    let expected = [
        line(
            1,
            "\"places\":4,\"removed\":0,\"added\":4,\"causes\":[],\"all\":true",
        ),
        changed(16, 8, 0, 4, "settled"),
        changed(21, 4, 4, 0, "moving"),
        changed(46, 8, 0, 4, "settled"),
    ];
    assert_eq!(text, expected.concat());
}
