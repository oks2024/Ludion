//! The engine hosts cover: the places follow the static geometry, are derived state (hash,
//! snapshot, threads), survive a checkpoint only while the statics do, and say what is wrong.

use std::path::PathBuf;
use std::time::Duration;

use crossbeam_channel::{bounded, unbounded};
use ludion_core::codes::code;
use ludion_core::ids::EntityId;
use ludion_core::par;
use ludion_core::rng::DeterministicRng;
use ludion_core::time::{FrameIndex, TickRate};
use ludion_cover::Place;
use ludion_ecs::SystemCtx;
use ludion_engine::live::{StampedCommand, run_live, shutdown_channel};
use ludion_engine::{
    CheckpointConfig, Checkpoints, Cover, CoverConfig, CoverLevel, CoverRest, CoverSpot, Egress,
    EgressChannels, Engine, EngineBuilder, Name, RestoreOutcome, SceneSwitch, Transform,
    cover_update,
};
use ludion_physics::{LayerSet, QueryLayers};
use ludion_protocol::command::{
    EngineRestoreParams, SimStepParams, StreamSubscribeParams, SubscribeMode,
};
use ludion_protocol::event::{Event, LogEvent};
use ludion_protocol::frame::FrameFormat;
use ludion_protocol::{Channel, Command, ResponseBody};
use ludion_spatial::{Body, Collider, RigidBody, Shape};

// --- scenes ---------------------------------------------------------------------------------

/// One body to spawn.
#[derive(Clone)]
pub(crate) struct Thing {
    pub(crate) name: &'static str,
    pub(crate) at: [f32; 3],
    pub(crate) yaw: f32,
    pub(crate) shape: Shape,
    pub(crate) body: Body,
    pub(crate) layer: Option<&'static str>,
    pub(crate) query_layers: Vec<&'static str>,
}

pub(crate) fn thing(name: &'static str, at: [f32; 3], half: [f32; 3]) -> Thing {
    Thing {
        name,
        at,
        yaw: 0.0,
        shape: Shape::Box { half_extents: half },
        body: Body::new_static(),
        layer: None,
        query_layers: Vec::new(),
    }
}

/// A 40 m floor whose top is at y = 0.
pub(crate) fn floor() -> Thing {
    thing("floor", [0.0, -0.5, 0.0], [20.0, 0.5, 20.0])
}

/// A 4 m wall, 1.5 m high, along x about `(x, z)`.
pub(crate) fn wall(name: &'static str, x: f32, z: f32) -> Thing {
    thing(name, [x, 0.75, z], [2.0, 0.75, 0.25])
}

/// Where a body stands on the `-z` side of the wall at the origin.
pub(crate) const FRONT: [f32; 3] = [0.0, 0.0, -0.7];

pub(crate) fn names(names: &[&str]) -> LayerSet {
    LayerSet::from(names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>())
}

pub(crate) fn config() -> CoverConfig {
    CoverConfig::default()
}

/// A scene with physics and no entities; `layers` are the names declared besides `default`.
pub(crate) fn empty_scene(layers: &[&str]) -> String {
    let mut out = "format: 1\nseed: 1\nphysics:\n  space: free\n".to_owned();
    if !layers.is_empty() {
        out += "  layers:\n";
        for layer in layers {
            out += &format!("    - name: {layer}\n");
        }
    }
    out + "entities: []\n"
}

pub(crate) fn spawn(engine: &mut Engine, thing: &Thing) -> EntityId {
    let world = engine.world_mut();
    let id = world.spawn();
    world.insert(id, Name(thing.name.to_owned())).unwrap();
    world
        .insert(
            id,
            Transform {
                translation: thing.at,
                rotation: [0.0, thing.yaw, 0.0],
                ..Transform::default()
            },
        )
        .unwrap();
    let collider = Collider {
        shape: thing.shape.clone(),
        body: thing.body,
        layer: thing.layer.map(str::to_owned),
        sensor: false,
    };
    world.insert(id, collider).unwrap();
    if !thing.query_layers.is_empty() {
        let layers = names(&thing.query_layers);
        world.insert(id, QueryLayers { layers }).unwrap();
    }
    id
}

pub(crate) fn builder(config: CoverConfig) -> EngineBuilder {
    Engine::builder()
        .cover(config)
        .system("cover_update", cover_update)
}

/// An engine on a scene with `layers` declared and `things` spawned, not yet ticked.
pub(crate) fn engine_of(config: CoverConfig, layers: &[&str], things: &[Thing]) -> Engine {
    let mut engine = builder(config).build().expect("boots");
    engine.load_inline_scene(&empty_scene(layers)).unwrap();
    for thing in things {
        spawn(&mut engine, thing);
    }
    engine
}

/// The two ticks it takes a change to show: physics takes it in, then cover reads it.
pub(crate) fn settle(engine: &mut Engine) {
    engine.advance_live();
    engine.advance_live();
}

pub(crate) fn built(config: CoverConfig, layers: &[&str], things: &[Thing]) -> Engine {
    let mut engine = engine_of(config, layers, things);
    settle(&mut engine);
    engine
}

pub(crate) fn cover(engine: &Engine) -> &Cover {
    engine.world().resource::<Cover>().expect("cover is on")
}

