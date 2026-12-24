//! Scene bases in the engine: a scene naming a `base:` loads as the base's header and entities
//! followed by its own, the session stores the flattened text so a recording replays without the
//! base file, and the wire `scene.check` locates a fault in the base file that wrote it.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use ludion_core::ids::EntityId;
use ludion_core::time::FrameIndex;
use ludion_ecs::{SystemCtx, World};
use ludion_engine::{Engine, EngineBuilder, Name, SceneSwitch, replay_hashes_with};
use ludion_protocol::command::{
    AssetReloadParams, CheckpointNameParams, ComponentSetParams, EngineRestoreParams,
    EntityDestroyParams, EntitySpawnParams, SceneCheckParams, SceneLoadParams, SceneSaveParams,
    SimStepParams,
};
use ludion_protocol::{Command, ResponseBody};
use ludion_sim::WorldHash;

const MAIN: &str = "\
format: 1
seed: 7
physics:
  space: free
  gravity:
    - 0.0
    - -9.8
    - 0.0
entities:
  - name: eye
    components:
      Transform: {}
      Camera: {}
  - name: sun
    components:
      DirectionalLight: {}
  - name: sky
    components:
      Environment: {}
  - name: grade
    components:
      PostProcess: {}
  - name: probes
    components:
      GiVolume: {}
";

const VARIANT: &str = "\
format: 1
base: main.yaml
entities:
  - name: crate
    components:
      Transform:
        translation:
          - 1.0
          - 2.0
          - 3.0
";

fn root(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ludion-scene-base-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("sub")).expect("a temp content root");
    for (file, text) in [
        ("main.yaml", MAIN),
        ("variant.yaml", VARIANT),
        ("sub/main.yaml", MAIN),
        ("sub/variant.yaml", VARIANT),
        ("sub/target.yaml", TARGET),
    ] {
        std::fs::write(dir.join(file), text).unwrap();
    }
    dir
}

const TARGET: &str = "\
format: 1
base: main.yaml
entities:
  - name: gate
    components:
      Transform: {}
";

const START: &str = "\
format: 1
seed: 3
entities:
  - name: lobby
    components:
      Transform: {}
";

fn switcher(world: &mut World, ctx: &SystemCtx) {
    if ctx.frame.as_u64() == 3 {
        world.resource_mut::<SceneSwitch>().unwrap().request(
            "sub/target.yaml".to_owned(),
            "gate".to_owned(),
            Vec::<EntityId>::new(),
        );
    }
}

fn game(root: &Path) -> EngineBuilder {
    Engine::builder()
        .system("switcher", switcher)
        .project_root(root)
}

fn load(engine: &mut Engine, path: &str) -> Result<ResponseBody, String> {
    engine
        .execute(Command::SceneLoad(SceneLoadParams {
            path: path.to_owned(),
        }))
        .map(|response| response.body)
        .map_err(|diagnostic| format!("{} {}", diagnostic.code, diagnostic.message))
}

fn names(engine: &mut Engine) -> Vec<String> {
    let mut found: Vec<(EntityId, String)> = engine
        .world_mut()
        .query_ids::<(&Name,)>()
        .map(|(id, (name,))| (id, name.0.clone()))
        .collect();
    found.sort_by_key(|(id, _)| *id);
    found.into_iter().map(|(_, name)| name).collect()
}

fn step(engine: &mut Engine, ticks: u64) {
    engine
        .execute(Command::SimStep(SimStepParams { ticks, hash: false }))
        .unwrap();
}

type Trace = Vec<(FrameIndex, WorldHash)>;

