//! A number that does not fit its field's `f32` is refused before a restore replaces the world:
//! held as infinity, it would fail every later snapshot of the session.

use ludion_core::codes::code;
use ludion_ecs::World;
use ludion_engine::diagnostics::Diagnostics;
use ludion_engine::{CheckpointConfig, Checkpoints, Engine, RestoreOutcome, RunSave, Transform};
use ludion_protocol::command::EngineRestoreParams;
use ludion_protocol::{Command, ResponseBody};
use ludion_testkit::ScratchDir;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;

const SCENE: &str = "\
format: 1
seed: 3
physics:
  space: free
entities:
  - name: box
    components:
      Transform: {}
      Collider:
        shape:
          box:
            half_extents:
              - 0.5
              - 0.5
              - 0.5
  - name: ghost
    presentation: true
    components:
      Transform: {}
";

fn booted() -> Engine {
    let mut engine = Engine::new();
    engine.load_inline_scene(SCENE).unwrap();
    engine
}

fn snapshot(engine: &mut Engine) -> Value {
    match engine.execute(Command::EngineSnapshot).unwrap().body {
        ResponseBody::Snapshot { snapshot } => snapshot,
        other => panic!("{other:?}"),
    }
}

/// A fresh snapshot with the number at `pointer` replaced.
fn edited(pointer: &str, number: Value) -> Value {
    let mut document = snapshot(&mut booted());
    *document.pointer_mut(pointer).expect(pointer) = number;
    document
}

fn restore(
    engine: &mut Engine,
    document: Value,
) -> Result<(), ludion_core::diagnostics::Diagnostic> {
    engine
        .execute(Command::EngineRestore(EngineRestoreParams {
            snapshot: document,
        }))
        .map(|_| ())
}

#[track_caller]
fn assert_refused(pointer: &str, number: f64, component: &str) {
    let document = edited(pointer, json!(number));
    let mut engine = booted();
    engine.advance_live();
    let (frame, hash) = (engine.frame(), engine.world_hash().unwrap());
    let refused = restore(&mut engine, document).unwrap_err();
    assert_eq!(refused.code.as_str(), "L1014", "{refused:?}");
    assert!(refused.message.contains(component), "{refused:?}");
    assert_eq!(refused.path.as_deref(), Some(pointer));
    assert_eq!(
        (engine.frame(), engine.world_hash().unwrap()),
        (frame, hash)
    );
    snapshot(&mut engine);
}

const SCALE: &str = "/entities/0/components/Transform/scale/2";

#[test]
fn a_number_above_the_f32_range_refuses_the_restore() {
    assert_refused(SCALE, 1e308, "Transform");
    assert_refused(SCALE, -1e308, "Transform");
    assert_refused(
        "/presentation/0/components/Transform/translation/0",
        1e39,
        "Transform",
    );
}

#[test]
fn a_number_above_the_f32_range_inside_a_union_refuses_the_restore() {
    assert_refused(
        "/entities/0/components/Collider/shape/box/half_extents/1",
        1e308,
        "Collider",
    );
}

#[test]
fn numbers_that_fit_their_field_restore() {
    for number in [f64::from(f32::MAX), f64::from(f32::MIN), 1e-45, 1e-320] {
        let mut engine = booted();
        restore(&mut engine, edited(SCALE, json!(number))).unwrap();
        snapshot(&mut engine);
    }
}

#[test]
fn a_value_that_fails_its_schema_in_another_way_is_still_kept() {
    let mut document = snapshot(&mut booted());
    document["entities"][0]["components"]["Transform"]["unknown"] = json!(1e308);
    let mut engine = booted();
    restore(&mut engine, document).unwrap();
    let world: &World = engine.world();
    let kept = world
        .entities()
        .find(|&id| matches!(world.get::<Transform>(id), Ok(Some(_))));
    assert!(kept.is_some());
    let diagnostics = engine.world().resource::<Diagnostics>().unwrap();
    assert_eq!(
        diagnostics.reported(code::SCENE_COMPONENT_MISMATCH).count(),
        1
    );
    snapshot(&mut engine);
}

fn residue_of(rotation: Value, scale: Value) -> Value {
    let mut document = snapshot(&mut booted());
    document["residue"] = json!([{ "scene": "a.yaml", "records": [{
        "name": "box",
        "bag": [["Transform", {
            "translation": [0, 0, 0], "rotation": rotation, "scale": scale,
        }]],
    }] }]);
    document
}