pub(crate) fn entity(engine: &Engine, name: &str) -> EntityId {
    let world = engine.world();
    world
        .entities()
        .find(|&e| matches!(world.get::<Name>(e), Ok(Some(n)) if n.0 == name))
        .unwrap_or_else(|| panic!("no entity `{name}`"))
}

fn name_of(engine: &Engine, id: EntityId) -> String {
    engine.world().get::<Name>(id).unwrap().unwrap().0.clone()
}

/// The places with their sources as sorted names, since entity ids differ between worlds.
pub(crate) fn named(engine: &Engine) -> Vec<(Place, Vec<String>)> {
    cover(engine)
        .places()
        .iter()
        .map(|place| {
            let mut sources: Vec<String> = place
                .sources
                .iter()
                .map(|&id| name_of(engine, id))
                .collect();
            sources.sort();
            let mut place = place.clone();
            place.sources.clear();
            (place, sources)
        })
        .collect()
}

/// A list that is worth comparing: not empty, with a place in front of the wall at the origin.
pub(crate) fn checked(engine: &Engine) -> Vec<(Place, Vec<String>)> {
    let list = named(engine);
    assert!(!list.is_empty(), "no places");
    assert!(
        cover(engine).spot_at(FRONT, 0.5).is_some(),
        "no place in front of the wall: {list:?}"
    );
    list
}

pub(crate) fn sources(list: &[(Place, Vec<String>)]) -> Vec<&str> {
    let mut all: Vec<&str> = list
        .iter()
        .flat_map(|(_, s)| s.iter().map(String::as_str))
        .collect();
    all.sort();
    all.dedup();
    all
}

// --- H1: the places follow the geometry ------------------------------------------------------

/// Applies `change` to the engine, gives it two ticks and compares with a fresh engine holding
/// `now`; one rebuild, then idle ticks add none.
fn follows(
    engine: &mut Engine,
    what: &str,
    layers: &[&str],
    now: &[Thing],
    change: impl FnOnce(&mut Engine),
) {
    let before = checked(engine);
    let rebuilds = cover(engine).rebuilds();
    change(engine);
    settle(engine);
    let after = checked(engine);
    assert_ne!(before, after, "{what}: the list did not change");
    let fresh = built(config(), layers, now);
    assert_eq!(after, checked(&fresh), "{what}");
    assert_eq!(cover(engine).rebuilds(), rebuilds + 1, "{what}: rebuilds");
    for _ in 0..3 {
        engine.advance_live();
    }
    assert_eq!(cover(engine).rebuilds(), rebuilds + 1, "{what}: idle ticks");
}

pub(crate) fn transform(engine: &mut Engine, name: &str, edit: impl FnOnce(&mut Transform)) {
    let id = entity(engine, name);
    edit(
        engine
            .world_mut()
            .get_mut::<Transform>(id)
            .unwrap()
            .unwrap(),
    );
}

pub(crate) fn collider(engine: &mut Engine, name: &str, edit: impl FnOnce(&mut Collider)) {
    let id = entity(engine, name);
    edit(engine.world_mut().get_mut::<Collider>(id).unwrap().unwrap());
}

#[test]
fn the_places_follow_the_geometry() {
    const LAYERS: &[&str] = &["other"];
    let a = wall("a", 0.0, 0.0);
    // A square footprint, so that a box and a cylinder have equal boxes.
    let post = thing("post", [-8.0, 0.75, 6.0], [1.0, 0.75, 1.0]);
    let mut things = vec![floor(), a.clone(), post];
    let mut engine = built(config(), LAYERS, &things);
    assert!(cover(&engine).rebuilds() >= 1);

    let b = wall("b", 8.0, 0.0);
    things.push(b.clone());
    follows(&mut engine, "add", LAYERS, &things, |e| {
        spawn(e, &b);
    });

    things[3].at = [8.0, 0.75, 4.0];
    follows(&mut engine, "move", LAYERS, &things, |e| {
        transform(e, "b", |t| t.translation = [8.0, 0.75, 4.0]);
    });

    things[3].yaw = 30.0;
    follows(&mut engine, "turn in place", LAYERS, &things, |e| {
        transform(e, "b", |t| t.rotation = [0.0, 30.0, 0.0]);
    });

    things.pop();
    follows(&mut engine, "remove", LAYERS, &things, |e| {
        let id = entity(e, "b");
        e.world_mut().despawn(id).unwrap();
    });

    let c = wall("c", 8.0, -6.0);
    things.push(c.clone());
    follows(&mut engine, "add c", LAYERS, &things, |e| {
        spawn(e, &c);
    });

    things[3].layer = Some("other");
    follows(&mut engine, "re-layer by Collider", LAYERS, &things, |e| {
        collider(e, "c", |col| col.layer = Some("other".to_owned()));
    });
    assert!(!sources(&named(&engine)).contains(&"c"));

    things[3].query_layers = vec!["default"];
    follows(
        &mut engine,
        "re-layer by QueryLayers",
        LAYERS,
        &things,
        |e| {
            let id = entity(e, "c");
            let layers = names(&["default"]);
            e.world_mut().insert(id, QueryLayers { layers }).unwrap();
        },
    );
    assert!(sources(&named(&engine)).contains(&"c"));

    let cylinder = Shape::Cylinder {
        half_height: 0.75,
        radius: 1.0,
    };
    things[2].shape = cylinder.clone();
    follows(&mut engine, "swap the shape", LAYERS, &things, |e| {
        collider(e, "post", |col| col.shape = cylinder.clone());
    });

    // Changed and changed back between two ticks. A plain regression case: the physics world only
    // sees the collider as it stands at the tick, so no fault of this host alone turns it red.
    collider(&mut engine, "a", |col| {
        col.shape = Shape::Sphere { radius: 1.0 }
    });
    let shape = a.shape.clone();
    collider(&mut engine, "a", |col| col.shape = shape);
    settle(&mut engine);
    assert_eq!(
        checked(&engine),
        checked(&built(config(), LAYERS, &things)),
        "a shape swapped there and back"
    );

    // One static despawned and an equal one spawned in its place.
    let old = entity(&engine, "c");
    engine.world_mut().despawn(old).unwrap();
    things[3].name = "c2";
    spawn(&mut engine, &things[3]);
    settle(&mut engine);
    // Before the names are looked up, which a despawned source has none of.
    let live: Vec<EntityId> = engine.world().entities().collect();
    let dead: Vec<EntityId> = cover(&engine)
        .places()
        .iter()
        .flat_map(|p| p.sources.iter().copied())
        .filter(|source| !live.contains(source))
        .collect();
    assert!(
        dead.is_empty(),
        "replaced: places keep despawned sources {dead:?}"
    );
    let list = checked(&engine);
    assert_eq!(list, checked(&built(config(), LAYERS, &things)), "replaced");
    assert!(sources(&list).contains(&"c2") && !sources(&list).contains(&"c"));
    let new = entity(&engine, "c2");
    assert!(
        cover(&engine)
            .places()
            .iter()
            .any(|p| p.sources.contains(&new))
    );
}

