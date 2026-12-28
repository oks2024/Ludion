//! Scene instances in the engine: a scene holding prefab instance entries loads with consecutive,
//! named, provenance-carrying parts, nested instances compose their placements, and the wire
//! `scene.check` expands too. Everything runs over a prefab tree written to a per-test temp root.

use ludion_testkit::ScratchDir;
use std::collections::BTreeMap;
use std::path::Path;

use ludion_components::{PointLight, Sprite, UiText};
use ludion_core::diagnostics::{Diagnostic, Severity};
use ludion_core::ids::EntityId;
use ludion_ecs::{Parent, World};
use ludion_engine::hierarchy::world_transform;
use ludion_engine::{Engine, Name, PrefabInstance, Transform, spawn_prefab};
use ludion_protocol::command::{
    EntityDestroyParams, PrefabOverridesParams, SceneCheckParams, SceneLoadParams, SceneSaveParams,
};
use ludion_protocol::{Command, ResponseBody};
use ludion_spatial::{Body, Collider};

const PAIR: &str = "\
format: 1
kind: prefab
name: pair
entities:
  - name: base
    components:
      Transform:
        translation:
          - 1.0
          - 0.0
          - 0.0
  - name: arm
    components:
      Transform:
        translation:
          - 0.0
          - 1.0
          - 0.0
      Parent:
        index: 0
        generation: 0
  - name: tip
    components:
      Transform: {}
      Parent:
        index: 1
        generation: 0
";

const BARREL: &str = "\
format: 1
kind: prefab
name: barrel
entities:
  - name: tube
    components:
      Transform: {}
  - name: muzzle
    components:
      Transform:
        translation:
          - 0.0
          - 0.5
          - 0.0
      Parent:
        index: 0
        generation: 0
";

const TURRET: &str = "\
format: 1
kind: prefab
name: turret
entities:
  - name: base
    components:
      Transform: {}
  - name: barrel
    prefab: barrel.prefab.yaml
    transform:
      translation:
        - 0.0
        - 2.0
        - 0.0
";

const SCENE: &str = "\
format: 1
name: instances
entities:
  - name: pair-1
    prefab: pair.prefab.yaml
    overrides:
      arm:
        Transform:
          translation:
            - 0.0
            - 5.0
            - 0.0
  - name: pair-2
    prefab: ./pair.prefab.yaml
    transform:
      translation:
        - 10.0
        - 0.0
        - 0.0
    removed:
      - tip
  - name: rider
    components:
      Transform: {}
      Parent:
        index: 1
        generation: 0
  - name: turret-1
    prefab: turret.prefab.yaml
";

fn root(tag: &str) -> ScratchDir {
    let dir = ScratchDir::new(&format!("prefab-scene-{tag}"));
    for (file, text) in [
        ("pair.prefab.yaml", PAIR),
        ("barrel.prefab.yaml", BARREL),
        ("turret.prefab.yaml", TURRET),
    ] {
        std::fs::write(dir.join(file), text).unwrap();
    }
    dir
}

fn loaded(root: &Path) -> Engine {
    let mut engine = Engine::builder().project_root(root).build().unwrap();
    engine.load_inline_scene(SCENE).expect("the scene loads");
    engine
}

/// Every named entity, by name, in id order.
fn index(world: &mut World) -> BTreeMap<String, EntityId> {
    world
        .query_ids::<(&Name,)>()
        .map(|(id, (name,))| (name.0.clone(), id))
        .collect()
}

fn at(world: &World, ids: &BTreeMap<String, EntityId>, name: &str) -> [f32; 3] {
    world_transform(world, ids[name]).unwrap().trs.translation
}

fn near(got: [f32; 3], want: [f32; 3]) {
    for (got, want) in got.iter().zip(want) {
        assert!((got - want).abs() < 1e-5, "{got:?} vs {want:?}");
    }
}

#[test]
fn a_scene_with_instances_loads_named_parts_with_provenance() {
    let root = root("load");
    let mut engine = loaded(&root);
    let world = engine.world_mut();
    let ids = index(world);
    let names: Vec<&str> = world
        .query_ids::<(&Name,)>()
        .map(|(_, (name,))| name.0.as_str())
        .collect();
    assert_eq!(
        names,
        [
            "pair-1/base",
            "pair-1/arm",
            "pair-1/tip",
            "pair-2/base",
            "pair-2/arm",
            "rider",
            "turret-1/base",
            "turret-1/barrel/tube",
            "turret-1/barrel/muzzle",
        ]
    );

    let root_id = ids["pair-2/base"];
    let instance = world
        .get::<PrefabInstance>(ids["pair-2/arm"])
        .unwrap()
        .unwrap();
    assert_eq!(
        *instance,
        PrefabInstance {
            source: "pair.prefab.yaml".to_owned(),
            part: "arm".to_owned(),
            root: root_id,
        }
    );
    let muzzle = world
        .get::<PrefabInstance>(ids["turret-1/barrel/muzzle"])
        .unwrap()
        .unwrap();
    assert_eq!(muzzle.source, "turret.prefab.yaml");
    assert_eq!(muzzle.part, "barrel/muzzle");
    assert_eq!(muzzle.root, ids["turret-1/base"]);
    assert!(world.get::<PrefabInstance>(ids["rider"]).unwrap().is_none());

    assert_eq!(
        world.get::<Parent>(ids["rider"]).unwrap().unwrap().0,
        root_id,
        "a scene entity's reference to an instance entry lands on its first part"
    );
}

