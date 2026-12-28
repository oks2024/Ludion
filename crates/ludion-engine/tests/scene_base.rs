//! Scene bases in the engine: a scene naming a `base:` loads as the base's header and entities
//! followed by its own, the session stores the flattened text so a recording replays without the
//! base file, and the wire `scene.check` locates a fault in the base file that wrote it.

use ludion_testkit::ScratchDir;
use std::path::Path;
use std::sync::{Arc, Mutex};

use ludion_components::LaneConstraint;
use ludion_core::diagnostics::Severity;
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

fn root(tag: &str) -> ScratchDir {
    let dir = ScratchDir::new(&format!("scene-base-{tag}"));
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

fn save_root(tag: &str) -> ScratchDir {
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
}

#[test]
fn save_text_is_the_derived_file_while_scene_text_stays_flattened() {
    let root = save_root("save-text");
    let mut engine = plain(&root).build().unwrap();
    load(&mut engine, "svariant.yaml").unwrap();
    assert_eq!(engine.save_text("svariant.yaml").unwrap(), SVARIANT);
    assert_ne!(engine.scene_text().unwrap(), SVARIANT);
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
}

const LANE_LAMP: &str = "\
format: 1
kind: prefab
name: lane-lamp
entities:
  - name: base
    components:
      Transform: {}
  - name: bulb
    components:
      Transform: {}
      Parent:
        index: 0
        generation: 0
      LaneConstraint: {}
";

const LANE_BASE: &str = "\
format: 1
entities:
  - name: lamp-a
    prefab: lane-lamp.prefab.yaml
  - name: post
    components:
      Transform: {}
      LaneConstraint: {}
  - name: stone
    components:
      Transform: {}
";

const LANE_VARIANT: &str = "\
format: 1
base: lane-base.yaml
entities:
  - name: cart
    components:
      Transform: {}
      LaneConstraint: {}
  - name: lamp-b
    prefab: lane-lamp.prefab.yaml
";

fn lanes(tag: &str) -> (ScratchDir, Engine) {
    let dir = root(tag);
    for (file, text) in [
        ("lane-lamp.prefab.yaml", LANE_LAMP),
        ("lane-base.yaml", LANE_BASE),
        ("lane-variant.yaml", LANE_VARIANT),
    ] {
        std::fs::write(dir.join(file), text).unwrap();
    }
    let mut engine = plain(&dir).build().unwrap();
    load(&mut engine, "lane-variant.yaml").unwrap();
    (dir, engine)
}

fn break_lane(engine: &mut Engine, name: &str, edit: fn(&mut LaneConstraint)) {
    let id = id_of(engine, name);
    let world = engine.world_mut();
    let mut lane = world.get::<LaneConstraint>(id).unwrap().unwrap().clone();
    edit(&mut lane);
    world.insert(id, lane).unwrap();
}

fn lost_place(lane: &mut LaneConstraint) {
    lane.s = Some(f32::INFINITY);
}

/// Neither over the file, nor beside it, nor by force.
#[track_caller]
fn inherited_value_refused(engine: &mut Engine, root: &Path) {
    for (path, force) in [
        ("lane-variant.yaml", false),
        ("lane-new.yaml", false),
        ("lane-variant.yaml", true),
    ] {
        let refused = save_force(engine, path, force).unwrap_err();
        assert_eq!(refused.code.to_string(), "L1856", "{refused:?}");
        for said in ["`LaneConstraint`", "lane-base.yaml"] {
            assert!(
                refused.message.contains(said),
                "{said}: {}",
                refused.message
            );
        }
        assert_eq!(read(root, "lane-variant.yaml"), LANE_VARIANT);
        assert!(!root.join("lane-new.yaml").exists());
    }
}

#[test]
fn a_value_that_cannot_be_written_on_a_part_of_an_inherited_instance_refuses_the_save() {
    let (root, mut engine) = lanes("inherited-part");
    break_lane(&mut engine, "lamp-a/bulb", lost_place);
    inherited_value_refused(&mut engine, &root);
}

#[test]
fn a_value_that_cannot_be_written_on_an_inherited_entity_refuses_the_save() {
    let (root, mut engine) = lanes("inherited-plain");
    break_lane(&mut engine, "post", lost_place);
    inherited_value_refused(&mut engine, &root);
    let refused = save_force(&mut engine, "lane-variant.yaml", true).unwrap_err();
    assert!(!format!("{refused:?}").contains("L3062"), "{refused:?}");
}

#[test]
fn a_value_that_cannot_be_written_on_an_own_entity_keeps_the_scene_derived() {
    let (root, mut engine) = lanes("inherited-own");
    let count = engine.world_mut().query_ids::<(&Name,)>().count();
    break_lane(&mut engine, "cart", lost_place);
    break_lane(&mut engine, "lamp-b/bulb", lost_place);

    let response = engine
        .execute(Command::SceneSave(SceneSaveParams {
            path: "lane-variant.yaml".to_owned(),
            force: false,
        }))
        .unwrap();
    let ResponseBody::SceneSaved { diagnostics, .. } = response.body else {
        panic!("expected SceneSaved");
    };
    assert!(
        diagnostics.iter().any(|d| d.code.as_str() == "L1249"),
        "{diagnostics:?}"
    );
    for name in ["`cart`", "`lamp-b/bulb`"] {
        assert!(
            diagnostics
                .iter()
                .any(|d| d.code.as_str() == "L3062" && d.message.contains(name)),
            "{name}: {diagnostics:?}"
        );
    }
    let written = read(&root, "lane-variant.yaml");
    let scene = ludion_scene::parse(&written).unwrap();
    assert_eq!(scene.base.as_deref(), Some("lane-base.yaml"), "{written}");
    for entity in &scene.entities {
        let name = entity.name.as_deref().unwrap_or("");
        assert!(
            !["post", "stone"].contains(&name) && !name.starts_with("lamp-a"),
            "{written}"
        );
        assert!(entity.instance.is_none(), "{written}");
    }
    let mut again = plain(&root).build().unwrap();
    load(&mut again, "lane-variant.yaml").unwrap();
    assert_eq!(again.world_mut().query_ids::<(&Name,)>().count(), count);
}

#[test]
fn a_required_number_that_is_not_finite_on_an_own_entity_is_refused_unless_forced() {
    let (root, mut engine) = lanes("inherited-required");
    break_lane(&mut engine, "cart", |lane| lane.offset = f32::INFINITY);
    let refused = save_force(&mut engine, "lane-variant.yaml", false).unwrap_err();
    assert_eq!(refused.code.to_string(), "L3061", "{refused:?}");
    assert_eq!(read(&root, "lane-variant.yaml"), LANE_VARIANT);

    let response = engine
        .execute(Command::SceneSave(SceneSaveParams {
            path: "lane-variant.yaml".to_owned(),
            force: true,
        }))
        .unwrap();
    let ResponseBody::SceneSaved { diagnostics, .. } = response.body else {
        panic!("expected SceneSaved");
    };
    assert_eq!(diagnostics[0].severity, Severity::Error, "{diagnostics:?}");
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
    // The restored world is the saved file, so the reload has nothing to discard.
    reload(&mut engine, "sbase.yaml").unwrap();

    let own = id_of(&mut engine, "crate");
    set_component(&mut engine, own, "Transform", moved());
    engine.execute(Command::CheckpointCapture(slot())).unwrap();
    engine.execute(Command::CheckpointRestore(slot())).unwrap();
    step(&mut engine, 1);
    let refused = reload(&mut engine, "sbase.yaml").unwrap_err();
    assert_eq!(refused.code.to_string(), "L1859");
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
    save(&mut engine, "svariant.yaml").unwrap();
    assert_eq!(read(&root, "svariant.yaml"), SVARIANT);
    save_force(&mut engine, "svariant.yaml", true).unwrap();
    assert_eq!(read(&root, "svariant.yaml"), SVARIANT);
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
}

#[test]
fn a_restore_over_another_based_scene_does_not_flatten() {
    let root = save_root("lost-restore");
    let mut engine = restored_over_another(&root, &[]);
    save(&mut engine, "svariant.yaml").unwrap();
    assert_eq!(read(&root, "svariant.yaml"), SVARIANT);
    save_force(&mut engine, "svariant.yaml", true).unwrap();
    assert_eq!(read(&root, "svariant.yaml"), SVARIANT);
}

#[test]
fn a_restore_with_no_scene_path_does_not_replace_a_known_base() {
    let root = save_root("lost-restore-base");
    let mut engine = restored_over_another(&root, &["sbase.yaml"]);
    refused(&mut engine, &root, "sbase.yaml", false, CYCLE);
    refused(&mut engine, &root, "sbase.yaml", true, CYCLE);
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
    save(&mut engine, "svariant.yaml").unwrap();
    assert_eq!(read(&root, "svariant.yaml"), SVARIANT);
    refused(&mut engine, &root, "sbase.yaml", false, CYCLE);
    refused(&mut engine, &root, "sbase.yaml", true, CYCLE);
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
    save(&mut engine, "svariant.yaml").unwrap();
    assert_eq!(read(&root, "svariant.yaml"), SVARIANT);
    refused(&mut engine, &root, "sbase.yaml", false, CYCLE);
    refused(&mut engine, &root, "sbase.yaml", true, CYCLE);
}

#[test]
fn a_deleted_scene_is_still_known_after_a_restore() {
    let root = save_root("lost-deleted-restore");
    let mut engine = restored_over_another(&root, &[]);
    std::fs::remove_file(root.join("svariant.yaml")).unwrap();
    save(&mut engine, "svariant.yaml").unwrap();
    assert_eq!(read(&root, "svariant.yaml"), SVARIANT);
    refused(&mut engine, &root, "sbase.yaml", false, CYCLE);
}

#[test]
fn a_base_named_only_on_disk_is_walked_with_the_scene_path_kept() {
    let root = save_root("lost-disk-walk");
    let mut engine = restarted_after(&root, |engine| rebase_behind_the_session(&root, engine));
    refused(&mut engine, &root, "t.yaml", false, CYCLE);
    refused(&mut engine, &root, "t.yaml", true, CYCLE);
}

#[test]
fn a_base_named_only_on_disk_is_walked_with_no_scene_path() {
    let root = save_root("lost-disk-walk-pathless");
    let mut engine = restored_after(&root, |engine| rebase_behind_the_session(&root, engine));
    refused(&mut engine, &root, "t.yaml", false, CYCLE);
}

#[test]
fn a_full_copy_the_session_wrote_saves_again() {
    let root = save_root("copy-again");
    let mut engine = restarted_between(&root, &["svariant.yaml"], change_base);
    save_force(&mut engine, "new.yaml", true).unwrap();
    let eye = id_of(&mut engine, "eye");
    set_component(&mut engine, eye, "Transform", moved());
    save(&mut engine, "new.yaml").unwrap();
    assert_eq!(read(&root, "svariant.yaml"), SVARIANT);

    let edited = format!("# by hand\n{}", read(&root, "new.yaml"));
    std::fs::write(root.join("new.yaml"), edited).unwrap();
    refused(&mut engine, &root, "new.yaml", false, "L3058");
}

#[test]
fn a_plain_scene_the_session_only_loaded_is_not_a_full_copy() {
    let root = save_root("copy-loaded");
    let mut engine = restarted_between(&root, &["main.yaml", "svariant.yaml"], change_base);
    refused(&mut engine, &root, "main.yaml", false, BASE_LOST);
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
    let mut engine = restarted_between(&root, &["b.yaml", "svariant.yaml"], change_base);
    save_force(&mut engine, "new.yaml", true).unwrap();
    refused(&mut engine, &root, "new.yaml", false, BASE_LOST);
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
    let mut engine = restored_between(&root, "chain.yaml", change_base);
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
}

// ───────────────────────────── the record rebuilt after a restore ──────────────────────────────

/// Changes an entity of the base on disk.
fn change_base(root: &Path) {
    let edited = SBASE.replace("  - name: hud\n", "  - name: hud2\n");
    assert_ne!(edited, SBASE);
    std::fs::write(root.join("sbase.yaml"), edited).unwrap();
}

/// The base changes on disk, so no text the session knows flattens to its scene any more.
fn rebase_on_disk(root: &Path) {
    let edited = SBASE.replace(
        "  - name: hud\n",
        "  - name: extra\n    components:\n      Transform: {}\n  - name: hud\n",
    );
    assert_ne!(edited, SBASE);
    std::fs::write(root.join("sbase.yaml"), edited).unwrap();
}

/// [`restarted`], with `between` run on the content root and the sidecar after the snapshot.
fn restarted_between(root: &Path, scenes: &[&str], between: impl FnOnce(&Path)) -> Engine {
    let sidecar = root.join("session.json");
    let mut first = plain(root).build().unwrap();
    first.set_scene_session_file(Some(sidecar.clone()));
    for scene in scenes {
        load(&mut first, scene).unwrap();
    }
    let taken = snapshot(&mut first);
    let mut second = plain(root).build().unwrap();
    between(root);
    restore(&mut second, taken);
    second.adopt_scene_session(&sidecar).unwrap();
    second
}

/// [`restored_after`], with `between` run on the content root before the restore.
fn restored_between(root: &Path, scene: &str, between: impl FnOnce(&Path)) -> Engine {
    let mut engine = plain(root).build().unwrap();
    load(&mut engine, scene).unwrap();
    let taken = snapshot(&mut engine);
    load(&mut engine, "variant.yaml").unwrap();
    between(root);
    restore(&mut engine, taken);
    engine
}

/// The record of a fresh load of `svariant.yaml`.
fn fresh_record(root: &Path) -> serde_json::Value {
    let mut engine = plain(root).build().unwrap();
    load(&mut engine, "svariant.yaml").unwrap();
    describe(&mut engine)["scene_base"].clone()
}

#[track_caller]
fn saves_derived(engine: &mut Engine, root: &Path) {
    let expected = fresh_record(root);
    save(engine, "svariant.yaml").unwrap();
    assert_eq!(read(root, "svariant.yaml"), SVARIANT);
    assert_eq!(describe(engine)["scene_base"], expected);
}

#[test]
fn a_restart_rebuilds_the_record() {
    let root = save_root("rebuild-restart");
    let mut engine = restarted(&root, &["svariant.yaml"]);
    saves_derived(&mut engine, &root);
}

#[test]
fn a_restore_over_another_based_scene_rebuilds_the_record() {
    let root = save_root("rebuild-restore");
    let mut engine = restored_over_another(&root, &[]);
    saves_derived(&mut engine, &root);
}

/// A session with a slot of `svariant.yaml`, switched to another based scene.
fn switched_away(root: &Path, engine: &mut Engine) {
    load(engine, "svariant.yaml").unwrap();
    engine
        .execute(Command::CheckpointCapture(slot_a()))
        .unwrap();
    engine
        .world_mut()
        .resource_mut::<SceneSwitch>()
        .unwrap()
        .request("sub/target.yaml".to_owned(), "gate".to_owned(), Vec::new());
    step(engine, 1);
    assert!(names(engine).contains(&"gate".to_owned()));
    assert!(root.join("sbase.yaml").exists());
}

fn slot_a() -> CheckpointNameParams {
    CheckpointNameParams {
        name: "a".to_owned(),
    }
}

fn slotted(root: &Path) -> Engine {
    plain(root)
        .checkpoints(ludion_engine::CheckpointConfig::default())
        .build()
        .unwrap()
}

#[test]
fn a_checkpoint_of_another_scene_rebuilds_the_record() {
    let root = save_root("rebuild-checkpoint");
    let mut engine = slotted(&root);
    switched_away(&root, &mut engine);
    engine
        .execute(Command::CheckpointRestore(slot_a()))
        .unwrap();
    step(&mut engine, 1);
    saves_derived(&mut engine, &root);
}

#[test]
fn a_checkpoint_a_game_restored_rebuilds_the_record_before_the_next_command() {
    let root = save_root("rebuild-checkpoint-game");
    let mut engine = slotted(&root);
    switched_away(&root, &mut engine);
    engine
        .world_mut()
        .resource_mut::<ludion_engine::Checkpoints>()
        .unwrap()
        .restore("a");
    step(&mut engine, 1);
    assert!(names(&mut engine).contains(&"crate".to_owned()));
    saves_derived(&mut engine, &root);
}

#[test]
fn a_scene_path_that_names_another_scene_gets_no_record() {
    let root = save_root("rebuild-other-path");
    let mut engine = restarted_between(&root, &["variant.yaml", "svariant.yaml"], |root| {
        let file = root.join("session.json");
        let mut doc: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(doc["path"], "svariant.yaml");
        doc["path"] = "variant.yaml".into();
        std::fs::write(&file, doc.to_string()).unwrap();
    });
    refused(&mut engine, &root, "svariant.yaml", false, BASE_LOST);
}

#[test]
fn a_base_changed_on_disk_refuses_a_restarted_save() {
    let root = save_root("rebased-restart");
    let mut engine = restarted_between(&root, &["svariant.yaml"], rebase_on_disk);
    refused(&mut engine, &root, "svariant.yaml", false, BASE_LOST);
    forced_flat(&mut engine, &root, "svariant.yaml");
}

#[test]
fn a_base_changed_on_disk_refuses_a_restored_save() {
    let root = save_root("rebased-restore");
    let mut engine = restored_between(&root, "svariant.yaml", rebase_on_disk);
    refused(&mut engine, &root, "svariant.yaml", false, BASE_LOST);
    forced_flat(&mut engine, &root, "svariant.yaml");
}

#[test]
fn a_recording_that_restores_replays_with_the_base_deleted() {
    let root = save_root("rebuild-replay");
    let sink = SharedSink::default();
    let mut engine = plain(&root).build().unwrap();
    load(&mut engine, "svariant.yaml").unwrap();
    let mut live = vec![(engine.frame(), engine.world_hash().unwrap())];
    engine.set_recording(sink.clone()).unwrap();
    let taken = snapshot(&mut engine);
    run_to(&mut engine, 3, &mut live);
    restore(&mut engine, taken);
    run_to(&mut engine, 3, &mut live);
    engine.stop_recording().unwrap();
    let bytes = sink.0.lock().unwrap().clone();

    std::fs::remove_file(root.join("sbase.yaml")).unwrap();
    let mut replayed = Trace::new();
    ludion_engine::replay_with(plain(&root), &bytes, &root, |engine, frame| {
        replayed.push((frame, engine.world_hash()?));
        Ok(std::ops::ControlFlow::Continue(()))
    })
    .unwrap();
    assert_eq!(replayed.last(), live.last());
}

#[derive(Default, Clone, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
struct Save {}

fn suspending(root: &Path) -> Engine {
    plain(root)
        .profile::<Save>()
        .persist_profile()
        .run_save()
        .build()
        .unwrap()
}

#[test]
fn a_resumed_based_run_rebuilds_the_record() {
    let root = save_root("rebuild-resume");
    let mut first = suspending(&root);
    load(&mut first, "svariant.yaml").unwrap();
    first
        .world_mut()
        .resource_mut::<ludion_engine::RunSave>()
        .unwrap()
        .suspend();
    step(&mut first, 1);
    drop(first);

    let mut engine = suspending(&root);
    load(&mut engine, "main.yaml").unwrap();
    engine
        .world_mut()
        .resource_mut::<ludion_engine::RunSave>()
        .unwrap()
        .resume();
    step(&mut engine, 1);
    assert!(engine.run_save_error().is_none());
    saves_derived(&mut engine, &root);
}

#[test]
fn a_playback_whose_return_scene_fails_leaves_a_record() {
    let root = save_root("rebuild-playback");
    let game = || {
        plain(&root)
            .profile::<Save>()
            .persist_profile()
            .run_recordings(ludion_engine::RunRecordingConfig::default())
            .replay_playback(ludion_engine::ReplayPlaybackConfig::default())
            .build()
            .unwrap()
    };
    let mut recorder = game();
    load(&mut recorder, "main.yaml").unwrap();
    recorder
        .world_mut()
        .resource_mut::<ludion_engine::RunRecording>()
        .unwrap()
        .start("p");
    for _ in 0..3 {
        recorder.advance_live();
    }
    recorder
        .world_mut()
        .resource_mut::<ludion_engine::RunRecording>()
        .unwrap()
        .stop();
    recorder.advance_live();
    drop(recorder);
    std::fs::write(root.join("back.yaml"), "not a scene\n").unwrap();

    let mut engine = game();
    load(&mut engine, "svariant.yaml").unwrap();
    engine
        .world_mut()
        .resource_mut::<ludion_engine::ReplayPlayback>()
        .unwrap()
        .play("p", "back.yaml");
    engine.advance_live();
    let playback = engine
        .world()
        .resource::<ludion_engine::ReplayPlayback>()
        .unwrap();
    assert_eq!(engine.playing(), Some("p"), "{:?}", playback.last_outcome());
    while engine.playing().is_some() {
        engine.advance_live();
    }
    assert_eq!(engine.playing(), None);
    saves_derived(&mut engine, &root);
}

// ───────────────────────────── the own-edits mark across a restore ─────────────────────────────

/// The base changes on disk and is reloaded: applied over an unedited world, refused over edits.
#[track_caller]
fn base_reloads(engine: &mut Engine, root: &Path) {
    rebase_on_disk(root);
    reload(engine, "sbase.yaml").unwrap();
    assert!(names(engine).contains(&"extra".to_owned()));
}

#[track_caller]
fn base_reload_refused(engine: &mut Engine, root: &Path) {
    rebase_on_disk(root);
    let refused = reload(engine, "sbase.yaml").unwrap_err();
    assert_eq!(refused.code.to_string(), "L1859");
}

fn edit_crate(engine: &mut Engine) {
    let own = id_of(engine, "crate");
    set_component(engine, own, "Transform", moved());
}

fn crate_is_moved(engine: &mut Engine) -> bool {
    let own = id_of(engine, "crate");
    let transform = engine
        .world()
        .get::<ludion_engine::Transform>(own)
        .unwrap()
        .unwrap();
    transform.translation == [9.0, 9.0, 9.0]
}

#[test]
fn an_unedited_snapshot_restores_unedited() {
    let root = save_root("mark-snapshot");
    let mut engine = restored_between(&root, "svariant.yaml", |_| {});
    base_reloads(&mut engine, &root);
}

#[test]
fn an_unedited_checkpoint_restores_unedited() {
    let root = save_root("mark-checkpoint");
    let mut engine = slotted(&root);
    switched_away(&root, &mut engine);
    engine
        .execute(Command::CheckpointRestore(slot_a()))
        .unwrap();
    step(&mut engine, 1);
    base_reloads(&mut engine, &root);
}

#[test]
fn an_unedited_session_stays_unedited_across_a_restart() {
    let root = save_root("mark-restart");
    let mut engine = restarted(&root, &["svariant.yaml"]);
    base_reloads(&mut engine, &root);
}

#[test]
fn a_restored_edit_is_still_an_edit() {
    let root = save_root("mark-edited");
    let mut engine = restored_after(&root, |engine| {
        load(engine, "svariant.yaml").unwrap();
        edit_crate(engine);
    });
    base_reload_refused(&mut engine, &root);
    assert!(crate_is_moved(&mut engine));
}

#[test]
fn a_slot_older_than_a_save_is_an_edit() {
    let root = save_root("mark-older-slot");
    let mut engine = slotted(&root);
    load(&mut engine, "svariant.yaml").unwrap();
    engine
        .execute(Command::CheckpointCapture(slot_a()))
        .unwrap();
    edit_crate(&mut engine);
    save(&mut engine, "svariant.yaml").unwrap();
    engine
        .execute(Command::CheckpointRestore(slot_a()))
        .unwrap();
    step(&mut engine, 1);
    base_reload_refused(&mut engine, &root);
}

#[test]
fn a_missing_or_unreadable_mark_means_edits() {
    for (case, mark) in [None, Some(serde_json::json!(5)), Some("xyz".into())]
        .into_iter()
        .enumerate()
    {
        let root = save_root(&format!("mark-doubt-{case}"));
        let mut engine = plain(&root).build().unwrap();
        load(&mut engine, "svariant.yaml").unwrap();
        let mut taken = snapshot(&mut engine);
        let fields = taken.as_object_mut().unwrap();
        match mark {
            Some(mark) => drop(fields.insert("base_unedited".to_owned(), mark)),
            None => drop(fields.remove("base_unedited")),
        }
        load(&mut engine, "variant.yaml").unwrap();
        restore(&mut engine, taken);
        base_reload_refused(&mut engine, &root);
    }
}

#[test]
fn only_a_snapshot_of_a_based_scene_carries_the_mark() {
    let root = save_root("mark-where");
    let mut engine = plain(&root).build().unwrap();
    load(&mut engine, "svariant.yaml").unwrap();
    assert!(snapshot(&mut engine)["base_unedited"].is_string());
    let sink = SharedSink::default();
    engine.set_recording(sink.clone()).unwrap();
    step(&mut engine, 1);
    engine.stop_recording().unwrap();
    let bytes = sink.0.lock().unwrap().clone();
    let reader = ludion_protocol::replay::ReplayReader::new(&bytes).unwrap();
    let keyframe = reader.seek(FrameIndex::new(0)).unwrap().keyframe.unwrap().1;
    assert!(keyframe.get("entities").is_some() && keyframe.get("base_unedited").is_none());
    assert!(keyframe.get("base_scene").is_none());
    assert!(keyframe.get("loaded").is_none());
    load(&mut engine, "main.yaml").unwrap();
    let taken = snapshot(&mut engine);
    assert!(taken.get("base_unedited").is_none());
    assert_eq!(taken["base_scene"], "main.yaml");
    let sink = SharedSink::default();
    engine.set_recording(sink.clone()).unwrap();
    step(&mut engine, 1);
    engine.stop_recording().unwrap();
    let bytes = sink.0.lock().unwrap().clone();
    let reader = ludion_protocol::replay::ReplayReader::new(&bytes).unwrap();
    let keyframe = reader.seek(engine.frame()).unwrap().keyframe.unwrap().1;
    assert!(keyframe.get("entities").is_some() && keyframe.get("base_unedited").is_none());
    assert!(keyframe.get("base_scene").is_none());
}

fn filing(root: &Path, drift: ludion_engine::DiskDrift) -> Engine {
    plain(root)
        .profile::<Save>()
        .persist_profile()
        .run_save()
        .checkpoints(ludion_engine::CheckpointConfig { max_slots: 2 })
        .checkpoint_disk_drift(drift)
        .build()
        .unwrap()
}

/// Every player file the engine writes from `engine`, as text.
fn player_files(engine: &mut Engine, root: &Path) -> Vec<String> {
    let checkpoints = |engine: &mut Engine, ask: fn(&mut ludion_engine::Checkpoints)| {
        ask(engine
            .world_mut()
            .resource_mut::<ludion_engine::Checkpoints>()
            .unwrap());
        step(engine, 1);
    };
    checkpoints(engine, |c| c.capture("a"));
    checkpoints(engine, |c| c.persist("a"));
    checkpoints(engine, |c| c.persist_file("one", "one"));
    checkpoints(engine, |c| c.persist_slot_file("two", "a", "two"));
    engine
        .world_mut()
        .resource_mut::<ludion_engine::RunSave>()
        .unwrap()
        .suspend();
    step(engine, 1);
    [
        "save/checkpoint.json",
        "save/checkpoints/one.json",
        "save/checkpoints/two.json",
        "save/suspend.json",
    ]
    .map(|file| read(root, file))
    .to_vec()
}

#[test]
fn the_mark_reaches_no_player_file() {
    use ludion_engine::{DiskDrift, RestoreOutcome};
    for (tag, restored) in [("mark-files", false), ("mark-files-restored", true)] {
        for (drift, scene) in [
            (DiskDrift::Refuse, "svariant.yaml"),
            (DiskDrift::Migrate, "svariant.yaml"),
            (DiskDrift::Refuse, "flat.yaml"),
            (DiskDrift::Migrate, "flat.yaml"),
        ] {
            let root = flat_root(&format!("{tag}-{drift:?}-{scene}"));
            let mut engine = filing(&root, drift);
            load(&mut engine, scene).unwrap();
            if restored {
                let taken = snapshot(&mut engine);
                assert_eq!(taken["base_unedited"].is_string(), scene == "svariant.yaml");
                assert_eq!(taken["base_scene"], scene);
                restore(&mut engine, taken);
            }
            for text in player_files(&mut engine, &root) {
                assert!(!text.contains("base_unedited"), "{text}");
                assert!(!text.contains("base_scene"), "{text}");
                assert!(!text.contains("\"loaded\""), "{text}");
            }
            drop(engine);
            for file in [None, Some("one"), Some("two")] {
                let mut engine = filing(&root, drift);
                let checkpoints = engine
                    .world_mut()
                    .resource_mut::<ludion_engine::Checkpoints>()
                    .unwrap();
                match file {
                    Some(file) => checkpoints.load_file(file),
                    None => checkpoints.load_disk(),
                }
                engine.advance_live();
                let checkpoints = engine
                    .world()
                    .resource::<ludion_engine::Checkpoints>()
                    .unwrap();
                let outcome = checkpoints.last_restore();
                assert!(
                    !matches!(outcome, Some(RestoreOutcome::Refused { .. })),
                    "{file:?} {outcome:?}"
                );
                assert!(names(&mut engine).contains(&"crate".to_owned()), "{file:?}");
            }
            let mut engine = filing(&root, drift);
            engine
                .world_mut()
                .resource_mut::<ludion_engine::RunSave>()
                .unwrap()
                .resume();
            engine.advance_live();
            assert!(engine.run_save_error().is_none());
            assert!(names(&mut engine).contains(&"crate".to_owned()));
        }
    }
}

// ───────────────────────────── one text, several scenes ────────────────────────────────────────
// The world names its record's scene, or there is none: no other scene of the same text is asked.

/// A scene that adds nothing to its base, so both flatten to one text.
const TOP: &str = "format: 1\nbase: svariant.yaml\nentities: []\n";

fn top_root(tag: &str) -> ScratchDir {
    let dir = save_root(tag);
    std::fs::write(dir.join("top.yaml"), TOP).unwrap();
    dir
}

/// A snapshot as a build that names no scene in it would have taken.
fn unnamed(mut snapshot: serde_json::Value) -> serde_json::Value {
    snapshot.as_object_mut().unwrap().remove("base_scene");
    snapshot
}

fn loaded(root: &Path, scenes: &[&str]) -> Engine {
    let mut engine = plain(root).build().unwrap();
    for scene in scenes {
        load(&mut engine, scene).unwrap();
    }
    engine
}

/// An unforced save is refused, whichever way, and the files stay.
#[track_caller]
fn save_refused(engine: &mut Engine, root: &Path, path: &str) {
    let files = || ["top.yaml", "svariant.yaml", "sbase.yaml"].map(|file| read(root, file));
    let before = files();
    let code = save(engine, path).map_err(|d| d.code.to_string());
    assert!(
        matches!(&code, Err(code) if code == BASE_LOST || code == CYCLE),
        "{path}: {code:?}"
    );
    assert_eq!(files(), before, "{path}");
}

fn add_entity(engine: &mut Engine) {
    engine
        .execute(Command::EntitySpawn(EntitySpawnParams {
            name: Some("added".to_owned()),
            components: [("Transform".to_owned(), moved())].into_iter().collect(),
            presentation: false,
        }))
        .unwrap();
}

#[test]
fn a_snapshot_that_names_no_scene_restores_without_a_record() {
    let root = top_root("one-text-none");
    let mut engine = loaded(&root, &["svariant.yaml", "top.yaml"]);
    let taken = unnamed(snapshot(&mut engine));
    load(&mut engine, "variant.yaml").unwrap();
    restore(&mut engine, taken);
    save_refused(&mut engine, &root, "top.yaml");
    save_refused(&mut engine, &root, "svariant.yaml");
}

#[test]
fn a_snapshot_that_names_no_scene_drops_the_held_record() {
    let root = top_root("one-text-held");
    let mut engine = loaded(&root, &["top.yaml"]);
    let taken = unnamed(snapshot(&mut engine));
    load(&mut engine, "svariant.yaml").unwrap();
    restore(&mut engine, taken);
    save_refused(&mut engine, &root, "top.yaml");
    save_refused(&mut engine, &root, "svariant.yaml");
}

#[test]
fn a_slot_of_a_scene_saved_since_takes_that_scenes_record() {
    let root = top_root("one-text-slot");
    let mut engine = slotted(&root);
    load(&mut engine, "svariant.yaml").unwrap();
    load(&mut engine, "top.yaml").unwrap();
    capture_slot(&mut engine);
    add_entity(&mut engine);
    save(&mut engine, "top.yaml").unwrap();
    switch_away(&mut engine);
    restore_slot(&mut engine);
    save(&mut engine, "top.yaml").unwrap();
    assert_eq!(read(&root, "top.yaml"), TOP);
}

#[test]
fn a_resumed_run_takes_the_record_of_the_scene_it_names() {
    let root = top_root("one-text-resume");
    let mut first = suspending(&root);
    load(&mut first, "top.yaml").unwrap();
    first
        .world_mut()
        .resource_mut::<ludion_engine::RunSave>()
        .unwrap()
        .suspend();
    step(&mut first, 1);
    drop(first);

    let mut engine = suspending(&root);
    load(&mut engine, "svariant.yaml").unwrap();
    engine
        .world_mut()
        .resource_mut::<ludion_engine::RunSave>()
        .unwrap()
        .resume();
    step(&mut engine, 1);
    assert!(engine.run_save_error().is_none());
    save(&mut engine, "top.yaml").unwrap();
    assert_eq!(read(&root, "top.yaml"), TOP);
    save_refused(&mut engine, &root, "svariant.yaml");
}

#[test]
fn a_held_record_of_another_scene_gives_way_to_the_path() {
    // A named scene in the document does not outweigh the path.
    for named in [None, Some("svariant.yaml")] {
        let root = top_root(&format!("one-text-adopt-{}", named.is_some()));
        let sidecar = root.join("session.json");
        let mut first = plain(&root).build().unwrap();
        first.set_scene_session_file(Some(sidecar.clone()));
        load(&mut first, "top.yaml").unwrap();
        let mut taken = unnamed(snapshot(&mut first));
        if let Some(named) = named {
            taken["base_scene"] = named.into();
        }
        let mut engine = loaded(&root, &["svariant.yaml"]);
        restore(&mut engine, taken);
        engine.adopt_scene_session(&sidecar).unwrap();
        save(&mut engine, "top.yaml").unwrap();
        assert_eq!(read(&root, "top.yaml"), TOP);
        save_refused(&mut engine, &root, "svariant.yaml");
    }
}

#[test]
fn a_snapshot_names_the_scene_its_record_is_of() {
    let root = top_root("named-scene");
    let mut engine = loaded(&root, &["svariant.yaml", "top.yaml"]);
    let taken = snapshot(&mut engine);
    assert_eq!(taken["base_scene"], "top.yaml");
    load(&mut engine, "variant.yaml").unwrap();
    restore(&mut engine, taken);
    save(&mut engine, "top.yaml").unwrap();
    assert_eq!(read(&root, "top.yaml"), TOP);
    refused(&mut engine, &root, "svariant.yaml", false, CYCLE);
}

#[test]
fn a_copy_saved_beside_a_scene_does_not_cost_it_the_record() {
    for elsewhere in [false, true] {
        let root = save_root(&format!("named-copy-{elsewhere}"));
        let mut engine = loaded(&root, &["svariant.yaml"]);
        save(&mut engine, "copy.yaml").unwrap();
        let taken = snapshot(&mut engine);
        edit_crate(&mut engine);
        if elsewhere {
            load(&mut engine, "variant.yaml").unwrap();
        }
        restore(&mut engine, taken);
        saves_derived(&mut engine, &root);
    }
}

#[test]
fn a_named_scene_saved_since_keeps_its_own_record() {
    let root = save_root("named-changed");
    let mut engine = loaded(&root, &["svariant.yaml"]);
    save(&mut engine, "copy.yaml").unwrap();
    let copy = read(&root, "copy.yaml");
    let taken = snapshot(&mut engine);
    add_entity(&mut engine);
    save(&mut engine, "svariant.yaml").unwrap();
    load(&mut engine, "variant.yaml").unwrap();
    restore(&mut engine, taken);
    saves_derived(&mut engine, &root);
    assert_eq!(read(&root, "copy.yaml"), copy);
}

#[test]
fn a_named_scene_that_cannot_be_used_gives_no_record() {
    use serde_json::json;
    let names = [json!("nope.yaml"), json!("../svariant.yaml"), json!(5)];
    for (case, name) in names.into_iter().enumerate() {
        let root = save_root(&format!("named-unusable-{case}"));
        let mut engine = loaded(&root, &["svariant.yaml"]);
        let mut taken = snapshot(&mut engine);
        taken["base_scene"] = name.clone();
        load(&mut engine, "variant.yaml").unwrap();
        restore(&mut engine, taken);
        refused(&mut engine, &root, "svariant.yaml", false, BASE_LOST);
    }
}

#[test]
fn a_restart_of_a_based_scene_with_its_base_loaded_still_saves() {
    let root = save_root("ordinary-restart");
    let mut engine = restarted(&root, &["sbase.yaml", "svariant.yaml"]);
    saves_derived(&mut engine, &root);
    base_reloads(&mut engine, &root);

    let root = top_root("ordinary-restart-top");
    let mut engine = restarted(&root, &["svariant.yaml", "top.yaml"]);
    save(&mut engine, "top.yaml").unwrap();
    assert_eq!(read(&root, "top.yaml"), TOP);
    base_reloads(&mut engine, &root);
}

#[test]
fn each_refusal_of_a_lost_record_says_how_to_get_it_back() {
    let root = top_root("refusal-help");
    let help = |engine: &mut Engine, path: &str| {
        let refused = save(engine, path).unwrap_err();
        let help = refused.help.clone().unwrap_or_default();
        assert!(help.contains("`scene.load`"), "{path}: {help}");
        assert!(help.contains("by its path"), "{path}: {help}");
        assert!(help.contains("another name"), "{path}: {help}");
        refused.code.to_string()
    };
    // A layer of the scene the session holds a record of.
    let mut engine = loaded(&root, &["svariant.yaml"]);
    assert_eq!(help(&mut engine, "sbase.yaml"), CYCLE);
    // A derived scene, from a plain one.
    load(&mut engine, "main.yaml").unwrap();
    assert_eq!(help(&mut engine, "svariant.yaml"), BASE_LOST);
    // A base, from a world that names no scene.
    load(&mut engine, "top.yaml").unwrap();
    load(&mut engine, "svariant.yaml").unwrap();
    let taken = unnamed(snapshot(&mut engine));
    restore(&mut engine, taken);
    assert_eq!(help(&mut engine, "sbase.yaml"), BASE_LOST);
}

#[test]
fn a_restart_right_after_a_slot_restore_keeps_the_record() {
    let root = save_root("restart-after-slot");
    let mut engine = slotted(&root);
    load(&mut engine, "svariant.yaml").unwrap();
    engine
        .execute(Command::CheckpointCapture(slot_a()))
        .unwrap();
    // Ticks without a command: one would rebuild the record before the restart.
    engine
        .world_mut()
        .resource_mut::<SceneSwitch>()
        .unwrap()
        .request("sub/target.yaml".to_owned(), "gate".to_owned(), Vec::new());
    engine.advance_live();
    engine
        .world_mut()
        .resource_mut::<ludion_engine::Checkpoints>()
        .unwrap()
        .restore("a");
    engine.advance_live();
    engine
        .world_mut()
        .resource_mut::<SceneSwitch>()
        .unwrap()
        .restart(Vec::new());
    engine.advance_live();
    assert!(names(&mut engine).contains(&"crate".to_owned()));
    saves_derived(&mut engine, &root);
}

#[test]
fn an_edit_before_the_session_is_adopted_stays_an_edit() {
    let root = save_root("mark-adopt-edit");
    let sidecar = root.join("session.json");
    let mut first = plain(&root).build().unwrap();
    first.set_scene_session_file(Some(sidecar.clone()));
    load(&mut first, "svariant.yaml").unwrap();
    let taken = snapshot(&mut first);
    let mut engine = plain(&root).build().unwrap();
    restore(&mut engine, taken);
    edit_crate(&mut engine);
    engine.adopt_scene_session(&sidecar).unwrap();
    base_reload_refused(&mut engine, &root);
}

/// `svariant.yaml` known, and `top.yaml` saved with an entity since `taken` was made of it, then
/// loaded again: the session no longer holds the text that world came from.
fn saved_and_loaded_since(root: &Path) -> (Engine, serde_json::Value) {
    let mut engine = slotted(root);
    load(&mut engine, "svariant.yaml").unwrap();
    load(&mut engine, "top.yaml").unwrap();
    let taken = snapshot(&mut engine);
    add_entity(&mut engine);
    save(&mut engine, "top.yaml").unwrap();
    load(&mut engine, "top.yaml").unwrap();
    (engine, taken)
}

/// The world holds no record of `top.yaml`, so no record at all: the file keeps what it has.
#[track_caller]
fn top_is_kept(engine: &mut Engine, root: &Path) {
    let saved = read(root, "top.yaml");
    refused(engine, root, "top.yaml", false, BASE_LOST);
    assert_eq!(read(root, "top.yaml"), saved);
}

fn switch_away(engine: &mut Engine) {
    engine
        .world_mut()
        .resource_mut::<SceneSwitch>()
        .unwrap()
        .request("sub/target.yaml".to_owned(), "gate".to_owned(), Vec::new());
    step(engine, 1);
}

fn capture_slot(engine: &mut Engine) {
    engine
        .execute(Command::CheckpointCapture(slot_a()))
        .unwrap();
}

fn restore_slot(engine: &mut Engine) {
    engine
        .execute(Command::CheckpointRestore(slot_a()))
        .unwrap();
    step(engine, 1);
}

#[test]
fn a_record_that_was_lost_stays_lost_through_another_snapshot() {
    let root = top_root("lost-snapshot");
    let (mut engine, taken) = saved_and_loaded_since(&root);
    load(&mut engine, "variant.yaml").unwrap();
    restore(&mut engine, taken);
    top_is_kept(&mut engine, &root);
    let again = snapshot(&mut engine);
    assert_eq!(again.get("base_scene"), None);
    restore(&mut engine, again);
    top_is_kept(&mut engine, &root);
}

#[test]
fn a_record_lost_by_a_slot_restore_stays_lost_through_a_snapshot() {
    let root = top_root("lost-slot");
    let mut engine = slotted(&root);
    load(&mut engine, "svariant.yaml").unwrap();
    load(&mut engine, "top.yaml").unwrap();
    capture_slot(&mut engine);
    add_entity(&mut engine);
    save(&mut engine, "top.yaml").unwrap();
    switch_to(&mut engine, "top.yaml", "eye");
    switch_away(&mut engine);
    restore_slot(&mut engine);
    let again = snapshot(&mut engine);
    restore(&mut engine, again);
    top_is_kept(&mut engine, &root);
}

#[test]
fn a_slot_captured_after_a_restore_names_the_restored_scene() {
    for saved in [false, true] {
        let root = top_root(&format!("slot-after-restore-{saved}"));
        let mut engine = slotted(&root);
        load(&mut engine, "svariant.yaml").unwrap();
        load(&mut engine, "top.yaml").unwrap();
        let taken = snapshot(&mut engine);
        restore(&mut engine, taken);
        capture_slot(&mut engine);
        if saved {
            load(&mut engine, "top.yaml").unwrap();
            let taken = snapshot(&mut engine);
            restore(&mut engine, taken);
            capture_slot(&mut engine);
            add_entity(&mut engine);
            save_force(&mut engine, "top.yaml", true).unwrap();
            switch_to(&mut engine, "top.yaml", "eye");
        }
        switch_away(&mut engine);
        restore_slot(&mut engine);
        if saved {
            top_is_kept(&mut engine, &root);
        } else {
            save(&mut engine, "top.yaml").unwrap();
            assert_eq!(read(&root, "top.yaml"), TOP);
        }
    }
}

#[test]
fn a_run_suspended_without_a_scene_path_resumes_without_a_record() {
    let root = top_root("lost-resume");
    let mut first = suspending(&root);
    load(&mut first, "svariant.yaml").unwrap();
    load(&mut first, "top.yaml").unwrap();
    let taken = snapshot(&mut first);
    restore(&mut first, taken);
    first
        .world_mut()
        .resource_mut::<ludion_engine::RunSave>()
        .unwrap()
        .suspend();
    step(&mut first, 1);
    drop(first);

    let mut engine = suspending(&root);
    load(&mut engine, "top.yaml").unwrap();
    add_entity(&mut engine);
    save(&mut engine, "top.yaml").unwrap();
    load(&mut engine, "svariant.yaml").unwrap();
    engine
        .world_mut()
        .resource_mut::<ludion_engine::RunSave>()
        .unwrap()
        .resume();
    step(&mut engine, 1);
    assert!(engine.run_save_error().is_none());
    top_is_kept(&mut engine, &root);
}

#[test]
fn a_slot_captured_before_the_record_was_rebuilt_names_the_right_scene() {
    let root = top_root("slot-before-rebuild");
    let mut engine = plain(&root)
        .checkpoints(ludion_engine::CheckpointConfig { max_slots: 2 })
        .build()
        .unwrap();
    load(&mut engine, "top.yaml").unwrap();
    let taken = snapshot(&mut engine);
    restore(&mut engine, taken);
    capture_slot(&mut engine);
    switch_to(&mut engine, "svariant.yaml", "eye");
    // Ticks without a command, so the record is still to rebuild when `b` is captured.
    let ask = |engine: &mut Engine, ask: fn(&mut ludion_engine::Checkpoints)| {
        ask(engine
            .world_mut()
            .resource_mut::<ludion_engine::Checkpoints>()
            .unwrap());
        engine.advance_live();
    };
    ask(&mut engine, |c| c.restore("a"));
    ask(&mut engine, |c| c.capture("b"));
    switch_to(&mut engine, "sub/target.yaml", "gate");
    engine
        .execute(Command::CheckpointRestore(CheckpointNameParams {
            name: "b".to_owned(),
        }))
        .unwrap();
    step(&mut engine, 1);
    save(&mut engine, "top.yaml").unwrap();
    assert_eq!(read(&root, "top.yaml"), TOP);
}

fn switch_to(engine: &mut Engine, path: &str, anchor: &str) {
    engine
        .world_mut()
        .resource_mut::<SceneSwitch>()
        .unwrap()
        .request(path.to_owned(), anchor.to_owned(), Vec::new());
    engine.advance_live();
    assert!(engine.last_transition_error().is_none(), "{path}");
}

#[test]
fn a_plain_scene_loaded_over_a_based_one_of_its_text_holds_no_record() {
    let root = flat_root("plain-over-based");
    let mut engine = loaded(&root, &BOTH);
    save(&mut engine, "flat.yaml").unwrap();
}

/// [`save_root`] with `flat.yaml`, what `svariant.yaml` flattens to, and `over.yaml`, which adds
/// nothing to it: one world under a plain name and a based one.
fn flat_root(tag: &str) -> ScratchDir {
    let dir = save_root(tag);
    let flat = loaded(&dir, &["svariant.yaml"]).scene_text().unwrap();
    std::fs::write(dir.join("flat.yaml"), &flat).unwrap();
    std::fs::write(
        dir.join("over.yaml"),
        "format: 1\nbase: flat.yaml\nentities: []\n",
    )
    .unwrap();
    dir
}

/// The loads that leave `flat.yaml` the base of a scene the session loaded.
const BOTH: [&str; 2] = ["over.yaml", "flat.yaml"];

fn round_trip(engine: &mut Engine) {
    let taken = snapshot(engine);
    restore(engine, taken);
}

#[track_caller]
fn flat_refused(engine: &mut Engine, root: &Path, path: &str, code: &str) {
    let files = || ["flat.yaml", "over.yaml"].map(|file| read(root, file));
    let before = files();
    let written = save(engine, path).map_err(|d| d.code.to_string());
    assert_eq!(written, Err(code.to_owned()), "{path}");
    assert_eq!(files(), before, "{path}");
}

#[test]
fn a_restored_plain_scene_is_saved_onto_its_own_file() {
    let root = flat_root("plain-restored");
    let mut engine = loaded(&root, &BOTH);
    round_trip(&mut engine);
    save(&mut engine, "flat.yaml").unwrap();
}

#[test]
fn a_restored_plain_scene_saves_the_edit_its_snapshot_held() {
    let root = flat_root("plain-edited");
    let mut engine = loaded(&root, &BOTH);
    let crate_id = id_of(&mut engine, "crate");
    set_component(&mut engine, crate_id, "Transform", moved());
    round_trip(&mut engine);
    save(&mut engine, "flat.yaml").unwrap();
    assert!(read(&root, "flat.yaml").contains("- 9.0"));
}

#[test]
fn a_plain_scene_keeps_its_name_over_two_restores() {
    let root = flat_root("plain-twice");
    let mut engine = loaded(&root, &BOTH);
    round_trip(&mut engine);
    round_trip(&mut engine);
    save(&mut engine, "flat.yaml").unwrap();
}

#[test]
fn a_session_that_knows_a_plain_scene_recaptures_its_snapshot_byte_for_byte() {
    let root = flat_root("plain-bytes");
    let mut engine = loaded(&root, &BOTH);
    let taken = snapshot(&mut engine);
    assert_eq!(taken["base_scene"], "flat.yaml");
    restore(&mut engine, taken.clone());
    assert_eq!(snapshot(&mut engine).to_string(), taken.to_string());
}

#[test]
fn a_slot_of_a_restored_plain_scene_keeps_its_name() {
    let root = flat_root("plain-slot");
    let mut engine = slotted(&root);
    for scene in BOTH {
        load(&mut engine, scene).unwrap();
    }
    round_trip(&mut engine);
    capture_slot(&mut engine);
    switch_to(&mut engine, "sub/target.yaml", "gate");
    restore_slot(&mut engine);
    save(&mut engine, "flat.yaml").unwrap();
}

#[test]
fn a_restarted_plain_scene_is_saved_onto_its_own_file() {
    let root = flat_root("plain-restart");
    let mut engine = restarted(&root, &BOTH);
    save(&mut engine, "flat.yaml").unwrap();
}

/// Restores the flat world with `name` for its `base_scene`, after loading `main.yaml` and a scene
/// built on it too.
fn restored_as(root: &Path, name: Option<serde_json::Value>) -> Engine {
    let mut engine = loaded(
        root,
        &["variant.yaml", "main.yaml", "over.yaml", "flat.yaml"],
    );
    let mut taken = snapshot(&mut engine);
    let document = taken.as_object_mut().unwrap();
    match name {
        Some(name) => document.insert("base_scene".to_owned(), name),
        None => document.remove("base_scene"),
    };
    restore(&mut engine, taken);
    engine
}

#[test]
fn a_restored_world_with_no_name_for_a_plain_scene_saves_no_base() {
    let root = flat_root("plain-shut");
    for name in [
        None,
        Some(serde_json::json!("nowhere.yaml")),
        Some(serde_json::json!("../flat.yaml")),
        Some(serde_json::json!(5)),
        // Another plain scene.
        Some(serde_json::json!("main.yaml")),
    ] {
        let mut engine = restored_as(&root, name);
        flat_refused(&mut engine, &root, "flat.yaml", BASE_LOST);
    }
    // A name whose text is not the world's opens that file no more than another.
    let mut engine = restored_as(&root, Some(serde_json::json!("main.yaml")));
    let before = read(&root, "main.yaml");
    flat_refused(&mut engine, &root, "main.yaml", BASE_LOST);
    assert_eq!(read(&root, "main.yaml"), before);
    // The based scene of the same world is not plain: its record is rebuilt, as for any based name.
    let mut engine = restored_as(&root, Some(serde_json::json!("over.yaml")));
    flat_refused(&mut engine, &root, "flat.yaml", CYCLE);
}

#[test]
fn a_plain_name_lets_no_other_file_through() {
    let root = flat_root("plain-other");
    let mut engine = loaded(&root, &["svariant.yaml", "over.yaml", "flat.yaml"]);
    round_trip(&mut engine);
    let before = read(&root, "sbase.yaml");
    flat_refused(&mut engine, &root, "sbase.yaml", BASE_LOST);
    assert_eq!(read(&root, "sbase.yaml"), before);
    flat_refused(&mut engine, &root, "over.yaml", BASE_LOST);
    round_trip(&mut engine);
    flat_refused(&mut engine, &root, "over.yaml", BASE_LOST);
}

#[test]
fn an_inline_scene_of_a_plain_scenes_text_has_no_name() {
    let root = flat_root("plain-inline");
    let mut engine = loaded(&root, &BOTH);
    round_trip(&mut engine);
    engine.load_inline_scene(&read(&root, "flat.yaml")).unwrap();
    flat_refused(&mut engine, &root, "flat.yaml", BASE_LOST);
    round_trip(&mut engine);
    flat_refused(&mut engine, &root, "flat.yaml", BASE_LOST);
}

#[test]
fn a_restored_plain_scene_saves_over_no_change_made_on_disk() {
    let root = flat_root("plain-disk");
    let mut engine = loaded(&root, &BOTH);
    let taken = snapshot(&mut engine);
    let changed = format!("# changed\n{}", read(&root, "flat.yaml"));
    std::fs::write(root.join("flat.yaml"), changed).unwrap();
    restore(&mut engine, taken);
    flat_refused(&mut engine, &root, "flat.yaml", "L3058");
}

#[test]
fn a_restored_plain_scene_saves_over_what_this_session_saved_since() {
    let root = flat_root("plain-saved-since");
    let mut engine = loaded(&root, &BOTH);
    let taken = snapshot(&mut engine);
    let crate_id = id_of(&mut engine, "crate");
    set_component(&mut engine, crate_id, "Transform", moved());
    save(&mut engine, "flat.yaml").unwrap();
    restore(&mut engine, taken);
    save(&mut engine, "flat.yaml").unwrap();
    assert!(!read(&root, "flat.yaml").contains("- 9.0"));
}

#[test]
fn a_restart_before_the_rebuild_keeps_the_name() {
    let root = save_root("name-over-restart");
    let mut engine = slotted(&root);
    load(&mut engine, "svariant.yaml").unwrap();
    let taken = snapshot(&mut engine);
    restore(&mut engine, taken);
    capture_slot(&mut engine);
    switch_to(&mut engine, "sub/target.yaml", "gate");
    engine
        .world_mut()
        .resource_mut::<ludion_engine::Checkpoints>()
        .unwrap()
        .restore("a");
    engine.advance_live();
    engine
        .world_mut()
        .resource_mut::<SceneSwitch>()
        .unwrap()
        .restart(Vec::new());
    engine.advance_live();
    saves_derived(&mut engine, &root);
}

/// Records a run of `main.yaml` as `p`, then leaves a return scene that does not load.
fn recorded_run(root: &Path) -> impl Fn() -> Engine {
    let owned = root.to_path_buf();
    let game = move || {
        plain(&owned)
            .profile::<Save>()
            .persist_profile()
            .run_recordings(ludion_engine::RunRecordingConfig::default())
            .replay_playback(ludion_engine::ReplayPlaybackConfig::default())
            .build()
            .unwrap()
    };
    let mut recorder = game();
    load(&mut recorder, "main.yaml").unwrap();
    record_run(&mut recorder);
    std::fs::write(root.join("back.yaml"), "not a scene\n").unwrap();
    game
}

fn record_run(engine: &mut Engine) {
    let recording = |engine: &mut Engine, ask: fn(&mut ludion_engine::RunRecording)| {
        ask(engine
            .world_mut()
            .resource_mut::<ludion_engine::RunRecording>()
            .unwrap());
        engine.advance_live();
    };
    recording(engine, |r| r.start("p"));
    engine.advance_live();
    recording(engine, |r| r.stop());
    assert_eq!(engine.run_recording_error(), None);
}

#[test]
fn a_run_recording_started_on_a_based_scene_keeps_the_record() {
    let root = save_root("record-start");
    let game = recorded_run(&root);
    let mut engine = game();
    load(&mut engine, "svariant.yaml").unwrap();
    record_run(&mut engine);
    saves_derived(&mut engine, &root);
}

#[test]
fn a_playback_that_falls_back_to_a_world_without_a_path_keeps_its_record() {
    let root = save_root("fallback-no-path");
    let game = recorded_run(&root);
    let mut engine = game();
    load(&mut engine, "svariant.yaml").unwrap();
    let taken = snapshot(&mut engine);
    restore(&mut engine, taken);
    engine
        .world_mut()
        .resource_mut::<ludion_engine::ReplayPlayback>()
        .unwrap()
        .play("p", "back.yaml");
    engine.advance_live();
    assert_eq!(engine.playing(), Some("p"));
    while engine.advance_live() {}
    assert_eq!(engine.playing(), None);
    saves_derived(&mut engine, &root);
}

// ───────────────────────────── the text as at its load ─────────────────────────────────────────

#[test]
fn a_save_and_a_visit_to_a_plain_scene_keep_the_way_back() {
    for slot in [false, true] {
        let root = save_root(&format!("load-text-{slot}"));
        let mut engine = slotted(&root);
        load(&mut engine, "svariant.yaml").unwrap();
        let taken = snapshot(&mut engine);
        capture_slot(&mut engine);
        add_entity(&mut engine);
        save(&mut engine, "svariant.yaml").unwrap();
        if slot {
            switch_to(&mut engine, "main.yaml", "eye");
            restore_slot(&mut engine);
        } else {
            load(&mut engine, "main.yaml").unwrap();
            restore(&mut engine, taken);
        }
        // The file holds an entity this world does not, so a base reload would drop it unasked.
        base_reload_refused(&mut engine, &root);
        std::fs::write(root.join("sbase.yaml"), SBASE).unwrap();
        save(&mut engine, "svariant.yaml").unwrap();
        assert_eq!(read(&root, "svariant.yaml"), SVARIANT);
    }
}

// Taken after the save, the own-edits mark is the saved file's, which is not the text the record
// comes from.
#[test]
fn a_record_found_by_the_load_text_beside_a_newer_save_reads_as_edited() {
    let root = save_root("load-text-marked");
    let mut engine = loaded(&root, &["svariant.yaml"]);
    add_entity(&mut engine);
    save(&mut engine, "svariant.yaml").unwrap();
    let taken = snapshot(&mut engine);
    load(&mut engine, "main.yaml").unwrap();
    restore(&mut engine, taken);
    base_reload_refused(&mut engine, &root);
}

/// A session that saved an entity into `svariant.yaml`, then restarted by `ludion dev`.
fn restarted_after_a_save(root: &Path, between: impl FnOnce(&Path)) -> Engine {
    let sidecar = root.join("session.json");
    let mut first = plain(root).build().unwrap();
    first.set_scene_session_file(Some(sidecar.clone()));
    load(&mut first, "svariant.yaml").unwrap();
    add_entity(&mut first);
    save(&mut first, "svariant.yaml").unwrap();
    let taken = snapshot(&mut first);
    assert!(!taken.to_string().contains("\"loaded\""));
    between(root);
    let mut second = plain(root).build().unwrap();
    load(&mut second, "svariant.yaml").unwrap();
    restore(&mut second, taken);
    second.adopt_scene_session(&sidecar).unwrap();
    second
}

#[test]
fn an_edited_and_saved_scene_saves_after_a_restart() {
    let root = save_root("load-text-restart");
    let mut engine = restarted_after_a_save(&root, |_| {});
    let saved = read(&root, "svariant.yaml");
    save(&mut engine, "svariant.yaml").unwrap();
    assert_eq!(read(&root, "svariant.yaml"), saved);
}

#[test]
fn a_session_file_without_the_load_texts_works_as_before() {
    let root = save_root("load-text-older");
    let mut engine = restarted_after_a_save(&root, |root| {
        let file = root.join("session.json");
        let mut doc: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert!(doc.as_object_mut().unwrap().remove("loaded").is_some());
        std::fs::write(&file, doc.to_string()).unwrap();
    });
    refused(&mut engine, &root, "svariant.yaml", false, BASE_LOST);
}

#[test]
fn a_base_changed_since_the_load_is_still_a_lost_record() {
    let root = save_root("load-text-rebased");
    let mut engine = loaded(&root, &["svariant.yaml"]);
    let taken = snapshot(&mut engine);
    add_entity(&mut engine);
    save(&mut engine, "svariant.yaml").unwrap();
    load(&mut engine, "main.yaml").unwrap();
    rebase_on_disk(&root);
    restore(&mut engine, taken);
    refused(&mut engine, &root, "svariant.yaml", false, BASE_LOST);
}

/// The refusal's help says to load the scene by its path; doing so lets the save through.
#[track_caller]
fn help_followed(engine: &mut Engine, root: &Path) {
    let refused = save(engine, "svariant.yaml").unwrap_err();
    assert_eq!(refused.code.to_string(), BASE_LOST);
    let help = refused.help.clone().unwrap_or_default();
    assert!(help.contains("`scene.load`"), "{help}");
    load(engine, "svariant.yaml").unwrap();
    saves_derived(engine, root);
}

#[test]
fn a_based_scene_loaded_again_inline_saves_after_a_load_by_path() {
    let root = save_root("inline-flat");
    let mut engine = loaded(&root, &["svariant.yaml"]);
    let flat = engine.scene_text().unwrap();
    engine.load_inline_scene(&flat).unwrap();
    help_followed(&mut engine, &root);
}

#[test]
fn a_based_scene_loaded_inline_saves_after_a_load_by_path() {
    let root = save_root("inline-based");
    let mut engine = plain(&root).build().unwrap();
    engine.load_inline_scene(SVARIANT).unwrap();
    let taken = snapshot(&mut engine);
    restore(&mut engine, taken);
    help_followed(&mut engine, &root);
}

fn lose_the_crate(engine: &mut Engine) {
    let id = id_of(engine, "crate");
    let transform = ludion_engine::Transform {
        translation: [f32::INFINITY, 0.0, 0.0],
        ..Default::default()
    };
    engine.world_mut().insert(id, transform).unwrap();
}

#[test]
fn a_text_that_will_not_load_is_refused_ahead_of_a_lost_base() {
    let root = save_root("lost-unloadable");
    let mut engine = loaded(&root, &["svariant.yaml"]);
    let flat = engine.scene_text().unwrap();
    engine.load_inline_scene(&flat).unwrap();
    refused(&mut engine, &root, "svariant.yaml", false, BASE_LOST);
    lose_the_crate(&mut engine);
    let before = read(&root, "svariant.yaml");
    let refusal = save(&mut engine, "svariant.yaml").unwrap_err();
    assert_eq!(refusal.code.as_str(), "L3061", "{refusal:?}");
    assert!(
        refusal.related.iter().any(|d| d.code.as_str() == BASE_LOST),
        "{refusal:?}"
    );
    assert_eq!(read(&root, "svariant.yaml"), before);
}

#[test]
fn a_base_broken_on_disk_refuses_the_save_and_is_named() {
    let root = save_root("broken-base");
    let mut engine = plain(&root).build().unwrap();
    load(&mut engine, "svariant.yaml").unwrap();
    let broken = "format: 1\nentities:\n  - components:\n      Nope: {}\n";
    std::fs::write(root.join("sbase.yaml"), broken).unwrap();
    let refusal = save(&mut engine, "svariant.yaml").unwrap_err();
    assert_eq!(refusal.code.as_str(), "L3061", "{refusal:?}");
    assert!(
        refusal.message.contains("sbase.yaml"),
        "{}",
        refusal.message
    );
    assert_eq!(read(&root, "svariant.yaml"), SVARIANT);
}