// --- H2: derived state leaves the hash alone --------------------------------------------------

fn moving_things() -> Vec<Thing> {
    // Off the cover layer, so no rest state enters the hash.
    let mut falling = thing("falling", [6.0, 4.0, 0.0], [0.5, 0.5, 0.5]);
    falling.body = Body::Rigid(RigidBody::default());
    falling.layer = Some("other");
    let mut tumbling = thing("tumbling", [6.3, 6.0, 0.2], [0.5, 0.5, 0.5]);
    tumbling.body = Body::Rigid(RigidBody::default());
    tumbling.layer = Some("other");
    vec![floor(), wall("a", 0.0, 0.0), falling, tumbling]
}

fn hashes(engine: &mut Engine, ticks: usize) -> Vec<u64> {
    (0..ticks)
        .map(|_| {
            engine.advance_live();
            engine.world_hash().unwrap().as_u64()
        })
        .collect()
}

#[test]
fn cover_is_invisible_to_the_world_hash() {
    let mut with = engine_of(config(), &["other"], &moving_things());
    let mut without = Engine::builder()
        .system("cover_update", cover_update)
        .build()
        .expect("boots");
    without.load_inline_scene(&empty_scene(&["other"])).unwrap();
    for thing in &moving_things() {
        spawn(&mut without, thing);
    }
    let y = |engine: &Engine| {
        let id = entity(engine, "falling");
        engine
            .world()
            .get::<Transform>(id)
            .unwrap()
            .unwrap()
            .translation[1]
    };
    let before = y(&without);
    assert_eq!(hashes(&mut with, 20), hashes(&mut without, 20));
    assert!(y(&with) < before - 0.1, "the bodies move");
    assert_eq!(with.world().component_count::<CoverRest>(), 0);
    checked(&with);
    assert!(without.world().resource::<Cover>().is_none());
}

// --- H3: a restore from bytes ----------------------------------------------------------------

#[test]
fn a_restored_world_has_the_same_places() {
    let things = [floor(), wall("a", 0.0, 0.0), wall("b", 7.0, 5.0)];
    let mut uninterrupted = engine_of(config(), &[], &things);
    for _ in 0..11 {
        uninterrupted.advance_live();
    }

    let mut first = engine_of(config(), &[], &things);
    for _ in 0..10 {
        first.advance_live();
    }
    let ResponseBody::Snapshot { snapshot } = first.execute(Command::EngineSnapshot).unwrap().body
    else {
        panic!("expected a snapshot");
    };
    assert!(snapshot.get("cover").is_none(), "cover is derived state");
    let text = serde_json::to_string(&snapshot).unwrap();

    let mut resumed = builder(config()).build().expect("boots");
    let snapshot = serde_json::from_str(&text).unwrap();
    resumed
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .unwrap();
    assert!(
        cover(&resumed).places().is_empty(),
        "a restore starts fresh"
    );
    resumed.advance_live();

    checked(&resumed);
    assert_eq!(cover(&resumed).places(), cover(&uninterrupted).places());
}

// --- H4: a checkpoint -------------------------------------------------------------------------

fn checkpoint_builder() -> EngineBuilder {
    builder(config()).checkpoints(CheckpointConfig::default())
}

pub(crate) fn checkpoint_engine(things: &[Thing]) -> Engine {
    let mut engine = checkpoint_builder().build().expect("boots");
    engine.load_inline_scene(&empty_scene(&[])).unwrap();
    for thing in things {
        spawn(&mut engine, thing);
    }
    settle(&mut engine);
    engine
}