#[test]
fn placements_compose_and_overrides_apply() {
    let root = root("poses");
    let mut engine = loaded(&root);
    let world = engine.world_mut();
    let ids = index(world);

    near(at(world, &ids, "pair-1/base"), [1.0, 0.0, 0.0]);
    near(at(world, &ids, "pair-1/arm"), [1.0, 5.0, 0.0]);
    near(at(world, &ids, "pair-2/base"), [11.0, 0.0, 0.0]);
    near(at(world, &ids, "pair-2/arm"), [11.0, 1.0, 0.0]);
    near(at(world, &ids, "turret-1/barrel/tube"), [0.0, 2.0, 0.0]);
    near(at(world, &ids, "turret-1/barrel/muzzle"), [0.0, 2.5, 0.0]);
}

#[test]
fn the_wire_scene_check_expands_and_reports_a_bad_override() {
    let root = root("wire");
    let mut engine = loaded(&root);
    let check = |engine: &mut Engine, file: &str| match engine
        .execute(Command::SceneCheck(SceneCheckParams {
            path: file.to_owned(),
        }))
        .unwrap()
        .body
    {
        ResponseBody::SceneChecked { valid, diagnostics } => (valid, diagnostics),
        other => panic!("expected SceneChecked, got {other:?}"),
    };
    std::fs::write(root.join("good.yaml"), SCENE).unwrap();
    assert_eq!(check(&mut engine, "good.yaml"), (true, Vec::new()));

    let bad = SCENE.replace("      arm:\n", "      arn:\n");
    std::fs::write(root.join("bad.yaml"), bad).unwrap();
    let (valid, diagnostics) = check(&mut engine, "bad.yaml");
    assert!(!valid);
    assert!(
        diagnostics.iter().any(|d| d.code.as_str() == "L1233"
            && d.path.as_deref() == Some("/entities/0/overrides/arn")),
        "{diagnostics:?}"
    );
}

#[test]
fn spawn_prefab_expands_a_nested_instance() {
    let root = root("spawn");
    let mut engine = Engine::builder().project_root(&*root).build().unwrap();
    engine
        .load_inline_scene(
            "format: 1\nentities:\n  - name: camera\n    components:\n      Transform: {}\n",
        )
        .unwrap();
    let placement = Transform {
        translation: [3.0, 0.0, 0.0],
        ..Transform::default()
    };
    let ids = spawn_prefab(
        engine.world_mut(),
        "turret.prefab.yaml",
        Some(placement),
        Some("t"),
        false,
    )
    .expect("spawns");
    assert_eq!(ids.len(), 3);
    let world = engine.world_mut();
    let found = index(world);
    for (id, name) in ids
        .iter()
        .zip(["t/base", "t/barrel/tube", "t/barrel/muzzle"])
    {
        assert_eq!(found[name], *id);
    }
    let muzzle = world.get::<PrefabInstance>(ids[2]).unwrap().unwrap();
    assert_eq!(
        *muzzle,
        PrefabInstance {
            source: "turret.prefab.yaml".to_owned(),
            part: "barrel/muzzle".to_owned(),
            root: ids[0],
        }
    );
    near(at(world, &found, "t/barrel/tube"), [3.0, 2.0, 0.0]);
    near(at(world, &found, "t/barrel/muzzle"), [3.0, 2.5, 0.0]);
}

#[test]
fn a_nested_prefab_uses_the_text_the_library_already_holds() {
    let root = root("held");
    let mut engine = Engine::builder().project_root(&*root).build().unwrap();
    spawn_prefab(engine.world_mut(), "barrel.prefab.yaml", None, None, false).expect("spawns");
    let edited = format!("{BARREL}  - name: cap\n    components:\n      Transform: {{}}\n");
    std::fs::write(root.join("barrel.prefab.yaml"), edited).unwrap();
    let ids =
        spawn_prefab(engine.world_mut(), "turret.prefab.yaml", None, None, false).expect("spawns");
    assert_eq!(
        ids.len(),
        3,
        "base plus the two parts of the first-read barrel"
    );
}