#[test]
fn a_residue_component_with_such_a_number_refuses_the_restore() {
    let document = residue_of(json!([0, 0, 0]), json!([1, 1, 1e308]));
    let mut engine = booted();
    let hash = engine.world_hash().unwrap();
    let refused = restore(&mut engine, document).unwrap_err();
    assert_eq!(refused.code.as_str(), "L1014", "{refused:?}");
    assert_eq!(
        refused.path.as_deref(),
        Some("/residue/0/records/0/bag/0/1/scale/2")
    );
    assert_eq!(engine.world_hash().unwrap(), hash);
}

#[test]
fn a_residue_that_fits_restores() {
    let document = residue_of(json!([0, 0, 0]), json!([1, 1, f64::from(f32::MAX)]));
    let mut engine = booted();
    restore(&mut engine, document).unwrap();
    snapshot(&mut engine);
}

// ───────────────────────────── saves from a build with no body checksum ────────────────────────

#[derive(Default, Clone, Serialize, Deserialize, JsonSchema)]
struct Save {}

fn saving(dir: &Path) -> Engine {
    let mut engine = Engine::builder()
        .project_root(dir)
        .profile::<Save>()
        .persist_profile()
        .run_save()
        .checkpoints(CheckpointConfig { max_slots: 2 })
        .build()
        .unwrap();
    engine.load_inline_scene(SCENE).unwrap();
    engine
}

fn too_wide(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            for (key, value) in fields {
                if key == "scale" {
                    value[2] = json!(1e308);
                } else {
                    too_wide(value);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(too_wide),
        _ => {}
    }
}

/// The file as a build with no body checksum would have written it, holding the number.
fn spoil(path: &Path) -> String {
    let text = std::fs::read_to_string(path).unwrap();
    let mut file: Value = serde_json::from_str(&text).unwrap();
    file.as_object_mut().unwrap().remove("body_hash");
    too_wide(&mut file);
    let text = file.to_string();
    assert!(text.contains("e+308"), "{text}");
    std::fs::write(path, &text).unwrap();
    text
}

/// The refused file is still on disk as it was, under its name or a backup's.
#[track_caller]
fn assert_kept(path: &Path, text: &str) {
    let folder = path.parent().unwrap();
    let kept: Vec<String> = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|file| std::fs::read_to_string(file).is_ok_and(|held| held == text))
        .map(|file| file.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    println!("kept as {kept:?}");
    assert!(!kept.is_empty());
}

#[test]
fn a_run_holding_such_a_number_is_refused_and_kept() {
    let dir = ScratchDir::new("restore-numbers-run");
    let mut first = saving(&dir);
    first
        .world_mut()
        .resource_mut::<RunSave>()
        .unwrap()
        .suspend();
    first.advance_live();
    drop(first);
    let file = dir.join("save/suspend.json");
    let text = spoil(&file);

    let mut engine = saving(&dir);
    engine
        .world_mut()
        .resource_mut::<RunSave>()
        .unwrap()
        .resume();
    engine.advance_live();
    let error = engine.run_save_error().expect("refused");
    println!("run: {} {}", error.code, error.message);
    assert_eq!(engine.frame().as_u64(), 1, "the world was not replaced");
    snapshot(&mut engine);
    assert_kept(&file, &text);
}

#[test]
fn a_checkpoint_file_holding_such_a_number_is_refused_and_kept() {
    for (file, named) in [
        ("save/checkpoint.json", false),
        ("save/checkpoints/one.json", true),
    ] {
        let dir = ScratchDir::new("restore-numbers-checkpoint");
        let mut first = saving(&dir);
        let checkpoints = first.world_mut().resource_mut::<Checkpoints>().unwrap();
        checkpoints.capture("a");
        checkpoints.persist("a");
        checkpoints.persist_file("one", "one");
        first.advance_live();
        drop(first);
        let path = dir.join(file);
        let text = spoil(&path);

        let mut engine = saving(&dir);
        let checkpoints = engine.world_mut().resource_mut::<Checkpoints>().unwrap();
        if named {
            checkpoints.load_file("one");
        } else {
            checkpoints.load_disk();
        }
        engine.advance_live();
        let outcome = engine
            .world()
            .resource::<Checkpoints>()
            .unwrap()
            .last_restore();
        println!("{file}: {outcome:?}");
        assert!(matches!(outcome, Some(RestoreOutcome::Refused { .. })));
        snapshot(&mut engine);
        assert_kept(&path, &text);
    }
}