pub(crate) fn checkpoints(engine: &mut Engine) -> &mut Checkpoints {
    engine
        .world_mut()
        .resource_mut::<Checkpoints>()
        .expect("checkpoints are enabled")
}

pub(crate) fn capture(engine: &mut Engine) {
    checkpoints(engine).capture("cp");
    engine.advance_live();
}

pub(crate) fn restore(engine: &mut Engine) {
    checkpoints(engine).restore("cp");
    engine.advance_live();
    assert!(
        matches!(
            checkpoints(engine).last_restore(),
            Some(RestoreOutcome::Restored { .. })
        ),
        "the restore ran"
    );
}

/// A second rebuild, so that a kept cover's count differs from a fresh one's.
pub(crate) fn rebuild_again(engine: &mut Engine) {
    let cover = engine.world_mut().resource_mut::<Cover>().unwrap();
    let config = cover.config().clone();
    cover.set_config(config).unwrap();
    engine.advance_live();
}

fn pair() -> [Thing; 3] {
    [floor(), wall("a", 0.0, 0.0), wall("b", 7.0, 5.0)]
}

#[test]
fn a_checkpoint_keeps_the_cover_of_unchanged_statics() {
    let mut engine = checkpoint_engine(&pair());
    rebuild_again(&mut engine);
    let rebuilds = cover(&engine).rebuilds();
    assert!(rebuilds >= 2);
    let before = checked(&engine);

    capture(&mut engine);
    engine.advance_live();
    restore(&mut engine);
    assert_eq!(cover(&engine).rebuilds(), rebuilds, "kept");
    assert_eq!(checked(&engine), before, "readable at once");
    settle(&mut engine);
    assert_eq!(cover(&engine).rebuilds(), rebuilds, "and not rebuilt after");
}

#[test]
fn a_checkpoint_after_a_static_moved_rebuilds_the_cover() {
    let mut engine = checkpoint_engine(&pair());
    capture(&mut engine);
    transform(&mut engine, "b", |t| t.translation = [7.0, 0.75, 9.0]);
    rebuild_again(&mut engine);
    settle(&mut engine);
    assert!(cover(&engine).rebuilds() >= 2);

    restore(&mut engine);
    assert!(cover(&engine).rebuilds() <= 1, "not kept");
    settle(&mut engine);
    assert_eq!(checked(&engine), checked(&built(config(), &[], &pair())));
}