const CAM: &str = "\
format: 1
kind: prefab
name: cam
entities:
  - name: eye
    components:
      Transform: {}
      Camera: {}
";

const TWO_CAMS: &str = "\
format: 1
name: cams
entities:
  - name: cam-1
    prefab: cam.prefab.yaml
  - name: cam-2
    prefab: cam.prefab.yaml
";

fn l1229_entries(diagnostics: &[ludion_core::diagnostics::Diagnostic]) -> Vec<String> {
    diagnostics
        .iter()
        .filter(|d| d.code.as_str() == "L1229")
        .filter_map(|d| d.path.clone())
        .collect()
}

#[test]
fn a_singleton_in_an_expanded_instance_is_l1229_at_the_entry() {
    let root = root("singleton");
    std::fs::write(root.join("cam.prefab.yaml"), CAM).unwrap();
    let registry = ludion_engine::builtin_registry();
    let scene = ludion_scene::check(TWO_CAMS, &registry).unwrap();
    let errors = ludion_engine::expand_scene(&root, &registry, &scene).unwrap_err();
    assert_eq!(l1229_entries(&errors), ["/entities/0", "/entities/1"]);
    assert!(errors[0].message.contains("eye"), "{}", errors[0].message);

    let mut engine = Engine::builder().project_root(&*root).build().unwrap();
    let errors = engine.load_inline_scene(TWO_CAMS).unwrap_err();
    assert_eq!(l1229_entries(&errors), ["/entities/0", "/entities/1"]);
}

#[test]
fn an_override_adding_a_singleton_is_l1229() {
    let root = root("singleton-override");
    let registry = ludion_engine::builtin_registry();
    let scene = ludion_scene::check(
        "format: 1\nname: sun\nentities:\n  - name: pair-1\n    prefab: pair.prefab.yaml\n    \
         overrides:\n      arm:\n        DirectionalLight: {}\n",
        &registry,
    )
    .unwrap();
    let errors = ludion_engine::expand_scene(&root, &registry, &scene).unwrap_err();
    assert_eq!(l1229_entries(&errors), ["/entities/0"]);
}