fn run_to(engine: &mut Engine, until: u64, trace: &mut Trace) {
    while engine.frame().as_u64() < until {
        step(engine, 1);
        trace.push((engine.frame(), engine.world_hash().unwrap()));
    }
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

#[test]
fn a_variant_loads_the_singletons_of_its_base_and_its_own_entity() {
    let root = root("load");
    let mut engine = game(&root).build().unwrap();
    load(&mut engine, "variant.yaml").unwrap();
    assert_eq!(
        names(&mut engine),
        ["eye", "sun", "sky", "grade", "probes", "crate"]
    );
    assert_eq!(engine.world().entity_count(), 6);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn the_header_is_inherited_and_a_written_key_replaces_it() {
    let root = root("header");
    let mut engine = game(&root).build().unwrap();
    load(&mut engine, "variant.yaml").unwrap();
    assert_eq!(engine.seed(), 7);
    assert!(engine.scene_text().unwrap().contains("physics:"));

    let own = VARIANT.replace("base: main.yaml\n", "base: main.yaml\nseed: 9\n");
    std::fs::write(root.join("seeded.yaml"), own).unwrap();
    load(&mut engine, "seeded.yaml").unwrap();
    assert_eq!(engine.seed(), 9);
    assert!(engine.scene_text().unwrap().contains("physics:"));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_bad_base_is_refused_and_the_previous_world_stays() {
    let root = root("refused");
    let mut engine = game(&root).build().unwrap();
    engine.load_inline_scene(START).unwrap();
    let before = engine.world_hash().unwrap();
    let cases = [
        ("a.yaml", "format: 1\nbase: b.yaml\nentities: []\n", "L1852"),
        ("b.yaml", "format: 1\nbase: a.yaml\nentities: []\n", "L1852"),
        (
            "missing.yaml",
            "format: 1\nbase: nowhere.yaml\nentities: []\n",
            "L1853",
        ),
        (
            "twice.yaml",
            "format: 1\nbase: main.yaml\nentities:\n  - name: again\n    components:\n      Camera: {}\n",
            "L1855",
        ),
    ];
    for (file, text, _) in cases {
        std::fs::write(root.join(file), text).unwrap();
    }
    for (file, _, code) in cases {
        let error = load(&mut engine, file).unwrap_err();
        assert!(error.contains(code), "{file}: {error}");
        assert_eq!(engine.world_hash().unwrap(), before, "{file}");
        assert_eq!(names(&mut engine), ["lobby"], "{file}");
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn the_session_text_is_flattened_and_hashes_like_the_based_load() {
    let root = root("flat");
    let mut engine = game(&root).build().unwrap();
    load(&mut engine, "variant.yaml").unwrap();
    let text = engine.scene_text().unwrap();
    assert!(!text.contains("base:"), "{text}");
    let mut based = Vec::new();
    run_to(&mut engine, 6, &mut based);

    let mut flat = game(&root).build().unwrap();
    flat.load_inline_scene(&text).unwrap();
    let mut flattened = Vec::new();
    run_to(&mut flat, 6, &mut flattened);
    assert_eq!(based, flattened);
    let _ = std::fs::remove_dir_all(&root);
}

fn record(root: &Path, scene: &str, steps: u64) -> (Trace, Vec<u8>) {
    let sink = SharedSink::default();
    let mut engine = game(root).build().unwrap();
    load(&mut engine, scene).unwrap();
    let mut trace = vec![(engine.frame(), engine.world_hash().unwrap())];
    engine.set_recording(sink.clone()).unwrap();
    run_to(&mut engine, steps, &mut trace);
    engine.stop_recording().unwrap();
    let bytes = sink.0.lock().unwrap().clone();
    (trace, bytes)
}

#[test]
fn a_session_booted_on_a_variant_replays_without_the_base() {
    let root = root("replay");
    let (live, bytes) = record(&root, "variant.yaml", 6);
    std::fs::remove_file(root.join("main.yaml")).unwrap();
    assert_eq!(
        replay_hashes_with(game(&root), &bytes, &root).unwrap(),
        live
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_mid_session_load_from_a_subdirectory_replays_without_its_base() {
    let root = root("midload");
    let sink = SharedSink::default();
    let mut engine = game(&root).build().unwrap();
    engine.load_inline_scene(START).unwrap();
    let mut live = vec![(engine.frame(), engine.world_hash().unwrap())];
    engine.set_recording(sink.clone()).unwrap();
    run_to(&mut engine, 2, &mut live);
    // The load resets the frame, so a replay reports the hash after it, not the one before.
    live.pop();
    load(&mut engine, "sub/variant.yaml").unwrap();
    assert_eq!(
        names(&mut engine).len(),
        6,
        "the base resolved to sub/main.yaml"
    );
    live.push((engine.frame(), engine.world_hash().unwrap()));
    run_to(&mut engine, 5, &mut live);
    engine.stop_recording().unwrap();
    let bytes = sink.0.lock().unwrap().clone();

    std::fs::remove_file(root.join("sub/main.yaml")).unwrap();
    assert_eq!(
        replay_hashes_with(game(&root), &bytes, &root).unwrap(),
        live
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_switch_into_a_based_target_resolves_against_it_and_replays_without_the_base() {
    let root = root("switch");
    let sink = SharedSink::default();
    let mut engine = game(&root).build().unwrap();
    engine.load_inline_scene(START).unwrap();
    let mut live = vec![(engine.frame(), engine.world_hash().unwrap())];
    engine.set_recording(sink.clone()).unwrap();
    run_to(&mut engine, 6, &mut live);
    engine.stop_recording().unwrap();
    assert_eq!(
        names(&mut engine),
        ["eye", "sun", "sky", "grade", "probes", "gate"],
        "the base resolved to sub/main.yaml"
    );
    let bytes = sink.0.lock().unwrap().clone();

    std::fs::remove_file(root.join("sub/main.yaml")).unwrap();
    assert_eq!(
        replay_hashes_with(game(&root), &bytes, &root).unwrap(),
        live
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn the_wire_check_locates_a_fault_in_the_base_file() {
    let root = root("check");
    let mut engine = game(&root).build().unwrap();
    let broken = MAIN.replace(
        "Transform: {}\n      Camera: {}",
        "Transform:\n        scal: 2.0\n      Camera: {}",
    );
    std::fs::write(root.join("main.yaml"), broken).unwrap();
    let body = engine
        .execute(Command::SceneCheck(SceneCheckParams {
            path: "variant.yaml".to_owned(),
        }))
        .unwrap()
        .body;
    let ResponseBody::SceneChecked { valid, diagnostics } = body else {
        panic!("expected SceneChecked");
    };
    assert!(!valid, "{diagnostics:?}");
    let located = diagnostics
        .iter()
        .find(|d| d.message.contains("in `main.yaml`"))
        .unwrap_or_else(|| panic!("{diagnostics:?}"));
    assert!(
        located
            .related
            .iter()
            .any(|r| r.path.as_deref() == Some("/base")),
        "{located:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

// --- saving, hot reload and provenance ---------------------------------------------------------

const PAIR: &str = "\
format: 1
kind: prefab
name: pair
entities:
  - name: base
    components:
      Transform: {}
  - name: arm
    components:
      Transform: {}
      Parent:
        index: 0
        generation: 0
";

const SBASE: &str = "\
format: 1
seed: 7
physics:
  space: free
  gravity:
    - 0.0
    - -9.8
    - 0.0
entities:
  - name: eye
    components:
      Transform: {}
      Camera: {}
  - name: sun
    components:
      DirectionalLight: {}
  - name: wall
    components:
      Transform: {}
      Collider:
        shape:
          sphere:
            radius: 0.5
        body: static
  - name: lamp-a
    prefab: pair.prefab.yaml
  - name: hud
    presentation: true
    components:
      Transform: {}
";

const SVARIANT: &str = "\
format: 1
base: sbase.yaml
entities:
  - name: crate
    components:
      Transform:
        translation:
          - 1.0
          - 2.0
          - 3.0
        rotation:
          - 0.0
          - 0.0
          - 0.0
        scale:
          - 1.0
          - 1.0
          - 1.0
  - name: lid
    components:
      Transform:
        translation:
          - 0.0
          - 0.0
          - 0.0
        rotation:
          - 0.0
          - 0.0
          - 0.0
        scale:
          - 1.0
          - 1.0
          - 1.0
      Parent:
        index: 0
        generation: 0
  - name: lamp-b
    prefab: pair.prefab.yaml
";

fn save_root(tag: &str) -> PathBuf {
    let dir = root(tag);
    for (file, text) in [
        ("pair.prefab.yaml", PAIR),
        ("sbase.yaml", SBASE),
        ("svariant.yaml", SVARIANT),
    ] {
        std::fs::write(dir.join(file), text).unwrap();
    }
    dir
}

fn save(engine: &mut Engine, path: &str) -> Result<(), ludion_core::diagnostics::Diagnostic> {
    engine
        .execute(Command::SceneSave(SceneSaveParams {
            path: path.to_owned(),
            force: false,
        }))
        .map(|_| ())
}

fn id_of(engine: &mut Engine, wanted: &str) -> EntityId {
    engine
        .world_mut()
        .query_ids::<(&Name,)>()
        .find(|(_, (name,))| name.0 == wanted)
        .map(|(id, _)| id)
        .unwrap_or_else(|| panic!("no entity named {wanted}"))
}

fn describe(engine: &mut Engine) -> serde_json::Value {
    match engine.execute(Command::EngineDescribe).unwrap().body {
        ResponseBody::EngineDescription { description } => description,
        other => panic!("{other:?}"),
    }
}

/// A game without `switcher`: these tests step past the frame it switches scenes at.
fn plain(root: &Path) -> EngineBuilder {
    Engine::builder().project_root(root)
}

fn read(root: &Path, file: &str) -> String {
    std::fs::read_to_string(root.join(file)).unwrap()
}

fn set_component(engine: &mut Engine, entity: EntityId, component: &str, value: serde_json::Value) {
    engine
        .execute(Command::ComponentSet(ComponentSetParams {
            entity,
            component: component.to_owned(),
            value,
        }))
        .unwrap();
}

fn moved() -> serde_json::Value {
    serde_json::json!({"translation": [9.0, 9.0, 9.0], "rotation": [0.0, 0.0, 0.0], "scale": [1.0, 1.0, 1.0]})
}

fn reload(
    engine: &mut Engine,
    path: &str,
) -> Result<Vec<String>, ludion_core::diagnostics::Diagnostic> {
    engine
        .execute(Command::AssetReload(AssetReloadParams {
            path: Some(path.to_owned()),
        }))
        .map(|response| match response.body {
            ResponseBody::AssetsReloaded { paths, .. } => paths,
            other => panic!("{other:?}"),
        })
}

#[test]
fn a_based_scene_saves_as_its_base_and_its_own_entities() {
    let root = save_root("save");
    let mut engine = plain(&root).build().unwrap();
    load(&mut engine, "svariant.yaml").unwrap();
    save(&mut engine, "svariant.yaml").unwrap();
    let saved = read(&root, "svariant.yaml");
    assert_eq!(saved, SVARIANT);
    assert!(!saved.contains("seed:") && !saved.contains("physics:"));

    load(&mut engine, "svariant.yaml").unwrap();
    save(&mut engine, "svariant.yaml").unwrap();
    assert_eq!(read(&root, "svariant.yaml"), SVARIANT);

    // Ticks leave the inherited entities as they were: the static collider and the cameras do not move.
    step(&mut engine, 30);
    save(&mut engine, "svariant.yaml").unwrap();
    assert_eq!(read(&root, "svariant.yaml"), SVARIANT);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn save_text_is_the_derived_file_while_scene_text_stays_flattened() {
    let root = save_root("save-text");
    let mut engine = plain(&root).build().unwrap();
    load(&mut engine, "svariant.yaml").unwrap();
    assert_eq!(engine.save_text("svariant.yaml").unwrap(), SVARIANT);
    assert_ne!(engine.scene_text().unwrap(), SVARIANT);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_save_into_another_directory_rewrites_the_base_path_and_loads_alike() {
    let root = save_root("copy");
    let mut engine = plain(&root).build().unwrap();
    load(&mut engine, "svariant.yaml").unwrap();
    let hash = engine.world_hash().unwrap();
    save(&mut engine, "sub/copy.yaml").unwrap();
    let copy = read(&root, "sub/copy.yaml");
    assert!(copy.contains("base: \"../sbase.yaml\"\n"), "{copy}");
    load(&mut engine, "sub/copy.yaml").unwrap();
    assert_eq!(engine.world_hash().unwrap(), hash);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_save_that_cannot_be_written_as_a_derived_scene_is_refused_before_any_write() {
    let root = save_root("refuse");
    let mut engine = plain(&root).build().unwrap();

    load(&mut engine, "svariant.yaml").unwrap();
    let wall = id_of(&mut engine, "wall");
    set_component(&mut engine, wall, "Transform", moved());
    let refused = save(&mut engine, "svariant.yaml").unwrap_err();
    assert_eq!(refused.code.to_string(), "L1856");
    assert_eq!(refused.path.as_deref(), Some("/entities/2"));
    assert!(
        refused.message.contains("sbase.yaml"),
        "{}",
        refused.message
    );

    load(&mut engine, "svariant.yaml").unwrap();
    let sun = id_of(&mut engine, "sun");
    engine
        .execute(Command::EntityDestroy(EntityDestroyParams { entity: sun }))
        .unwrap();
    let refused = save(&mut engine, "svariant.yaml").unwrap_err();
    assert_eq!(refused.code.to_string(), "L1856");
    assert_eq!(refused.path.as_deref(), Some("/entities/1"));

    load(&mut engine, "svariant.yaml").unwrap();
    let (lid, eye) = (id_of(&mut engine, "lid"), id_of(&mut engine, "eye"));
    set_component(
        &mut engine,
        lid,
        "Parent",
        serde_json::json!({"index": eye.index(), "generation": eye.generation()}),
    );
    let refused = save(&mut engine, "svariant.yaml").unwrap_err();
    assert_eq!(refused.code.to_string(), "L1857");
    assert_eq!(
        refused.path.as_deref(),
        Some("/entities/1/components/Parent")
    );

    load(&mut engine, "svariant.yaml").unwrap();
    let refused = save(&mut engine, "sbase.yaml").unwrap_err();
    assert_eq!(refused.code.to_string(), "L1852");
    assert_eq!(refused.path.as_deref(), Some("/params/path"));

    assert_eq!(read(&root, "svariant.yaml"), SVARIANT);
    assert_eq!(read(&root, "sbase.yaml"), SBASE);
    let _ = std::fs::remove_dir_all(&root);
}

fn inherited_count(description: &serde_json::Value) -> usize {
    description["scene_base"]["inherited"]
        .as_array()
        .unwrap()
        .len()
}

#[test]
fn reloading_a_base_file_reloads_the_scene_from_disk() {
    let root = save_root("reload");
    let mut engine = plain(&root).build().unwrap();
    load(&mut engine, "svariant.yaml").unwrap();
    let before = inherited_count(&describe(&mut engine));

    let edited = SBASE.replace(
        "  - name: hud\n",
        "  - name: extra\n    components:\n      Transform: {}\n  - name: hud\n",
    );
    std::fs::write(root.join("sbase.yaml"), &edited).unwrap();
    assert_eq!(reload(&mut engine, "sbase.yaml").unwrap(), ["sbase.yaml"]);
    assert!(names(&mut engine).contains(&"extra".to_owned()));
    assert_eq!(inherited_count(&describe(&mut engine)), before + 1);
    save(&mut engine, "svariant.yaml").unwrap();
    assert_eq!(
        read(&root, "svariant.yaml"),
        SVARIANT,
        "the save still omits the base's entities"
    );

    // A broken edit is refused and the world stays.
    let hash = engine.world_hash().unwrap();
    std::fs::write(root.join("sbase.yaml"), "format: 1\nentities: [oops\n").unwrap();
    assert!(reload(&mut engine, "sbase.yaml").is_err());
    assert_eq!(engine.world_hash().unwrap(), hash);
    assert!(names(&mut engine).contains(&"extra".to_owned()));

    // An unrelated file is ignored.
    std::fs::write(root.join("other.yaml"), "format: 1\nentities: []\n").unwrap();
    assert!(reload(&mut engine, "other.yaml").unwrap().is_empty());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_checkpoint_restore_counts_as_unsaved_own_edits() {
    let root = save_root("restore-flag");
    let mut engine = plain(&root)
        .checkpoints(ludion_engine::CheckpointConfig::default())
        .build()
        .unwrap();
    load(&mut engine, "svariant.yaml").unwrap();
    save(&mut engine, "svariant.yaml").unwrap();
    let slot = || CheckpointNameParams {
        name: "a".to_owned(),
    };
    engine.execute(Command::CheckpointCapture(slot())).unwrap();
    engine.execute(Command::CheckpointRestore(slot())).unwrap();
    step(&mut engine, 1);
    let refused = reload(&mut engine, "sbase.yaml").unwrap_err();
    assert_eq!(refused.code.to_string(), "L1859");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_base_reload_refuses_to_discard_unsaved_own_edits() {
    let root = save_root("unsaved");
    let mut engine = plain(&root).build().unwrap();
    load(&mut engine, "svariant.yaml").unwrap();
    let extra = |n: u32| {
        SBASE.replace(
            "  - name: hud\n",
            &format!("  - name: extra{n}\n    components:\n      Transform: {{}}\n  - name: hud\n"),
        )
    };

    // An edit to an inherited entity never blocks: it cannot be saved anyway.
    let eye = id_of(&mut engine, "eye");
    set_component(&mut engine, eye, "Transform", moved());
    std::fs::write(root.join("sbase.yaml"), extra(1)).unwrap();
    reload(&mut engine, "sbase.yaml").unwrap();
    assert!(names(&mut engine).contains(&"extra1".to_owned()));

    // An edit to an own entity does.
    let own = id_of(&mut engine, "crate");
    set_component(&mut engine, own, "Transform", moved());
    std::fs::write(root.join("sbase.yaml"), extra(2)).unwrap();
    let hash = engine.world_hash().unwrap();
    let refused = reload(&mut engine, "sbase.yaml").unwrap_err();
    assert_eq!(refused.code.to_string(), "L1859");
    assert_eq!(refused.path.as_deref(), Some("sbase.yaml"));
    assert_eq!(engine.world_hash().unwrap(), hash);
    assert!(!names(&mut engine).contains(&"extra2".to_owned()));

    // A save clears it.
    save(&mut engine, "svariant.yaml").unwrap();
    reload(&mut engine, "sbase.yaml").unwrap();
    assert!(names(&mut engine).contains(&"extra2".to_owned()));

    // A spawn counts; a load clears it.
    engine
        .execute(Command::EntitySpawn(EntitySpawnParams {
            name: Some("fresh".to_owned()),
            components: std::collections::BTreeMap::new(),
            presentation: false,
        }))
        .unwrap();
    std::fs::write(root.join("sbase.yaml"), extra(3)).unwrap();
    assert_eq!(
        reload(&mut engine, "sbase.yaml")
            .unwrap_err()
            .code
            .to_string(),
        "L1859"
    );
    load(&mut engine, "svariant.yaml").unwrap();
    reload(&mut engine, "sbase.yaml").unwrap();

    // Stepping is not an edit.
    step(&mut engine, 2);
    std::fs::write(root.join("sbase.yaml"), extra(4)).unwrap();
    reload(&mut engine, "sbase.yaml").unwrap();
    assert!(names(&mut engine).contains(&"extra4".to_owned()));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn reloading_a_file_deep_in_the_chain_works_and_recording_refuses_it() {
    let root = save_root("chain");
    for (file, text) in [
        (
            "core.yaml",
            "format: 1\nentities:\n  - name: core-rock\n    components:\n      Transform: {}\n",
        ),
        (
            "mid.yaml",
            "format: 1\nbase: core.yaml\nentities:\n  - name: mid-rock\n    components:\n      Transform: {}\n",
        ),
        (
            "top.yaml",
            "format: 1\nbase: mid.yaml\nentities:\n  - name: top-rock\n    components:\n      Transform: {}\n",
        ),
    ] {
        std::fs::write(root.join(file), text).unwrap();
    }
    let mut engine = plain(&root).build().unwrap();
    load(&mut engine, "top.yaml").unwrap();
    assert_eq!(
        describe(&mut engine)["scene_base"]["layers"],
        serde_json::json!(["mid.yaml", "core.yaml"])
    );

    let sink = SharedSink::default();
    engine.set_recording(sink).unwrap();
    std::fs::write(
        root.join("core.yaml"),
        "format: 1\nentities:\n  - name: core-rock\n    components:\n      Transform: {}\n  - name: core-two\n    components:\n      Transform: {}\n",
    )
    .unwrap();
    let refused = reload(&mut engine, "core.yaml").unwrap_err();
    assert_eq!(refused.code.to_string(), "L1858");
    assert!(!names(&mut engine).contains(&"core-two".to_owned()));
    engine.stop_recording().unwrap();

    assert_eq!(reload(&mut engine, "core.yaml").unwrap(), ["core.yaml"]);
    assert_eq!(
        names(&mut engine),
        ["core-rock", "core-two", "mid-rock", "top-rock"]
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn describe_reports_the_inherited_entities_only_while_they_are_the_session() {
    let root = save_root("describe");
    let mut engine = plain(&root).build().unwrap();
    assert!(describe(&mut engine).get("scene_base").is_none());

    load(&mut engine, "svariant.yaml").unwrap();
    let report = describe(&mut engine);
    assert_eq!(report["scene_base"]["scene"], "svariant.yaml");
    assert_eq!(report["scene_base"]["base"], "sbase.yaml");
    assert_eq!(
        report["scene_base"]["layers"],
        serde_json::json!(["sbase.yaml"])
    );
    let listed: Vec<(u64, u64)> = report["scene_base"]["inherited"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| {
            (
                item["entity"]["index"].as_u64().unwrap(),
                item["entity"]["generation"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        listed.len(),
        6,
        "eye, sun, wall, both parts of lamp-a and hud"
    );
    for inherited in ["eye", "sun", "wall", "hud"] {
        let id = id_of(&mut engine, inherited);
        assert!(
            listed.contains(&(u64::from(id.index()), u64::from(id.generation()))),
            "{inherited}"
        );
    }
    for own in ["crate", "lid"] {
        let id = id_of(&mut engine, own);
        assert!(
            !listed.contains(&(u64::from(id.index()), u64::from(id.generation()))),
            "{own}"
        );
    }

    // A restart rebuilds the same world: the record stays valid and a save still derives.
    engine
        .world_mut()
        .resource_mut::<SceneSwitch>()
        .unwrap()
        .restart(Vec::new());
    step(&mut engine, 1);
    assert!(describe(&mut engine).get("scene_base").is_some());
    save(&mut engine, "svariant.yaml").unwrap();
    assert_eq!(read(&root, "svariant.yaml"), SVARIANT);

    load(&mut engine, "main.yaml").unwrap();
    assert!(describe(&mut engine).get("scene_base").is_none());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_session_with_a_save_replays_without_the_base_and_without_provenance() {
    let root = save_root("saved-replay");
    let sink = SharedSink::default();
    let mut engine = plain(&root).build().unwrap();
    load(&mut engine, "svariant.yaml").unwrap();
    let mut live = vec![(engine.frame(), engine.world_hash().unwrap())];
    engine.set_recording(sink.clone()).unwrap();
    run_to(&mut engine, 3, &mut live);
    save(&mut engine, "svariant.yaml").unwrap();
    run_to(&mut engine, 6, &mut live);
    engine.stop_recording().unwrap();
    let bytes = sink.0.lock().unwrap().clone();

    std::fs::remove_file(root.join("sbase.yaml")).unwrap();
    let mut seen = Trace::new();
    let mut replayed = ludion_engine::replay_with(plain(&root), &bytes, &root, |engine, frame| {
        seen.push((frame, engine.world_hash()?));
        Ok(std::ops::ControlFlow::Continue(()))
    })
    .unwrap();
    assert_eq!(seen, live);
    assert!(describe(&mut replayed).get("scene_base").is_none());
    let _ = std::fs::remove_dir_all(&root);
}

/// The host watcher reports absolute paths; a base's layers are content-relative.
#[test]
fn a_base_reload_by_absolute_path_reloads_the_scene() {
    let root = save_root("reload-absolute");
    let mut engine = plain(&root).build().unwrap();
    load(&mut engine, "svariant.yaml").unwrap();

    let edited = SBASE.replace(
        "  - name: hud\n",
        "  - name: extra\n    components:\n      Transform: {}\n  - name: hud\n",
    );
    std::fs::write(root.join("sbase.yaml"), &edited).unwrap();
    let absolute = std::fs::canonicalize(root.join("sbase.yaml")).unwrap();
    let absolute = absolute.to_str().unwrap();
    assert_eq!(reload(&mut engine, absolute).unwrap(), [absolute]);
    assert!(names(&mut engine).contains(&"extra".to_owned()));
    let _ = std::fs::remove_dir_all(&root);
}

const BASE_LOST: &str = "L3060";
const CYCLE: &str = "L1852";

fn save_force(
    engine: &mut Engine,
    path: &str,
    force: bool,
) -> Result<(), ludion_core::diagnostics::Diagnostic> {
    engine
        .execute(Command::SceneSave(SceneSaveParams {
            path: path.to_owned(),
            force,
        }))
        .map(|_| ())
}

/// A save refused with `code` leaves every scene of the content root as it was.
#[track_caller]
fn refused(engine: &mut Engine, root: &Path, path: &str, force: bool, code: &str) {
    let scenes = || {
        [
            "svariant.yaml",
            "sbase.yaml",
            "variant.yaml",
            "main.yaml",
            "new.yaml",
            "t.yaml",
        ]
        .map(|file| std::fs::read_to_string(root.join(file)).ok())
    };
    let before = scenes();
    let written = save_force(engine, path, force).map_err(|d| d.code.to_string());
    assert_eq!(written, Err(code.to_owned()), "{path} force={force}");
    assert_eq!(scenes(), before, "{path} force={force}");
}

#[track_caller]
fn forced_flat(engine: &mut Engine, root: &Path, path: &str) {
    save_force(engine, path, true).unwrap();
    let written = read(root, path);
    assert!(!written.contains("base:"), "{written}");
    for name in ["name: wall", "name: crate"] {
        assert!(written.contains(name), "{written}");
    }
}

fn snapshot(engine: &mut Engine) -> serde_json::Value {
    match engine.execute(Command::EngineSnapshot).unwrap().body {
        ResponseBody::Snapshot { snapshot } => snapshot,
        other => panic!("{other:?}"),
    }
}

fn restore(engine: &mut Engine, snapshot: serde_json::Value) {
    engine
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .unwrap();
}

/// What a `ludion dev` restart does to a session that loaded `scenes` in order.
fn restarted(root: &Path, scenes: &[&str]) -> Engine {
    restarted_after(root, |engine| {
        for scene in scenes {
            load(engine, scene).unwrap();
        }
    })
}

fn restarted_after(root: &Path, drive: impl FnOnce(&mut Engine)) -> Engine {
    let sidecar = root.join("session.json");
    let mut first = plain(root).build().unwrap();
    first.set_scene_session_file(Some(sidecar.clone()));
    drive(&mut first);
    let taken = snapshot(&mut first);
    let mut second = plain(root).build().unwrap();
    restore(&mut second, taken);
    second.adopt_scene_session(&sidecar).unwrap();
    second
}

/// A session restored to `svariant.yaml` after loading `earlier`, it, then another based scene.
fn restored_over_another(root: &Path, earlier: &[&str]) -> Engine {
    restored_after(root, |engine| {
        for scene in earlier.iter().chain(&["svariant.yaml"]) {
            load(engine, scene).unwrap();
        }
    })
}

/// A session driven by `drive`, restored to where it left it after loading another based scene.
fn restored_after(root: &Path, drive: impl FnOnce(&mut Engine)) -> Engine {
    let mut engine = plain(root).build().unwrap();
    drive(&mut engine);
    let taken = snapshot(&mut engine);
    load(&mut engine, "variant.yaml").unwrap();
    restore(&mut engine, taken);
    engine
}

#[test]
fn a_restarted_session_does_not_flatten_a_based_scene() {
    let root = save_root("lost-restart");
    let mut engine = restarted(&root, &["svariant.yaml"]);
    refused(&mut engine, &root, "svariant.yaml", false, BASE_LOST);
    forced_flat(&mut engine, &root, "svariant.yaml");
    save(&mut engine, "svariant.yaml").unwrap();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_restarted_session_does_not_replace_the_base() {
    let root = save_root("lost-base");
    let mut engine = restarted(&root, &["sbase.yaml", "svariant.yaml"]);
    refused(&mut engine, &root, "sbase.yaml", false, CYCLE);
    refused(&mut engine, &root, "sbase.yaml", true, CYCLE);
    let text = engine
        .save_text("sbase.yaml")
        .map_err(|d| d.code.to_string());
    assert_eq!(text.map(|_| ()), Err(CYCLE.to_owned()));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_restore_over_another_based_scene_does_not_flatten() {
    let root = save_root("lost-restore");
    let mut engine = restored_over_another(&root, &[]);
    refused(&mut engine, &root, "svariant.yaml", false, BASE_LOST);
    forced_flat(&mut engine, &root, "svariant.yaml");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_restore_with_no_scene_path_does_not_replace_a_known_base() {
    let root = save_root("lost-restore-base");
    let mut engine = restored_over_another(&root, &["sbase.yaml"]);
    refused(&mut engine, &root, "sbase.yaml", false, BASE_LOST);
    forced_flat(&mut engine, &root, "sbase.yaml");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_checkpoint_from_another_scene_does_not_flatten_or_replace_the_base() {
    let root = save_root("lost-checkpoint");
    let mut engine = plain(&root)
        .checkpoints(ludion_engine::CheckpointConfig::default())
        .build()
        .unwrap();
    let slot = || CheckpointNameParams {
        name: "a".to_owned(),
    };
    load(&mut engine, "svariant.yaml").unwrap();
    engine.execute(Command::CheckpointCapture(slot())).unwrap();
    // A scene switch keeps the slots; `scene.load` clears them.
    engine
        .world_mut()
        .resource_mut::<SceneSwitch>()
        .unwrap()
        .request("sub/target.yaml".to_owned(), "gate".to_owned(), Vec::new());
    step(&mut engine, 1);
    assert!(names(&mut engine).contains(&"gate".to_owned()));
    engine.execute(Command::CheckpointRestore(slot())).unwrap();
    step(&mut engine, 1);
    refused(&mut engine, &root, "svariant.yaml", false, BASE_LOST);
    refused(&mut engine, &root, "sbase.yaml", false, CYCLE);
    refused(&mut engine, &root, "sbase.yaml", true, CYCLE);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_base_spelled_in_another_case_is_refused_where_the_disk_ignores_case() {
    let root = save_root("case");
    if root.join("SBASE.yaml").exists() {
        let mut engine = plain(&root).build().unwrap();
        load(&mut engine, "sbase.yaml").unwrap();
        load(&mut engine, "svariant.yaml").unwrap();
        refused(&mut engine, &root, "SBASE.yaml", false, CYCLE);
        refused(&mut engine, &root, "SBASE.yaml", true, CYCLE);
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_base_further_down_a_lost_chain_is_refused() {
    let root = save_root("lost-chain");
    for (file, base) in [("mid.yaml", "sbase.yaml"), ("chain.yaml", "mid.yaml")] {
        let text = format!("format: 1\nbase: {base}\nentities: []\n");
        std::fs::write(root.join(file), text).unwrap();
    }
    let mut engine = restarted(&root, &["sbase.yaml", "chain.yaml"]);
    refused(&mut engine, &root, "sbase.yaml", false, CYCLE);
    refused(&mut engine, &root, "sbase.yaml", true, CYCLE);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn saves_that_lose_nothing_still_write() {
    let root = save_root("lost-none");
    let mut engine = plain(&root).build().unwrap();
    load(&mut engine, "svariant.yaml").unwrap();
    load(&mut engine, "sbase.yaml").unwrap();
    let eye = id_of(&mut engine, "eye");
    set_component(&mut engine, eye, "Transform", moved());
    save(&mut engine, "sbase.yaml").unwrap();

    load(&mut engine, "svariant.yaml").unwrap();
    save(&mut engine, "svariant.yaml").unwrap();
    assert_eq!(read(&root, "svariant.yaml"), SVARIANT);

    let taken = snapshot(&mut engine);
    load(&mut engine, "variant.yaml").unwrap();
    restore(&mut engine, taken);
    save(&mut engine, "new.yaml").unwrap();

    let mut engine = plain(&root).build().unwrap();
    load(&mut engine, "sbase.yaml").unwrap();
    let taken = snapshot(&mut engine);
    restore(&mut engine, taken);
    save(&mut engine, "sbase.yaml").unwrap();
    let _ = std::fs::remove_dir_all(&root);
}

/// `a.yaml -> m.yaml -> t.yaml` on disk, where the session knows `m.yaml` on `sbase.yaml`.
fn rebase_behind_the_session(root: &Path, engine: &mut Engine) {
    let derived = |base: &str| format!("format: 1\nbase: {base}\nentities: []\n");
    std::fs::write(root.join("t.yaml"), MAIN).unwrap();
    std::fs::write(root.join("m.yaml"), derived("sbase.yaml")).unwrap();
    std::fs::write(root.join("a.yaml"), derived("m.yaml")).unwrap();
    load(engine, "t.yaml").unwrap();
    load(engine, "m.yaml").unwrap();
    std::fs::write(root.join("m.yaml"), derived("t.yaml")).unwrap();
    load(engine, "a.yaml").unwrap();
}

#[test]
fn a_deleted_scene_is_still_known_after_a_restart() {
    let root = save_root("lost-deleted-restart");
    let mut engine = restarted(&root, &["svariant.yaml"]);
    std::fs::remove_file(root.join("svariant.yaml")).unwrap();
    refused(&mut engine, &root, "svariant.yaml", false, BASE_LOST);
    refused(&mut engine, &root, "sbase.yaml", false, CYCLE);
    refused(&mut engine, &root, "sbase.yaml", true, CYCLE);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_deleted_scene_is_still_known_after_a_restore() {
    let root = save_root("lost-deleted-restore");
    let mut engine = restored_over_another(&root, &[]);
    std::fs::remove_file(root.join("svariant.yaml")).unwrap();
    refused(&mut engine, &root, "svariant.yaml", false, BASE_LOST);
    refused(&mut engine, &root, "sbase.yaml", false, BASE_LOST);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_base_named_only_on_disk_is_walked_with_the_scene_path_kept() {
    let root = save_root("lost-disk-walk");
    let mut engine = restarted_after(&root, |engine| rebase_behind_the_session(&root, engine));
    refused(&mut engine, &root, "t.yaml", false, CYCLE);
    refused(&mut engine, &root, "t.yaml", true, CYCLE);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_base_named_only_on_disk_is_walked_with_no_scene_path() {
    let root = save_root("lost-disk-walk-pathless");
    let mut engine = restored_after(&root, |engine| rebase_behind_the_session(&root, engine));
    refused(&mut engine, &root, "t.yaml", false, BASE_LOST);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_full_copy_the_session_wrote_saves_again() {
    let root = save_root("copy-again");
    let mut engine = restarted(&root, &["svariant.yaml"]);
    save_force(&mut engine, "new.yaml", true).unwrap();
    let eye = id_of(&mut engine, "eye");
    set_component(&mut engine, eye, "Transform", moved());
    save(&mut engine, "new.yaml").unwrap();
    assert_eq!(read(&root, "svariant.yaml"), SVARIANT);

    let edited = format!("# by hand\n{}", read(&root, "new.yaml"));
    std::fs::write(root.join("new.yaml"), edited).unwrap();
    refused(&mut engine, &root, "new.yaml", false, "L3058");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_plain_scene_the_session_only_loaded_is_not_a_full_copy() {
    let root = save_root("copy-loaded");
    let mut engine = restarted(&root, &["main.yaml", "svariant.yaml"]);
    refused(&mut engine, &root, "main.yaml", false, BASE_LOST);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_full_copy_another_scene_names_as_its_base_is_refused() {
    let root = save_root("copy-base");
    std::fs::write(root.join("new.yaml"), MAIN).unwrap();
    std::fs::write(
        root.join("b.yaml"),
        "format: 1\nbase: new.yaml\nentities: []\n",
    )
    .unwrap();
    let mut engine = restarted(&root, &["b.yaml", "svariant.yaml"]);
    save_force(&mut engine, "new.yaml", true).unwrap();
    refused(&mut engine, &root, "new.yaml", false, BASE_LOST);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn an_unreadable_chain_file_refuses_an_unforced_save() {
    let root = save_root("unread");
    for (file, base) in [("mid.yaml", "sbase.yaml"), ("chain.yaml", "mid.yaml")] {
        let text = format!("format: 1\nbase: {base}\nentities: []\n");
        std::fs::write(root.join(file), text).unwrap();
    }
    let mid = root.join("mid.yaml");
    let text = read(&root, "mid.yaml");
    let mut engine = restored_after(&root, |engine| {
        load(engine, "chain.yaml").unwrap();
    });
    let block = || {
        std::fs::remove_file(&mid).unwrap();
        std::fs::create_dir(&mid).unwrap();
    };
    block();
    refused(&mut engine, &root, "sbase.yaml", false, "L1015");

    std::fs::remove_dir(&mid).unwrap();
    std::fs::write(&mid, text).unwrap();
    refused(&mut engine, &root, "sbase.yaml", false, BASE_LOST);

    block();
    save_force(&mut engine, "sbase.yaml", true).unwrap();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_plain_scene_does_not_replace_a_derived_one_unforced() {
    let root = save_root("plain-onto-derived");
    let mut engine = plain(&root).build().unwrap();
    load(&mut engine, "main.yaml").unwrap();
    refused(&mut engine, &root, "svariant.yaml", false, BASE_LOST);
    let diagnostic = save(&mut engine, "svariant.yaml").unwrap_err();
    assert!(
        !diagnostic.message.contains("record"),
        "{}",
        diagnostic.message
    );
    save_force(&mut engine, "svariant.yaml", true).unwrap();
    assert!(!read(&root, "svariant.yaml").contains("base:"));
    let _ = std::fs::remove_dir_all(&root);
}
