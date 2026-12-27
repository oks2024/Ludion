//! No command holds a number above its field's `f32`: held as infinity, it would fail every later
//! snapshot of the session.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use ludion_core::diagnostics::Diagnostic;
use ludion_core::ids::EntityId;
use ludion_engine::{Engine, EngineBuilder, replay_hashes_with};
use ludion_protocol::command::{
    ComponentSetParams, EntitySpawnParams, MapSpawnParams, PrefabSpawnParams, SimStepParams,
};
use ludion_protocol::replay::{ReplayReader, ReplayRecord, ReplayWriter};
use ludion_protocol::{Command, ResponseBody};
use ludion_testkit::ScratchDir;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// A game component whose schema does not say its number is an `f32`.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
struct Wide {
    #[schemars(with = "f64")]
    speed: f32,
}

const SCENE: &str = "format: 1\nseed: 3\nentities:\n  - name: camera\n    components:\n      \
                     Transform: {}\n";
const PREFAB: &str = "format: 1\nkind: prefab\nname: crate\nentities:\n  - name: base\n    \
                      components:\n      Transform: {}\n";
const MAP: &str = "format: 1\nkind: map\nname: room\nkit: room.kit.yaml\ncell_size: 2.0\norigin:\n  \
                   - 0.0\n  - 0.0\nrows:\n  - \".\"\n";
const KIT: &str = "format: 1\nkind: map-kit\nname: k\ntiles:\n  \".\":\n    - name: floor\n      \
                   shape: cube\n";

fn root(tag: &str) -> ScratchDir {
    let dir = ScratchDir::new(&format!("command-numbers-{tag}"));
    std::fs::write(dir.join("crate.prefab.yaml"), PREFAB).unwrap();
    std::fs::write(dir.join("room.map.yaml"), MAP).unwrap();
    std::fs::write(dir.join("room.kit.yaml"), KIT).unwrap();
    dir
}

fn game(root: &Path) -> EngineBuilder {
    Engine::builder()
        .project_root(root)
        .components(|registry| registry.register::<Wide>("Wide"))
}

fn booted(root: &Path) -> Engine {
    let mut engine = game(root).build().expect("boots");
    engine.load_inline_scene(SCENE).unwrap();
    engine.advance_live();
    engine
}

fn camera(engine: &Engine) -> EntityId {
    engine.world().entities().next().expect("the camera")
}

fn set(engine: &Engine, component: &str, value: Value) -> Command {
    Command::ComponentSet(ComponentSetParams {
        entity: camera(engine),
        component: component.to_owned(),
        value,
    })
}

fn spawn(component: &str, value: Value) -> Command {
    Command::EntitySpawn(EntitySpawnParams {
        name: None,
        components: BTreeMap::from([(component.to_owned(), value)]),
        presentation: false,
    })
}

fn snapshot(engine: &mut Engine) -> Result<(), Diagnostic> {
    engine.execute(Command::EngineSnapshot).map(|_| ())
}

/// `command` is `L1014` at `path`, changes nothing, and the session still snapshots.
#[track_caller]
fn assert_refused(engine: &mut Engine, command: Command, path: &str) {
    let hash = engine.world_hash().unwrap();
    let refused = match engine.execute(command) {
        Err(refused) => refused,
        Ok(_) => {
            let after = snapshot(engine).map_err(|error| error.code.to_string());
            panic!("accepted; engine.snapshot then answers {after:?}");
        }
    };
    assert_eq!(refused.code.as_str(), "L1014", "{refused:?}");
    assert_eq!(refused.path.as_deref(), Some(path), "{refused:?}");
    assert_eq!(engine.world_hash().unwrap(), hash);
    snapshot(engine).unwrap();
    // The allocator did not move: the next spawn takes the id a fresh session gives.
    let next = engine.execute(spawn("Transform", json!({}))).unwrap().body;
    let ResponseBody::Spawned { entity } = next else {
        panic!("{next:?}");
    };
    assert_eq!((entity.index(), entity.generation()), (1, 0));
}

fn scale(number: f64) -> Value {
    json!({ "scale": [1.0, 1.0, number] })
}

#[test]
fn a_built_in_component_refuses_such_a_number() {
    let dir = root("built-in");
    let mut engine = booted(&dir);
    let command = set(&engine, "Transform", scale(1e308));
    assert_refused(&mut engine, command, "/scale/2");
    let mut engine = booted(&dir);
    assert_refused(&mut engine, spawn("Transform", scale(1e39)), "/scale/2");
}

#[test]
fn component_set_refuses_a_number_a_game_schema_hides() {
    let dir = root("set");
    let mut engine = booted(&dir);
    let command = set(&engine, "Wide", json!({ "speed": 1e39 }));
    assert_refused(&mut engine, command, "/speed");
}

#[test]
fn entity_spawn_refuses_a_number_a_game_schema_hides() {
    let dir = root("spawn");
    let mut engine = booted(&dir);
    assert_refused(
        &mut engine,
        spawn("Wide", json!({ "speed": -1e39 })),
        "/speed",
    );
}

