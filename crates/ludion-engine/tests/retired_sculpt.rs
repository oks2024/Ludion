//! The engine no longer builds sculpts: every way a file can still put one in the world is
//! refused with `L1248` and the way out, never a shape mismatch or an empty mesh.

use ludion_core::diagnostics::Diagnostic;
use ludion_engine::{Engine, ModelSheetRequest, RestoreEntry, render_model_sheet};
use ludion_protocol::Command;
use ludion_protocol::ResponseBody;
use ludion_protocol::command::{
    AssetReloadParams, ComponentSetParams, EngineRestoreParams, SceneLoadParams,
};
use ludion_testkit::ScratchDir;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;

const MESSAGE: &str =
    "`Mesh.shape: { sculpt: … }` was removed: the engine no longer builds sculpts";
const HELP: &str = "export or generate the model as a `kind: mesh` document and write \
                    `{ asset: <path>.mesh.yaml }`";

const NAMED: &str = "\
format: 1
name: hub
entities:
  - name: a
    components:
      Mesh:
        shape:
          sculpt: ball.sculpt.yaml
";

const CUBE: &str = "\
format: 1
name: hub
entities:
  - name: a
    components:
      Mesh:
        shape: cube
";

const DOCUMENT: &str = "format: 1\nkind: sculpt\nresolution: 16\ntriangles: 600\n";

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
struct Weapon {}

fn assert_retired(diagnostics: &[Diagnostic], pointer: &str) {
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    assert_eq!(diagnostics[0].code.as_str(), "L1248", "{diagnostics:?}");
    assert_eq!(diagnostics[0].message, MESSAGE);
    assert_eq!(diagnostics[0].path.as_deref(), Some(pointer));
    assert_eq!(diagnostics[0].help.as_deref(), Some(HELP));
}

fn boot(dir: &Path) -> Engine {
    Engine::builder().project_root(dir).build().expect("boots")
}

fn snapshot_of(engine: &mut Engine) -> Value {
    match engine.execute(Command::EngineSnapshot).unwrap().body {
        ResponseBody::Snapshot { snapshot } => snapshot,
        other => panic!("expected a snapshot, got {other:?}"),
    }
}

#[test]
fn a_scene_naming_a_sculpt_is_refused() {
    let errors = ludion_scene::check(NAMED, &ludion_engine::builtin_registry())
        .expect_err("the spelling is retired");
    assert_retired(&errors, "/entities/0/components/Mesh/shape/sculpt");
}

#[test]
fn a_prefab_naming_a_sculpt_is_refused() {
    let prefab = NAMED.replace("format: 1\n", "format: 1\nkind: prefab\n");
    let errors = ludion_scene::check_prefab(&prefab, &ludion_engine::builtin_registry())
        .expect_err("the spelling is retired");
    assert_retired(&errors, "/entities/0/components/Mesh/shape/sculpt");
}

#[test]
fn an_override_naming_a_sculpt_is_refused() {
    let dir = ScratchDir::new("sculpt-gone-override");
    std::fs::write(
        dir.join("crate.prefab.yaml"),
        "format: 1\nkind: prefab\nname: crate\nentities:\n  - name: base\n    components:\n      \
         Mesh:\n        shape: cube\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("hub.yaml"),
        "format: 1\nname: hub\nentities:\n  - name: placed\n    prefab: crate.prefab.yaml\n    \
         overrides:\n      base:\n        Mesh:\n          shape:\n            sculpt: \
         ball.sculpt.yaml\n",
    )
    .unwrap();
    let error = boot(&dir)
        .execute(Command::SceneLoad(SceneLoadParams {
            path: "hub.yaml".to_string(),
        }))
        .expect_err("the spelling is retired");
    assert_eq!(error.code.as_str(), "L1248", "{error:?}");
    assert_eq!(error.message, MESSAGE);
    assert_eq!(error.help.as_deref(), Some(HELP));
}

#[test]
fn a_mesh_grid_legend_naming_a_sculpt_is_refused() {
    let value = json!({
        "legend": { "a": { "shape": { "sculpt": "ball.sculpt.yaml" } } },
        "rows": ["a"],
    });
    let errors =
        ludion_scene::check_component("MeshGrid", &value, &ludion_engine::builtin_registry());
    assert_retired(&errors, "/legend/a/shape/sculpt");
}

#[test]
fn a_component_set_naming_a_sculpt_is_refused_and_keeps_the_value() {
    let dir = ScratchDir::new("sculpt-gone-set");
    let mut engine = boot(&dir);
    engine.load_inline_scene(CUBE).unwrap();
    engine.advance_live();
    let before = snapshot_of(&mut engine);
    let held = &before["entities"][0];
    let entity = serde_json::from_value(json!({
        "index": held["index"],
        "generation": held["generation"],
    }))
    .expect("the snapshot lists ids");
    let error = engine
        .execute(Command::ComponentSet(ComponentSetParams {
            entity,
            component: "Mesh".to_string(),
            value: json!({ "shape": { "sculpt": "ball.sculpt.yaml" } }),
        }))
        .expect_err("the spelling is retired");
    assert_eq!(error.code.as_str(), "L1248", "{error:?}");
    assert_eq!(error.message, MESSAGE);
    assert_eq!(error.help.as_deref(), Some(HELP));
    assert_eq!(snapshot_of(&mut engine), before);
}