/// Loads `scene` over `files`; a load that is accepted leaves a world that snapshots and saves.
fn assert_refused_or_savable(tag: &str, files: &[(&str, &str)], scene: &str) {
    let dir = ludion_testkit::ScratchDir::new(&format!("prefab-scene-{tag}"));
    for (rel, text) in files {
        std::fs::write(dir.join(rel), text).unwrap();
    }
    let mut engine = ludion_engine::Engine::with_project_root(&*dir);
    if engine.load_inline_scene(scene).is_err() {
        return;
    }
    let mut failures = Vec::new();
    if let Err(d) = engine.execute(ludion_protocol::Command::EngineSnapshot) {
        failures.push(format!("snapshot {}: {}", d.code, d.message));
    }
    match engine.scene_text() {
        Err(d) => failures.push(format!("save {}: {}", d.code, d.message)),
        Ok(text) if text.contains("null") => failures.push(format!("the save holds null:\n{text}")),
        Ok(_) => {}
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

const POINT: &str = "format: 1\nkind: prefab\nname: point\nentities:\n  - name: base\n    components:\n      Transform: {}\n";
const TOO_WIDE: &str =
    "    transform:\n      translation:\n        - 1.0e39\n        - 0.0\n        - 0.0\n";

#[test]
fn a_prefab_entry_placed_beyond_f32_is_refused_or_savable() {
    let scene =
        format!("format: 1\nentities:\n  - name: one\n    prefab: point.prefab.yaml\n{TOO_WIDE}");
    assert_refused_or_savable("wide-entry", &[("point.prefab.yaml", POINT)], &scene);
}

#[test]
fn a_nested_prefab_entry_placed_beyond_f32_is_refused_or_savable() {
    let outer = format!(
        "format: 1\nkind: prefab\nname: outer\nentities:\n  - name: base\n    components:\n      Transform: {{}}\n  - name: inner\n    prefab: point.prefab.yaml\n{TOO_WIDE}"
    );
    assert_refused_or_savable(
        "wide-nested",
        &[("point.prefab.yaml", POINT), ("outer.prefab.yaml", &outer)],
        "format: 1\nentities:\n  - name: one\n    prefab: outer.prefab.yaml\n",
    );
}

#[test]
fn a_wide_entry_is_refused_by_the_load_and_the_check_alike() {
    let outer = format!(
        "format: 1\nkind: prefab\nname: outer\nentities:\n  - name: base\n    components:\n      Transform: {{}}\n  - name: inner\n    prefab: point.prefab.yaml\n{TOO_WIDE}"
    );
    let plain =
        format!("format: 1\nentities:\n  - name: one\n    prefab: point.prefab.yaml\n{TOO_WIDE}");
    let nested = "format: 1\nentities:\n  - name: one\n    prefab: outer.prefab.yaml\n";
    let dir = ludion_testkit::ScratchDir::new("prefab-scene-wide-words");
    for (file, text) in [
        ("point.prefab.yaml", POINT),
        ("outer.prefab.yaml", &outer),
        ("plain.yaml", &plain),
        ("nested.yaml", nested),
    ] {
        std::fs::write(dir.join(file), text).unwrap();
    }
    let mut engine = Engine::with_project_root(&*dir);
    for (file, scene, path, said) in [
        (
            "plain.yaml",
            plain.as_str(),
            "/entities/0/transform/translation",
            "instance `one`",
        ),
        (
            "nested.yaml",
            nested,
            "/entities/0/prefab",
            "in `outer.prefab.yaml`: instance `inner`",
        ),
    ] {
        let load = engine.load_inline_scene(scene).unwrap_err();
        let check = Command::SceneCheck(SceneCheckParams { path: file.into() });
        let ResponseBody::SceneChecked { valid, diagnostics } = engine.execute(check).unwrap().body
        else {
            panic!("expected SceneChecked");
        };
        assert!(!valid);
        for found in [&load[0], &diagnostics[0]] {
            assert_eq!(found.code.as_str(), "L1014", "{found:?}");
            assert_eq!(found.path.as_deref(), Some(path));
            assert!(found.message.contains(said), "{}", found.message);
        }
    }
}

#[test]
fn a_wide_but_storable_entry_and_an_overflow_by_composition_still_load() {
    let big = "format: 1\nkind: prefab\nname: big\nentities:\n  - name: base\n    components:\n      Transform:\n        scale:\n          - 4.0\n          - 4.0\n          - 4.0\n";
    let entry = |prefab: &str, field: &str| {
        format!(
            "format: 1\nentities:\n  - name: one\n    prefab: {prefab}.prefab.yaml\n    transform:\n      {field}:\n        - 3.0e38\n        - 3.0e38\n        - 3.0e38\n"
        )
    };
    let dir = ludion_testkit::ScratchDir::new("prefab-scene-wide-kept");
    std::fs::write(dir.join("point.prefab.yaml"), POINT).unwrap();
    std::fs::write(dir.join("big.prefab.yaml"), big).unwrap();
    let mut engine = Engine::with_project_root(&*dir);
    engine
        .load_inline_scene(&entry("point", "translation"))
        .unwrap();
    engine.load_inline_scene(&entry("big", "scale")).unwrap();
}

// --- a value that will not load, in a scene with instances ---------------------------------------

const LAMP: &str = "\
format: 1
kind: prefab
name: lamp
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
      Sprite: {}
      PointLight: {}
";

const LAMPS: &str = "\
format: 1
entities:
  - name: wall
    components:
      Transform: {}
  - name: lamp-a
    prefab: lamp.prefab.yaml
  - name: lamp-b
    prefab: lamp.prefab.yaml
";

fn lamps(tag: &str) -> (ScratchDir, Engine) {
    let dir = ScratchDir::new(&format!("prefab-scene-lamps-{tag}"));
    std::fs::create_dir_all(&*dir).unwrap();
    std::fs::write(dir.join("lamp.prefab.yaml"), LAMP).unwrap();
    std::fs::write(dir.join("main.yaml"), LAMPS).unwrap();
    let engine = opened(&dir, "main.yaml").unwrap();
    (dir, engine)
}

fn opened(root: &Path, path: &str) -> Result<Engine, Diagnostic> {
    let mut engine = Engine::builder().project_root(root).build().expect("boots");
    engine.execute(Command::SceneLoad(SceneLoadParams { path: path.into() }))?;
    Ok(engine)
}

fn save(engine: &mut Engine, path: &str, force: bool) -> Result<Vec<Diagnostic>, Diagnostic> {
    let command = Command::SceneSave(SceneSaveParams {
        path: path.into(),
        force,
    });
    match engine.execute(command)?.body {
        ResponseBody::SceneSaved { diagnostics, .. } => Ok(diagnostics),
        other => panic!("expected SceneSaved, got {other:?}"),
    }
}

fn text(root: &Path, path: &str) -> String {
    std::fs::read_to_string(root.join(path)).unwrap()
}

fn change<T: ludion_ecs::Component + Clone>(
    engine: &mut Engine,
    name: &str,
    edit: impl FnOnce(&mut T),
) {
    let id = index(engine.world_mut())[name];
    let mut value = engine.world_mut().get::<T>(id).unwrap().unwrap().clone();
    edit(&mut value);
    engine.world_mut().insert(id, value).unwrap();
}

/// The entry of the instance `name`, `None` where the file holds it as plain entities.
fn entry(text: &str, name: &str) -> Option<ludion_scene::SceneEntity> {
    let scene = ludion_scene::parse(text).unwrap();
    scene
        .entities
        .into_iter()
        .find(|entity| entity.name.as_deref() == Some(name) && entity.instance.is_some())
}

fn unpacked_warnings(diagnostics: &[Diagnostic]) -> Vec<&str> {
    diagnostics
        .iter()
        .filter(|d| d.code.as_str() == "L1249")
        .map(|d| d.message.as_str())
        .collect()
}

fn numbers_lost(diagnostics: &[Diagnostic]) -> Vec<&Diagnostic> {
    diagnostics
        .iter()
        .filter(|d| d.code.as_str() == "L3062")
        .collect()
}

/// The first finding of a file written though it will not load names what holds the value.
fn says_it_will_not_load(diagnostics: &[Diagnostic], entity: &str, component: &str) {
    let first = &diagnostics[0];
    assert_eq!(first.severity, Severity::Error, "{diagnostics:?}");
    for part in ["will not load", entity, component, "not finite"] {
        assert!(first.message.contains(part), "{part}: {}", first.message);
    }
}

#[test]
fn an_infinity_on_a_plain_entity_beside_an_instance_is_refused_by_name_or_written() {
    let (root, mut engine) = lamps("plain");
    save(&mut engine, "main.yaml", false).unwrap();
    let before = text(&root, "main.yaml");
    change::<Transform>(&mut engine, "wall", |t| t.translation[0] = f32::INFINITY);

    let refusal = save(&mut engine, "main.yaml", false).unwrap_err();
    assert_eq!(refusal.code.as_str(), "L3061", "{refusal:?}");
    assert!(refusal.message.contains("`wall`"), "{}", refusal.message);
    assert!(
        refusal.message.contains("not finite"),
        "{}",
        refusal.message
    );
    assert_eq!(text(&root, "main.yaml"), before);

    for (path, force) in [("new.yaml", false), ("main.yaml", true)] {
        let found = save(&mut engine, path, force).unwrap();
        says_it_will_not_load(&found, "`wall`", "`Transform`");
        assert!(unpacked_warnings(&found).is_empty(), "{found:?}");
        let written = text(&root, path);
        assert!(written.contains("null"), "{written}");
        assert_eq!(entry(&written, "lamp-a"), entry(&before, "lamp-a"));
        assert_eq!(entry(&written, "lamp-b"), entry(&before, "lamp-b"));
        let refused = opened(&root, path).err().expect("will not load");
        let at = refused.path.clone().unwrap_or_default();
        assert!(
            at.starts_with("/entities/0/components/Transform"),
            "{refused:?}"
        );
    }

    change::<Transform>(&mut engine, "wall", |t| t.translation[0] = 0.0);
    save(&mut engine, "main.yaml", false).unwrap();
    assert_eq!(text(&root, "main.yaml"), before);
    let again = opened(&root, "main.yaml").unwrap();
    assert_eq!(again.scene_text().unwrap(), engine.scene_text().unwrap());
}

/// An infinity in `component` of `part`: refused over the scene, written unpacked elsewhere, and
/// linked again once repaired.
fn a_broken_part_is_saved_unpacked(
    tag: &str,
    component: &str,
    poison: impl FnOnce(&mut Engine),
    repair: impl FnOnce(&mut Engine),
    part: &str,
) {
    let (root, mut engine) = lamps(tag);
    save(&mut engine, "main.yaml", false).unwrap();
    let before = text(&root, "main.yaml");
    poison(&mut engine);

    let refusal = save(&mut engine, "main.yaml", false).unwrap_err();
    assert_eq!(refusal.code.as_str(), "L3061", "{refusal:?}");
    assert!(
        refusal.related.iter().all(|d| d.code.as_str() != "L1249"),
        "{refusal:?}"
    );
    assert_eq!(text(&root, "main.yaml"), before);

    for (path, force) in [("copy.yaml", false), ("main.yaml", true)] {
        let found = save(&mut engine, path, force).unwrap();
        says_it_will_not_load(
            &found,
            &format!("`lamp-a/{part}`"),
            &format!("`{component}`"),
        );
        let warned = unpacked_warnings(&found);
        assert_eq!(warned.len(), 1, "{found:?}");
        for said in [
            "`lamp-a`",
            "lamp.prefab.yaml",
            &format!("`{component}`"),
            &format!("part `{part}`"),
        ] {
            assert!(warned[0].contains(said), "{said}: {}", warned[0]);
        }
        let written = text(&root, path);
        assert!(written.contains("null"), "{written}");
        assert_eq!(entry(&written, "lamp-a"), None, "{written}");
        assert_eq!(entry(&written, "lamp-b"), entry(&before, "lamp-b"));
        let refused = opened(&root, path).err().expect("will not load");
        let at = refused.path.clone().unwrap_or_default();
        assert!(
            at.contains(&format!("/components/{component}")),
            "{refused:?}"
        );
    }

    repair(&mut engine);
    save(&mut engine, "main.yaml", false).unwrap();
    assert_eq!(text(&root, "main.yaml"), before);
}

#[test]
fn an_infinity_in_a_root_parts_transform_saves_the_instance_unpacked() {
    a_broken_part_is_saved_unpacked(
        "root-part",
        "Transform",
        |e| change::<Transform>(e, "lamp-a/base", |t| t.translation[0] = f32::INFINITY),
        |e| change::<Transform>(e, "lamp-a/base", |t| t.translation[0] = 0.0),
        "base",
    );
}

#[test]
fn an_infinity_in_a_parts_number_saves_the_instance_unpacked() {
    let usual = PointLight::default().intensity;
    a_broken_part_is_saved_unpacked(
        "number",
        "PointLight",
        |e| change::<PointLight>(e, "lamp-a/bulb", |l| l.intensity = f32::INFINITY),
        move |e| change::<PointLight>(e, "lamp-a/bulb", |l| l.intensity = usual),
        "bulb",
    );
}

#[test]
fn an_infinity_in_a_number_that_may_be_absent_saves_a_file_that_loads() {
    let (root, mut engine) = lamps("absent");
    save(&mut engine, "main.yaml", false).unwrap();
    let before = text(&root, "main.yaml");
    change::<Sprite>(&mut engine, "lamp-a/bulb", |s| {
        s.medium = Some(f32::INFINITY)
    });

    let found = save(&mut engine, "main.yaml", false).unwrap();
    assert!(found.iter().all(|d| !d.severity.is_error()), "{found:?}");
    let codes: Vec<&str> = found
        .iter()
        .map(|d| d.code.as_str())
        .filter(|code| ["L3062", "L1249"].contains(code))
        .collect();
    assert_eq!(codes, ["L3062", "L1249"], "{found:?}");
    let lost = numbers_lost(&found);
    for said in ["`lamp-a/bulb`", "`Sprite`", "`medium`"] {
        assert!(
            lost[0].message.contains(said),
            "{said}: {}",
            lost[0].message
        );
    }
    let warned = unpacked_warnings(&found);
    assert_eq!(warned.len(), 1, "{found:?}");
    for said in ["`lamp-a`", "`Sprite`", "part `bulb`", "not finite"] {
        assert!(warned[0].contains(said), "{said}: {}", warned[0]);
    }
    let written = text(&root, "main.yaml");
    assert_eq!(entry(&written, "lamp-a"), None, "{written}");
    assert_eq!(entry(&written, "lamp-b"), entry(&before, "lamp-b"));
    let mut again = opened(&root, "main.yaml").unwrap();
    let bulb = index(again.world_mut())["lamp-a/bulb"];
    let sprite = again.world_mut().get::<Sprite>(bulb).unwrap().unwrap();
    assert_eq!(sprite.medium, None);

    change::<Sprite>(&mut engine, "lamp-a/bulb", |s| s.medium = None);
    save(&mut engine, "main.yaml", false).unwrap();
    assert_eq!(text(&root, "main.yaml"), before);
}

#[test]
fn an_apply_from_an_instance_holding_an_infinity_still_refuses() {
    let (root, mut engine) = lamps("apply");
    change::<PointLight>(&mut engine, "lamp-a/bulb", |l| l.intensity = f32::INFINITY);
    let bulb = index(engine.world_mut())["lamp-a/bulb"];
    let refused = engine.apply_prefab(bulb, None).unwrap_err();
    assert_eq!(refused[0].code.as_str(), "L1234", "{refused:?}");
    assert_eq!(text(&root, "lamp.prefab.yaml"), LAMP);
    let asked = engine
        .execute(Command::PrefabOverrides(PrefabOverridesParams {
            instances: Some(vec![bulb]),
        }))
        .unwrap();
    let ResponseBody::PrefabOverrides { instances } = asked.body else {
        panic!("expected PrefabOverrides");
    };
    let diagnostic = instances[0].diagnostic.as_ref().expect("says why");
    assert_eq!(diagnostic.code.as_str(), "L1234", "{diagnostic:?}");
}

#[test]
fn a_number_saved_as_absent_on_a_plain_entity_is_said_once() {
    let dir = ScratchDir::new("prefab-scene-lost-number");
    std::fs::create_dir_all(&*dir).unwrap();
    let scene = "format: 1\nentities:\n  - name: flat\n    components:\n      Transform: {}\n      PointLight: {}\n";
    std::fs::write(dir.join("main.yaml"), scene).unwrap();
    let mut engine = opened(&dir, "main.yaml").unwrap();
    change::<PointLight>(&mut engine, "flat", |l| {
        l.shadow_distance = Some(f32::INFINITY);
    });
    let hash = engine.world_hash().unwrap();

    let found = save(&mut engine, "main.yaml", false).unwrap();
    assert!(found.iter().all(|d| !d.severity.is_error()), "{found:?}");
    let lost = numbers_lost(&found);
    assert_eq!(lost.len(), 1, "{found:?}");
    for said in [
        "`flat`",
        "`PointLight` `shadow_distance`",
        "saved as absent",
    ] {
        assert!(
            lost[0].message.contains(said),
            "{said}: {}",
            lost[0].message
        );
    }
    assert_eq!(
        lost[0].path.as_deref(),
        Some("/entities/0/components/PointLight/shadow_distance")
    );
    assert_eq!(engine.world_hash().unwrap(), hash);
    let id = index(engine.world_mut())["flat"];
    let live = engine.world_mut().get::<PointLight>(id).unwrap().unwrap();
    assert_eq!(live.shadow_distance, Some(f32::INFINITY));
    let mut again = opened(&dir, "main.yaml").unwrap();
    let id = index(again.world_mut())["flat"];
    let read = again.world_mut().get::<PointLight>(id).unwrap().unwrap();
    assert_eq!(read.shadow_distance, None);
}

#[test]
fn a_finite_world_and_a_required_number_give_no_lost_number() {
    let (_root, mut engine) = lamps("finite");
    let found = save(&mut engine, "main.yaml", false).unwrap();
    assert!(numbers_lost(&found).is_empty(), "{found:?}");

    change::<PointLight>(&mut engine, "lamp-a/bulb", |l| l.intensity = f32::INFINITY);
    let found = save(&mut engine, "main.yaml", true).unwrap();
    assert_eq!(found[0].severity, Severity::Error, "{found:?}");
    assert!(numbers_lost(&found).is_empty(), "{found:?}");
}

// --- a lost number beside a destroyed reference ---------------------------------------------------

const LABEL: &str = "\
format: 1
kind: prefab
name: label
entities:
  - name: base
    components:
      Transform: {}
  - name: line
    components:
      Transform: {}
      Parent:
        index: 0
        generation: 0
      UiText:
        underline: {}
";

const LABELS: &str = "\
format: 1
entities:
  - name: panel
    components:
      UiGroup: {}
  - name: title
    components:
      UiText:
        underline: {}
  - name: label-a
    prefab: label.prefab.yaml
  - name: label-b
    prefab: label.prefab.yaml
";

fn labels(tag: &str) -> (ScratchDir, Engine) {
    let dir = ScratchDir::new(&format!("prefab-scene-labels-{tag}"));
    std::fs::create_dir_all(&*dir).unwrap();
    std::fs::write(dir.join("label.prefab.yaml"), LABEL).unwrap();
    std::fs::write(dir.join("main.yaml"), LABELS).unwrap();
    let engine = opened(&dir, "main.yaml").unwrap();
    (dir, engine)
}

/// Puts the `UiText` of each of `names` in the group `panel`, then destroys `panel`.
fn under_a_destroyed_group(engine: &mut Engine, names: &[&str]) {
    let panel = index(engine.world_mut())["panel"];
    for name in names {
        change::<UiText>(engine, name, |t| t.group = Some(panel));
    }
    engine
        .execute(Command::EntityDestroy(EntityDestroyParams {
            entity: panel,
        }))
        .unwrap();
}

fn thickness(engine: &mut Engine, name: &str) -> Option<f32> {
    let id = index(engine.world_mut())[name];
    let held = engine.world_mut().get::<UiText>(id).unwrap().unwrap();
    held.underline.as_ref().unwrap().thickness
}

fn overflow_underline(engine: &mut Engine, name: &str) {
    change::<UiText>(engine, name, |t| {
        t.underline.as_mut().unwrap().thickness = Some(f32::INFINITY);
    });
}

#[test]
fn a_lost_number_beside_a_destroyed_reference_is_named() {
    let (root, mut engine) = labels("plain");
    under_a_destroyed_group(&mut engine, &["title"]);
    overflow_underline(&mut engine, "title");

    let found = save(&mut engine, "main.yaml", false).unwrap();
    let lost = numbers_lost(&found);
    assert_eq!(lost.len(), 1, "{found:?}");
    for said in ["`title`", "`UiText`", "`underline.thickness`"] {
        assert!(
            lost[0].message.contains(said),
            "{said}: {}",
            lost[0].message
        );
    }
    assert_eq!(thickness(&mut engine, "title"), Some(f32::INFINITY));
    let mut again = opened(&root, "main.yaml").unwrap();
    assert_eq!(thickness(&mut again, "title"), None);
}

#[test]
fn a_lost_number_beside_a_destroyed_reference_unpacks_its_instance() {
    let (root, mut engine) = labels("part");
    save(&mut engine, "main.yaml", false).unwrap();
    let before = text(&root, "main.yaml");
    under_a_destroyed_group(&mut engine, &["label-a/line"]);
    overflow_underline(&mut engine, "label-a/line");

    let found = save(&mut engine, "main.yaml", false).unwrap();
    let warned = unpacked_warnings(&found);
    assert_eq!(warned.len(), 1, "{found:?}");
    for said in ["`label-a`", "`UiText`", "part `line`", "not finite"] {
        assert!(warned[0].contains(said), "{said}: {}", warned[0]);
    }
    let lost = numbers_lost(&found);
    assert_eq!(lost.len(), 1, "{found:?}");
    for said in ["`label-a/line`", "`underline.thickness`"] {
        assert!(
            lost[0].message.contains(said),
            "{said}: {}",
            lost[0].message
        );
    }
    let written = text(&root, "main.yaml");
    assert_eq!(entry(&written, "label-a"), None, "{written}");
    assert_eq!(entry(&written, "label-b"), entry(&before, "label-b"));
    opened(&root, "main.yaml").unwrap();
}

#[test]
fn a_destroyed_reference_alone_loses_no_number() {
    let (root, mut engine) = labels("finite");
    under_a_destroyed_group(&mut engine, &["title", "label-a/line"]);

    let found = save(&mut engine, "main.yaml", false).unwrap();
    assert!(numbers_lost(&found).is_empty(), "{found:?}");
    assert!(unpacked_warnings(&found).is_empty(), "{found:?}");
    let written = text(&root, "main.yaml");
    assert!(entry(&written, "label-a").is_some(), "{written}");
    opened(&root, "main.yaml").unwrap();
}

// --- the words over a number the load does not call null -------------------------------------------

const FLOOR: &str = "\
format: 1
entities:
  - name: floor
    components:
      Transform: {}
      Collider:
        shape:
          sphere:
            radius: 0.5
        body: static
";

const SHADOWED: &str = "\
format: 1
entities:
  - name: lamp
    components:
      Transform: {}
      PointLight:
        shadow_distance: 10.0
        shadow_fade: 0.5
";

/// The refusal of a save over `scene` once `damage` is done, and the forced write's first finding,
/// each hold all of `said` and none of `unsaid`.
#[track_caller]
fn the_words_hold(
    tag: &str,
    scene: &str,
    damage: impl FnOnce(&mut Engine),
    said: &[&str],
    unsaid: &[&str],
) {
    let dir = ScratchDir::new(&format!("prefab-scene-words-{tag}"));
    std::fs::create_dir_all(&*dir).unwrap();
    std::fs::write(dir.join("main.yaml"), scene).unwrap();
    let mut engine = opened(&dir, "main.yaml").unwrap();
    damage(&mut engine);

    let refusal = save(&mut engine, "main.yaml", false).unwrap_err();
    assert_eq!(refusal.code.as_str(), "L3061", "{refusal:?}");
    assert_eq!(text(&dir, "main.yaml"), scene);
    let forced = save(&mut engine, "main.yaml", true).unwrap();
    assert_eq!(forced[0].severity, Severity::Error, "{forced:?}");
    for message in [&refusal.message, &forced[0].message] {
        for part in said {
            assert!(message.contains(part), "{part}: {message}");
        }
        for part in unsaid {
            assert!(!message.contains(part), "{part}: {message}");
        }
    }
}

#[test]
fn a_number_in_a_shape_the_load_cannot_match_is_named() {
    the_words_hold(
        "friction",
        FLOOR,
        |engine| {
            change::<Collider>(engine, "floor", |c| match &mut c.body {
                Body::Static(material) => material.friction = f32::INFINITY,
                other => panic!("{other:?}"),
            });
        },
        &[
            "`floor`",
            "`Collider`",
            "`body.static.friction`",
            "is not a finite number",
        ],
        &[],
    );
}

#[test]
fn a_number_whose_absence_breaks_another_rule_is_named() {
    the_words_hold(
        "distance",
        SHADOWED,
        |engine| {
            change::<PointLight>(engine, "lamp", |l| l.shadow_distance = Some(f32::INFINITY));
        },
        &[
            "`lamp`",
            "`PointLight`",
            "`shadow_distance`",
            "is not a finite number",
        ],
        &[],
    );
}

#[test]
fn a_fault_among_finite_numbers_says_no_more_than_the_load() {
    the_words_hold(
        "finite",
        SHADOWED,
        |engine| change::<PointLight>(engine, "lamp", |l| l.shadow_distance = None),
        &["shadow_fade"],
        &["finite number", "not finite"],
    );
}