#[test]
fn prefab_spawn_refuses_a_placement_that_is_not_finite() {
    let dir = root("prefab");
    for (field, path) in [
        ("translation", "/params/transform/translation/0"),
        ("rotation", "/params/transform/rotation/0"),
        ("scale", "/params/transform/scale/0"),
    ] {
        // As the wire reads it: serde narrows the number to infinity.
        let mut transform = json!({
            "translation": [0.0, 0.0, 0.0],
            "rotation": [0.0, 0.0, 0.0],
            "scale": [1.0, 1.0, 1.0],
        });
        transform[field][0] = json!(1e39);
        let params: PrefabSpawnParams = serde_json::from_value(json!({
            "path": "crate.prefab.yaml",
            "transform": transform,
        }))
        .unwrap();
        let mut engine = booted(&dir);
        assert_refused(&mut engine, Command::PrefabSpawn(params), path);
    }
}

#[test]
fn map_spawn_refuses_a_placement_that_is_not_finite() {
    let dir = root("map");
    let params: MapSpawnParams = serde_json::from_value(json!({
        "map": "room.map.yaml",
        "placement": {
            "translation": [0.0, 1e39, 0.0],
            "rotation": [0.0, 0.0, 0.0],
            "scale": [1.0, 1.0, 1.0],
        },
    }))
    .unwrap();
    let mut engine = booted(&dir);
    let command = Command::MapSpawn(params);
    assert_refused(&mut engine, command, "/params/placement/translation/1");
}

#[test]
fn a_scene_refuses_such_a_number_in_a_component_and_in_an_override() {
    let dir = root("scene");
    let component = "format: 1\nseed: 3\nentities:\n  - name: a\n    components:\n      \
                     Transform:\n        scale:\n          - 1.0\n          - 1.0\n          \
                     - 1.0e39\n";
    let overridden = "format: 1\nseed: 3\nentities:\n  - name: a\n    prefab: \
                      crate.prefab.yaml\n    overrides:\n      base:\n        Transform:\n        \
                      \x20 scale:\n            - 1.0\n            - 1.0\n            - 1.0e39\n";
    for scene in [component, overridden] {
        let mut engine = booted(&dir);
        let refused = engine.load_inline_scene(scene).unwrap_err();
        assert!(format!("{refused:?}").contains("L1014"), "{refused:?}");
        snapshot(&mut engine).unwrap();
    }
}

#[test]
fn a_number_that_fits_its_field_is_accepted() {
    let dir = root("fits");
    let mut engine = booted(&dir);
    for number in [f64::from(f32::MAX), 1e-45] {
        let command = set(&engine, "Wide", json!({ "speed": number }));
        engine.execute(command).unwrap();
        engine
            .execute(spawn("Wide", json!({ "speed": number })))
            .unwrap();
        let command = set(&engine, "Transform", scale(number));
        engine.execute(command).unwrap();
    }
    let value = json!({ "max": 1e300, "value": 1e300 });
    let command = set(&engine, "UiValue", value.clone());
    engine.execute(command).unwrap();
    engine.execute(spawn("UiValue", value)).unwrap();
    let params: PrefabSpawnParams = serde_json::from_value(json!({
        "path": "crate.prefab.yaml",
        "transform": {
            "translation": [f32::MAX, 0.0, 0.0],
            "rotation": [0.0, 0.0, 0.0],
            "scale": [1e-45, 1.0, 1.0],
        },
    }))
    .unwrap();
    engine.execute(Command::PrefabSpawn(params)).unwrap();
    snapshot(&mut engine).unwrap();
}

#[derive(Clone, Default)]
struct SharedSink(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for SharedSink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// A recording made before such a number was refused replays as it did.
#[test]
fn a_recording_that_holds_such_a_number_replays() {
    let dir = root("replay");
    let sink = SharedSink::default();
    let mut engine = game(dir.path()).build().expect("boots");
    engine.load_inline_scene(SCENE).unwrap();
    engine.set_recording(sink.clone()).unwrap();
    let command = set(&engine, "Wide", json!({ "speed": 1.0 }));
    engine.execute(command).unwrap();
    let step = SimStepParams {
        ticks: 3,
        hash: false,
    };
    engine.execute(Command::SimStep(step)).unwrap();
    engine.stop_recording().unwrap();

    // The live command refuses the number now, so it is written into the record by hand.
    let recorded = sink.0.lock().unwrap().clone();
    let reader = ReplayReader::new(&recorded).unwrap();
    let mut writer = ReplayWriter::new(Vec::new(), reader.header()).unwrap();
    let mut widened = 0;
    for mut record in reader.records().unwrap() {
        if let ReplayRecord::Command {
            command: Command::ComponentSet(params),
            ..
        } = &mut record
        {
            params.value = json!({ "speed": 1e39 });
            widened += 1;
        }
        writer.write_record(&record).unwrap();
    }
    assert_eq!(widened, 1);
    let bytes = writer.into_inner().unwrap();

    let replay = || replay_hashes_with(game(dir.path()), &bytes, dir.path()).unwrap();
    let first = replay();
    println!("{first:?}");
    assert_eq!(first, replay());
    assert_eq!(first.last().unwrap().0.as_u64(), 3);
}