#[test]
fn a_scene_load_naming_a_sculpt_leaves_the_world() {
    let dir = ScratchDir::new("sculpt-gone-load");
    std::fs::write(dir.join("old.yaml"), NAMED).unwrap();
    let mut engine = boot(&dir);
    engine.load_inline_scene(CUBE).unwrap();
    engine.advance_live();
    let before = snapshot_of(&mut engine);
    let error = engine
        .execute(Command::SceneLoad(SceneLoadParams {
            path: "old.yaml".to_string(),
        }))
        .expect_err("the spelling is retired");
    assert_eq!(error.code.as_str(), "L1248", "{error:?}");
    assert_eq!(error.message, MESSAGE);
    assert_eq!(snapshot_of(&mut engine), before);
}

#[test]
fn an_asset_reload_of_a_prefab_naming_a_sculpt_leaves_the_world() {
    let dir = ScratchDir::new("sculpt-gone-reload");
    let prefab = "format: 1\nkind: prefab\nname: crate\nentities:\n  - name: base\n    \
                  components:\n      Mesh:\n        shape: cube\n";
    std::fs::write(dir.join("crate.prefab.yaml"), prefab).unwrap();
    std::fs::write(
        dir.join("hub.yaml"),
        "format: 1\nname: hub\nentities:\n  - name: placed\n    prefab: crate.prefab.yaml\n",
    )
    .unwrap();
    let mut engine = boot(&dir);
    engine
        .execute(Command::SceneLoad(SceneLoadParams {
            path: "hub.yaml".to_string(),
        }))
        .unwrap();
    engine.advance_live();
    let before = snapshot_of(&mut engine);
    std::fs::write(
        dir.join("crate.prefab.yaml"),
        prefab.replace("shape: cube", "shape:\n          sculpt: ball.sculpt.yaml"),
    )
    .unwrap();
    let error = engine
        .execute(Command::AssetReload(AssetReloadParams {
            path: Some("crate.prefab.yaml".to_string()),
        }))
        .expect_err("the spelling is retired");
    assert_eq!(error.code.as_str(), "L1248", "{error:?}");
    assert_eq!(error.message, format!("in `crate.prefab.yaml`: {MESSAGE}"));
    assert_eq!(snapshot_of(&mut engine), before);
}

#[test]
fn a_restored_snapshot_naming_a_sculpt_says_why_it_dropped_the_mesh() {
    let dir = ScratchDir::new("sculpt-gone-restore");
    let mut engine = boot(&dir);
    engine.load_inline_scene(CUBE).unwrap();
    engine.advance_live();
    let mut snapshot = snapshot_of(&mut engine);
    snapshot["entities"][0]["components"]["Mesh"]["shape"] =
        json!({ "sculpt": "ball.sculpt.yaml" });
    let report = match engine
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .unwrap()
        .body
    {
        ResponseBody::Restored { report } => report,
        other => panic!("expected a restore report, got {other:?}"),
    };
    let dropped: Vec<&String> = report
        .entries
        .iter()
        .filter_map(|entry| match entry {
            RestoreEntry::ComponentUndeserializable {
                component, error, ..
            } if component == "Mesh" => Some(error),
            _ => None,
        })
        .collect();
    assert_eq!(dropped, [&format!("{MESSAGE}; {HELP}")]);
}

#[test]
fn a_sculpt_document_is_refused_by_its_kind_row_and_the_model_loader() {
    let entry = ludion_scene::KINDS
        .iter()
        .find(|entry| entry.name == "sculpt")
        .expect("the row stays so a leftover file is an engine kind");
    let ludion_scene::KindCheck::Here(check) = entry.check else {
        panic!("checked here");
    };
    assert_document(&check(DOCUMENT).expect_err("the kind is retired"));
    assert!(!entry.model_sheet && !entry.doc_store);

    let dir = ScratchDir::new("sculpt-gone-sheet");
    let path = dir.join("ball.sculpt.yaml");
    std::fs::write(&path, DOCUMENT).unwrap();
    let models = [path.as_path()];
    let request = ModelSheetRequest::new(&models, 64, 64);
    assert_document(
        &render_model_sheet(&request)
            .map(|_| ())
            .expect_err("the kind is retired"),
    );
}

fn assert_document(diagnostics: &[Diagnostic]) {
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    assert_eq!(diagnostics[0].code.as_str(), "L1248", "{diagnostics:?}");
    assert_eq!(diagnostics[0].message, "`kind: sculpt` was removed");
    assert_eq!(
        diagnostics[0].help.as_deref(),
        Some("export or generate a `kind: mesh` document")
    );
}

#[test]
fn a_leftover_sculpt_file_does_not_stop_a_boot() {
    let dir = ScratchDir::new("sculpt-gone-leftover");
    std::fs::write(dir.join("ball.sculpt.yaml"), DOCUMENT).unwrap();
    // The boot walk refuses an unknown kind only where a game registered one of its own.
    let engine = Engine::builder()
        .project_root(&*dir)
        .doc_kind::<Weapon>("weapon")
        .build();
    assert!(engine.is_ok(), "{:?}", engine.err());
}