#[test]
fn a_checkpoint_drops_a_runtime_config() {
    let mut engine = checkpoint_engine(&pair());
    capture(&mut engine);
    let thin = CoverConfig {
        radius: 0.3,
        ..config()
    };
    let cover_mut = engine.world_mut().resource_mut::<Cover>().unwrap();
    cover_mut.set_config(thin.clone()).unwrap();
    engine.advance_live();
    let changed = checked(&engine);

    restore(&mut engine);
    assert_eq!(cover(&engine).config(), &config());
    settle(&mut engine);
    let after = checked(&engine);
    assert_ne!(after, changed);
    assert_eq!(after, checked(&built(config(), &[], &pair())));
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ludion-cover-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn a_scene_switch_gives_a_fresh_cover_even_when_carried() {
    let dir = scratch("switch");
    let next = "format: 1\nseed: 1\nphysics:\n  space: free\nentities:\n  - name: gate\n    components:\n      Transform:\n        translation:\n          - 4.0\n          - 0.0\n          - 0.0\n";
    std::fs::write(dir.join("next.yaml"), next).unwrap();
    let mut engine = builder(config())
        .carry_resource::<Cover>()
        .project_root(&dir)
        .build()
        .expect("boots");
    engine.load_inline_scene(&empty_scene(&[])).unwrap();
    for thing in &pair() {
        spawn(&mut engine, thing);
    }
    settle(&mut engine);
    let thin = CoverConfig {
        radius: 0.3,
        ..config()
    };
    let cover_mut = engine.world_mut().resource_mut::<Cover>().unwrap();
    cover_mut.set_config(thin).unwrap();
    engine.advance_live();
    checked(&engine);

    engine
        .world_mut()
        .resource_mut::<SceneSwitch>()
        .unwrap()
        .request("next.yaml".to_string(), "gate".to_string(), Vec::new());
    for _ in 0..4 {
        engine.advance_live();
    }
    assert_eq!(cover(&engine).config(), &config(), "a fresh cover");
    assert!(cover(&engine).places().is_empty(), "the next scene is bare");
    let _ = std::fs::remove_dir_all(&dir);
}

// --- H5: thread counts ------------------------------------------------------------------------

#[test]
fn the_places_do_not_depend_on_the_thread_count() {
    let things = [
        floor(),
        wall("a", 0.0, 0.0),
        wall("b", 7.0, 5.0),
        wall("c", -9.0, -8.0),
        wall("d", 12.0, -12.0),
    ];
    let run = |threads| par::with_threads(threads, || checked(&built(config(), &[], &things)));
    assert_eq!(run(1), run(8));
}

// --- H7: layers -------------------------------------------------------------------------------

#[test]
fn only_the_configured_layers_offer_and_every_static_blocks() {
    const LAYERS: &[&str] = &["cover", "other"];
    let config = CoverConfig {
        layers: names(&["cover"]),
        ..config()
    };
    let mut a = wall("a", 0.0, 0.0);
    a.layer = Some("cover");
    // Opted in for queries only.
    let mut b = wall("b", 8.0, 6.0);
    b.layer = Some("other");
    b.query_layers = vec!["cover"];
    let mut c = thing("c", [0.0, 0.75, -0.7], [0.5, 0.75, 0.2]);
    c.layer = Some("other");
    let mut ground = floor();
    ground.layer = Some("other");

    let without = built(
        config.clone(),
        LAYERS,
        &[ground.clone(), a.clone(), b.clone()],
    );
    let without = checked(&without);
    let with = built(config, LAYERS, &[ground, a, b, c]);
    let with = named(&with);

    assert!(!with.is_empty());
    assert_eq!(sources(&with), ["a", "b"]);
    assert_ne!(with, without, "c blocks part of a's front");
}

// --- H8: reads --------------------------------------------------------------------------------

/// Separating axes, in `f64`, sharing nothing with the index or its clipping.
fn brute_meets(place: &Place, min: [f32; 3], max: [f32; 3]) -> bool {
    let min = min.map(|v| f64::from(v).clamp(-1e9, 1e9));
    let max = max.map(|v| f64::from(v).clamp(-1e9, 1e9));
    let a = place.a.map(f64::from);
    let b = place.b.map(f64::from);
    let heights: Vec<f64> = [a[1], b[1]]
        .into_iter()
        .chain(place.floor.iter().map(|p| f64::from(p[1])))
        .collect();
    if heights.iter().all(|&y| y < min[1]) || heights.iter().all(|&y| y > max[1]) {
        return false;
    }
    for i in [0, 2] {
        if a[i].max(b[i]) < min[i] || a[i].min(b[i]) > max[i] {
            return false;
        }
    }
    let side = |x: f64, z: f64| (b[0] - a[0]) * (z - a[2]) - (b[2] - a[2]) * (x - a[0]);
    let corners = [
        side(min[0], min[2]),
        side(min[0], max[2]),
        side(max[0], min[2]),
        side(max[0], max[2]),
    ];
    !(corners.iter().all(|&s| s > 0.0) || corners.iter().all(|&s| s < 0.0))
}

fn brute_spot(places: &[Place], point: [f32; 3], within: f32) -> Option<CoverSpot> {
    let mut best: Option<(f32, CoverSpot)> = None;
    for place in places {
        let [dx, dz] = [place.b[0] - place.a[0], place.b[2] - place.a[2]];
        let long = ludion_core::math::sqrt(dx * dx + dz * dz);
        // A place may be a single point.
        let along = if long > 0.0 {
            (((point[0] - place.a[0]) * dx + (point[2] - place.a[2]) * dz) / long).clamp(0.0, long)
        } else {
            0.0
        };
        let at = place.at(along);
        let d: [f32; 3] = std::array::from_fn(|i| point[i] - at[i]);
        let distance = ludion_core::math::sqrt(d[0] * d[0] + d[1] * d[1] + d[2] * d[2]);
        if distance <= within && best.is_none_or(|(nearest, _)| distance < nearest) {
            let spot = CoverSpot {
                place: place.id,
                along,
            };
            best = Some((distance, spot));
        }
    }
    best.map(|(_, spot)| spot)
}

fn range(rng: &mut DeterministicRng, low: f32, high: f32) -> f32 {
    low + (high - low) * rng.next_f32()
}

/// Walls about `(ox, oz)`: one 40 m long, one diagonal, two apart and one on a platform.
fn read_scene(ox: f32, oz: f32) -> Vec<Thing> {
    let at = |x: f32, y: f32, z: f32| [ox + x, y, oz + z];
    let mut diagonal = thing("diagonal", at(-9.0, 0.75, 8.0), [4.0, 0.75, 0.25]);
    diagonal.yaw = 45.0;
    vec![
        thing("floor", at(0.0, -0.5, 0.0), [40.0, 0.5, 40.0]),
        thing("long", at(0.0, 0.75, 0.0), [20.0, 0.75, 0.25]),
        diagonal,
        thing("near", at(8.0, 0.75, -9.0), [1.5, 0.75, 0.25]),
        thing("far", at(30.0, 0.75, 30.0), [1.5, 0.75, 0.25]),
        thing("platform", at(-20.0, 1.0, -20.0), [6.0, 1.0, 6.0]),
        thing("raised", at(-20.0, 2.75, -20.0), [2.0, 0.75, 0.25]),
    ]
}

fn check_reads(ox: f32, oz: f32) {
    let engine = built(config(), &[], &read_scene(ox, oz));
    let cover = cover(&engine);
    let places = cover.places();
    assert!(
        places.iter().any(|p| (p.a[0] - p.b[0]).abs() > 30.0),
        "long"
    );
    assert!(places.iter().any(|p| p.a[1] > 1.5), "raised");
    assert!(places.iter().any(|p| p.a[0] != p.b[0] && p.a[2] != p.b[2]));

    let mut rng = DeterministicRng::new(7);
    let centre = |rng: &mut DeterministicRng| {
        let place = &places[(rng.next_f32() * places.len() as f32) as usize % places.len()];
        let at = place.at(range(rng, 0.0, 45.0));
        std::array::from_fn::<f32, 3, _>(|i| at[i] + range(rng, -2.0, 2.0))
    };
    let mut boxes: Vec<([f32; 3], [f32; 3])> = Vec::new();
    for case in 0..600 {
        let at = if case % 3 == 0 {
            [
                ox + range(&mut rng, -45.0, 45.0),
                range(&mut rng, -2.0, 5.0),
                oz + range(&mut rng, -45.0, 45.0),
            ]
        } else {
            centre(&mut rng)
        };
        let reach = [0.01, 0.5, 3.0, 25.0][case % 4];
        let half: [f32; 3] = std::array::from_fn(|_| range(&mut rng, 0.0, reach));
        boxes.push((
            std::array::from_fn(|i| at[i] - half[i]),
            std::array::from_fn(|i| at[i] + half[i]),
        ));
    }
    let inf = f32::INFINITY;
    boxes.extend([
        ([-inf; 3], [inf; 3]),
        ([ox - 1.0, -inf, -inf], [ox + 1.0, inf, inf]),
        (
            [ox - 50_000.0, -5.0, oz - 50_000.0],
            [ox + 50_000.0, 5.0, oz + 50_000.0],
        ),
        ([ox - 50.0, 10.0, oz - 50.0], [ox + 50.0, 20.0, oz + 50.0]),
        ([ox - 50.0, -20.0, oz - 50.0], [ox + 50.0, -10.0, oz + 50.0]),
    ]);
    let mut found = 0;
    for &(min, max) in &boxes {
        let got: Vec<u64> = cover.places_in(min, max).iter().map(|p| p.id).collect();
        let want: Vec<u64> = places
            .iter()
            .filter(|p| brute_meets(p, min, max))
            .map(|p| p.id)
            .collect();
        assert_eq!(got, want, "box {min:?} {max:?}");
        found += got.len();
    }
    assert!(found > 100, "the boxes find places: {found}");
    assert_eq!(cover.places_in([-inf; 3], [inf; 3]).len(), places.len());
    for i in 0..3 {
        let mut min = [-inf; 3];
        min[i] = f32::NAN;
        assert!(cover.places_in(min, [inf; 3]).is_empty());
        let mut min = [ox - 50.0, -5.0, oz - 50.0];
        let mut max = [ox + 50.0, 5.0, oz + 50.0];
        std::mem::swap(&mut min[i], &mut max[i]);
        assert!(cover.places_in(min, max).is_empty(), "inverted on {i}");
    }

    let mut spots = 0;
    for case in 0..600 {
        let point = centre(&mut rng);
        let within = [0.0, 0.05, 0.5, 3.0, 100.0, inf][case % 6];
        let got = cover.spot_at(point, within);
        assert_eq!(got, brute_spot(places, point, within), "{point:?} {within}");
        spots += usize::from(got.is_some());
    }
    assert!(spots > 100, "the points find spots: {spots}");
    // Standing exactly on a place, where several may be as near.
    for place in places {
        for point in [place.a, place.b] {
            assert_eq!(cover.spot_at(point, 0.0), brute_spot(places, point, 0.0));
        }
    }
    let here = places[0].a;
    assert_eq!(cover.spot_at(here, -1.0), None);
    assert_eq!(cover.spot_at(here, f32::NAN), None);
    assert_eq!(cover.spot_at([f32::NAN, 0.0, 0.0], inf), None);
    assert_eq!(cover.spot_at([inf, 0.0, 0.0], inf), None);

    for place in places {
        assert_eq!(cover.place(place.id), Some(place));
        let spot = CoverSpot {
            place: place.id,
            along: 0.3,
        };
        assert_eq!(cover.position(spot), Some(place.at(0.3)));
    }
    let unknown = places.iter().map(|p| p.id).max().unwrap().wrapping_add(1);
    assert!(places.iter().all(|p| p.id != unknown));
    assert_eq!(cover.place(unknown), None);
    let gone = CoverSpot {
        place: unknown,
        along: 0.0,
    };
    assert_eq!(cover.position(gone), None);
}

#[test]
fn the_reads_match_a_scan() {
    check_reads(0.0, 0.0);
    check_reads(50_000.0, 50_000.0);
}

// --- H9: diagnostics --------------------------------------------------------------------------

#[test]
fn a_bad_config_names_its_field() {
    type Edit = fn(&mut CoverConfig);
    let cases: [(&str, Edit); 36] = [
        ("/radius", |c| c.radius = -1.0),
        ("/height", |c| c.height = -1.0),
        ("/min_width", |c| c.min_width = 0.0),
        ("/step_height", |c| c.step_height = 0.0),
        ("/min_opening", |c| c.min_opening = 0.0),
        ("/depth", |c| c.depth = 0.0),
        ("/station_spacing", |c| c.station_spacing = f32::NAN),
        ("/floor_gap", |c| c.floor_gap = -1.0),
        ("/join_gap", |c| c.join_gap = -1.0),
        ("/join_offset", |c| c.join_offset = -1.0),
        ("/level_tolerance", |c| c.level_tolerance = -1.0),
        ("/lean_reach", |c| c.lean_reach = -1.0),
        ("/over_height", |c| c.over_height = -1.0),
        ("/sight_height", |c| c.sight_height = 0.0),
        ("/sight_height", |c| c.sight_height = c.height + 0.1),
        ("/vault_height", |c| c.vault_height = -1.0),
        ("/vault_depth", |c| c.vault_depth = -1.0),
        ("/vault_drop", |c| c.vault_drop = -1.0),
        ("/rest_speed", |c| c.rest_speed = 0.0),
        ("/rest_speed", |c| c.rest_speed = f32::INFINITY),
        ("/rest_ticks", |c| c.rest_ticks = 0),
        ("/rest_ticks", |c| c.rest_ticks = 65_536),
        ("/spot_spacing", |c| c.spot_spacing = 0.0),
        ("/spot_spacing", |c| c.spot_spacing = f32::NAN),
        ("/hold_drift", |c| c.hold_drift = -1.0),
        ("/hold_drift", |c| c.hold_drift = f32::INFINITY),
        ("/max_face_tilt_deg", |c| c.max_face_tilt_deg = 90.0),
        ("/max_slope_deg", |c| c.max_slope_deg = 90.0),
        ("/join_angle_deg", |c| c.join_angle_deg = -1.0),
        ("/height", |c| c.height = 0.5),
        ("/levels", |c| c.levels.clear()),
        ("/levels", |c| c.levels[1].name = c.levels[0].name.clone()),
        ("/levels", |c| {
            c.levels = vec![CoverLevel {
                name: "one".into(),
                height: -1.0,
            }];
        }),
        ("/layers", |c| c.layers = names(&[])),
        ("/layers/1", |c| c.layers = names(&["default", ""])),
        ("/layers/1", |c| c.layers = names(&["default", "default"])),
    ];
    for (path, edit) in cases {
        let mut config = config();
        edit(&mut config);
        let Err(fault) = Engine::builder().cover(config).build() else {
            panic!("{path} was accepted");
        };
        assert_eq!(fault.code, code::COVER_CONFIG_INVALID, "{path}");
        assert_eq!(fault.path.as_deref(), Some(path), "{}", fault.message);
    }
}

/// The `log`-channel lines a live session emits over `ticks` ticks.
pub(crate) fn log_lines(mut engine: Engine, ticks: u64) -> Vec<LogEvent> {
    engine
        .execute(Command::SimPause)
        .expect("the engine pauses");
    let (intake, intake_rx) = unbounded();
    let (shutdown, shutdown_rx) = shutdown_channel();
    let (frames, _frames_rx) = bounded::<Egress>(1);
    let (events, events_rx) = unbounded::<Egress>();
    let handle = std::thread::spawn(move || {
        run_live(
            engine,
            intake_rx,
            shutdown_rx,
            Some(EgressChannels { frames, events }),
        )
    });
    let send = |command: Command| {
        let (stamped, reply) = StampedCommand::new(command);
        intake.send(stamped).unwrap();
        reply
            .recv_timeout(Duration::from_secs(5))
            .expect("the sim thread replies")
            .expect("the command succeeds");
    };
    send(Command::StreamSubscribe(StreamSubscribeParams {
        channel: Channel::Log,
        mode: SubscribeMode::LatestWins { max_fps: None },
        format: FrameFormat::Qoi,
    }));
    send(Command::SimStep(SimStepParams { ticks, hash: false }));
    let mut lines = Vec::new();
    let mut wait = Duration::from_secs(5);
    while let Ok(Egress::Event(event)) = events_rx.recv_timeout(wait) {
        if let Event::Log(log) = event.message.event {
            lines.push(log);
        }
        wait = Duration::from_millis(300);
    }
    shutdown.signal();
    let _ = handle.join();
    lines
}

/// The code, path and message of every cover diagnostic a session logs.
fn cover_lines(engine: Engine) -> Vec<(String, String, String)> {
    log_lines(engine, 10)
        .into_iter()
        .filter_map(|line| line.diagnostic)
        .filter(|d| d.code.as_str().starts_with("L415"))
        .map(|d| {
            (
                d.code.as_str().to_owned(),
                d.path.clone().unwrap_or_default(),
                format!("{} | {}", d.message, d.help.clone().unwrap_or_default()),
            )
        })
        .collect()
}

/// Adds a static every third tick, so the cover is rebuilt several times.
fn grow(world: &mut ludion_ecs::World, ctx: &SystemCtx) {
    let frame = ctx.frame.as_u64();
    if frame == 0 || !frame.is_multiple_of(3) {
        return;
    }
    let id = world.spawn();
    world.insert(id, Name(format!("grown{frame}"))).unwrap();
    let at = Transform {
        translation: [frame as f32 * 2.0 - 12.0, 0.75, 10.0],
        ..Transform::default()
    };
    world.insert(id, at).unwrap();
    let collider = Collider {
        shape: Shape::Box {
            half_extents: [0.5, 0.75, 0.25],
        },
        body: Body::new_static(),
        layer: None,
        sensor: false,
    };
    world.insert(id, collider).unwrap();
}

fn growing(config: CoverConfig, layers: &[&str], things: &[Thing]) -> Engine {
    let mut engine = builder(config).system("grow", grow).build().expect("boots");
    engine.load_inline_scene(&empty_scene(layers)).unwrap();
    for thing in things {
        spawn(&mut engine, thing);
    }
    engine
}

#[test]
fn an_unknown_layer_is_reported_once_and_the_others_still_work() {
    let config = CoverConfig {
        layers: names(&["covr", "default"]),
        ..config()
    };
    let things = [floor(), wall("a", 0.0, 0.0)];
    let mut engine = growing(config.clone(), &["cover"], &things);
    for _ in 0..10 {
        engine.advance_live();
    }
    assert!(cover(&engine).rebuilds() > 2);
    checked(&engine);

    let lines = cover_lines(growing(config, &["cover"], &things));
    assert_eq!(lines.len(), 1, "{lines:?}");
    let (found, path, text) = &lines[0];
    assert_eq!((found.as_str(), path.as_str()), ("L4151", "/layers/0"));
    assert!(text.contains("covr") && text.contains("cover"), "{text}");
}

#[test]
fn a_layer_with_no_side_is_reported_once() {
    let config = CoverConfig {
        layers: names(&["default", "empty", "flat", "flats"]),
        ..config()
    };
    let mut kerb = thing("kerb", [8.0, 0.1, 0.0], [2.0, 0.1, 0.25]);
    kerb.layer = Some("flat");
    let mut things = vec![floor(), wall("a", 0.0, 0.0), kerb];
    for (name, x) in [("kerb2", 12.0), ("kerb3", 16.0)] {
        let mut kerb = thing(name, [x, 0.1, 0.0], [1.0, 0.1, 0.25]);
        kerb.layer = Some("flats");
        things.push(kerb);
    }
    let layers = ["empty", "flat", "flats"];
    let lines = cover_lines(growing(config, &layers, &things));
    assert_eq!(lines.len(), 3, "{lines:?}");
    let (found, path, text) = &lines[0];
    assert_eq!((found.as_str(), path.as_str()), ("L4152", "/layers/1"));
    assert!(text.starts_with("no static body is on"), "{text}");
    let (found, path, text) = &lines[1];
    assert_eq!((found.as_str(), path.as_str()), ("L4152", "/layers/2"));
    assert!(text.starts_with("1 static body is on"), "{text}");
    assert!(text.contains("and has no side"), "{text}");
    let (found, path, text) = &lines[2];
    assert_eq!((found.as_str(), path.as_str()), ("L4152", "/layers/3"));
    assert!(text.starts_with("2 static bodies are on"), "{text}");
    assert!(text.contains("and none has a side"), "{text}");
}

#[test]
fn a_correct_scene_reports_nothing() {
    let lines = cover_lines(growing(config(), &[], &[floor(), wall("a", 0.0, 0.0)]));
    assert_eq!(lines, []);
}

// --- what a tick costs, over 500 props ------------------------------------------------------

#[test]
#[ignore = "benchmark: run explicitly in release with --ignored --nocapture"]
#[allow(clippy::disallowed_methods)]
fn cover_tick_with_500_props() {
    const SAMPLES: usize = 50;
    let mut things = vec![thing("floor", [0.0, -0.5, 0.0], [60.0, 0.5, 60.0])];
    things.extend((0..500).map(|i| {
        let at = [
            -48.0 + 4.0 * (i % 25) as f32,
            0.75,
            -47.5 + 5.0 * (i / 25) as f32,
        ];
        thing("prop", at, [1.0, 0.75, 0.5])
    }));
    let mut engine = built(config(), &[], &things);
    let prop = entity(&engine, "prop");
    let ctx = SystemCtx::new(FrameIndex::new(0), TickRate::DEFAULT);
    let median = |mut samples: Vec<Duration>| {
        samples.sort_unstable();
        samples[samples.len() / 2].as_secs_f64() * 1_000.0
    };
    let tick = |engine: &mut Engine| {
        let start = std::time::Instant::now();
        cover_update(engine.world_mut(), &ctx);
        start.elapsed()
    };
    let idle = median((0..SAMPLES).map(|_| tick(&mut engine)).collect());
    let rebuilds = cover(&engine).rebuilds();
    let moved = median(
        (0..SAMPLES)
            .map(|step| {
                let by = if step.is_multiple_of(2) { 1.0 } else { -1.0 };
                engine
                    .world_mut()
                    .get_mut::<Transform>(prop)
                    .unwrap()
                    .unwrap()
                    .translation[0] += by;
                // Physics takes the move in at the end of this tick; cover reads it below.
                engine.advance_live();
                tick(&mut engine)
            })
            .collect(),
    );
    assert!(cover(&engine).rebuilds() > rebuilds);
    println!("cover_update over 500 props: idle {idle:.3} ms, one prop moved {moved:.3} ms");

    // The same with fifty kinematic crates at rest between the props.
    things.extend((0..50).map(|i| {
        let at = [
            -46.0 + 4.0 * (i % 25) as f32,
            0.75,
            -45.0 + 5.0 * (i / 25) as f32,
        ];
        let mut crate_ = thing("mover", at, [0.5, 0.75, 0.5]);
        crate_.body = Body::new_kinematic();
        crate_
    }));
    let mut engine = built(config(), &[], &things);
    for _ in 0..40 {
        engine.advance_live();
    }
    let settled = engine
        .world()
        .entities()
        .filter_map(|e| engine.world().get::<CoverRest>(e).unwrap())
        .filter(|rest| rest.settled)
        .count();
    assert_eq!(settled, 50);
    let rebuilds = cover(&engine).rebuilds();
    let idle = median((0..SAMPLES).map(|_| tick(&mut engine)).collect());
    assert_eq!(cover(&engine).rebuilds(), rebuilds, "idle");
    println!("cover_update over 500 props and 50 resting movers: idle {idle:.3} ms");
}
