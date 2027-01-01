//! The engine reads and writes a project's files only inside the project: the places that open a
//! file themselves follow the rule the asset loads follow.

use std::path::{Path, PathBuf};

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_ecs::{SystemCtx, World};
use ludion_engine::{
    Engine, ModelSheetRequest, ModelView, Name, PairedSheetRequest, RunSave, SceneSwitch,
    content_root_yaml, font_table_faults, render_model_sheet, render_paired_sheet,
};
use ludion_protocol::command::{
    ComponentSetParams, MapSpawnParams, PrefabApplyParams, PrefabCreateParams, SceneCheckParams,
    SceneLoadParams, SceneSaveParams, SimStepParams,
};
use ludion_protocol::{Command, ResponseBody};
use ludion_testkit::ScratchDir;

const SCENE: &str = "\
format: 1
seed: 7
entities:
  - name: crate
    components:
      Transform: {}
";

const PREFAB: &str = "\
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
";

/// The links a test made, taken out before the scratch tree is removed.
#[derive(Default)]
struct Links(Vec<PathBuf>);

impl Links {
    /// A directory link `link` -> `target`; a junction on Windows, which needs no privilege.
    fn dir(&mut self, link: &Path, target: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        {
            // `cmd` reads a `/` as the start of a switch.
            let native = |path: &Path| path.components().collect::<PathBuf>();
            let made = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .args([native(link), native(target)])
                .output()
                .unwrap();
            assert!(made.status.success(), "{made:?}");
        }
        self.0.push(link.to_path_buf());
    }

    /// A file link, or `false` where the system makes none.
    fn file(&mut self, link: &Path, target: &Path) -> bool {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        if let Err(error) = std::os::windows::fs::symlink_file(target, link) {
            eprintln!("skipped: this system makes no file link ({error})");
            return false;
        }
        self.0.push(link.to_path_buf());
        true
    }
}

impl Drop for Links {
    fn drop(&mut self) {
        for link in &self.0 {
            let _ = std::fs::remove_dir(link).or_else(|_| std::fs::remove_file(link));
        }
    }
}

/// A scratch tree holding `project` (with its manifest and `main.yaml`) beside `elsewhere`.
fn tree(tag: &str) -> (ScratchDir, PathBuf, PathBuf) {
    let dir = ScratchDir::new(&format!("link-reads-{tag}"));
    let (project, elsewhere) = (dir.join("project"), dir.join("elsewhere"));
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::fs::write(project.join("ludion.toml"), "name = \"p\"\n").unwrap();
    write(&project, "main.yaml", SCENE);
    (dir, project, elsewhere)
}

fn write(root: &Path, file: &str, text: &str) {
    std::fs::write(root.join(file), text).unwrap();
}

fn read(root: &Path, file: &str) -> String {
    std::fs::read_to_string(root.join(file)).unwrap()
}

fn engine(project: &Path) -> Engine {
    let mut engine = Engine::builder().project_root(project).build().unwrap();
    engine.load_inline_scene(SCENE).unwrap();
    engine
}

fn load(engine: &mut Engine, path: &str) -> Result<(), Diagnostic> {
    engine
        .execute(Command::SceneLoad(SceneLoadParams {
            path: path.to_owned(),
        }))
        .map(drop)
}

fn save(engine: &mut Engine, path: &str, force: bool) -> Result<(), Diagnostic> {
    engine
        .execute(Command::SceneSave(SceneSaveParams {
            path: path.to_owned(),
            force,
        }))
        .map(drop)
}

/// A refusal names the link as written and nothing of where it leads.
fn refused_for(found: &Diagnostic, link: &str) {
    let said = format!("{found}");
    assert!(said.contains(link), "{said}");
    assert!(said.contains("link"), "{said}");
    assert!(!said.contains("elsewhere"), "{said}");
}

#[test]
fn scene_load_and_check_refuse_a_scene_behind_a_link_out() {
    let (_dir, project, elsewhere) = tree("load");
    let mut links = Links::default();
    write(&elsewhere, "a.yaml", SCENE);
    links.dir(&project.join("levels"), &elsewhere);
    let mut engine = engine(&project);
    let found = load(&mut engine, "levels/a.yaml").unwrap_err();
    assert_eq!(found.code, code::WIRE_PATH_OUTSIDE_ROOT, "{found}");
    refused_for(&found, "levels");
    assert!(
        found
            .help
            .as_deref()
            .unwrap()
            .contains("LUDION_FOLLOW_LINKS=1")
    );
    let checked = engine
        .execute(Command::SceneCheck(SceneCheckParams {
            path: "levels/a.yaml".into(),
        }))
        .unwrap();
    let ResponseBody::SceneChecked { valid, diagnostics } = checked.body else {
        panic!("{:?}", checked.body);
    };
    assert!(!valid);
    refused_for(&diagnostics[0], "levels");
}

#[test]
fn a_base_and_a_prefab_behind_a_link_out_are_refused() {
    let (_dir, project, elsewhere) = tree("base");
    let mut links = Links::default();
    write(&elsewhere, "base.yaml", SCENE);
    write(&elsewhere, "lamp.prefab.yaml", PREFAB);
    links.dir(&project.join("shared"), &elsewhere);
    write(
        &project,
        "child.yaml",
        "format: 1\nbase: shared/base.yaml\nentities: []\n",
    );
    write(
        &project,
        "lit.yaml",
        "format: 1\nentities:\n  - name: l\n    prefab: shared/lamp.prefab.yaml\n",
    );
    let mut engine = engine(&project);
    for path in ["child.yaml", "lit.yaml"] {
        refused_for(&load(&mut engine, path).unwrap_err(), "shared");
    }
}

#[test]
fn a_font_table_that_is_a_link_out_is_a_fault() {
    let (_dir, project, elsewhere) = tree("fonts");
    let mut links = Links::default();
    write(
        &elsewhere,
        "fonts.yaml",
        "format: 1\nkind: fonts\nfonts: {}\n",
    );
    if links.file(&project.join("fonts.yaml"), &elsewhere.join("fonts.yaml")) {
        let faults = font_table_faults(&project);
        refused_for(&faults[0].1, "fonts.yaml");
    }
}

fn to_near(world: &mut World, _ctx: &SystemCtx) {
    request(world, "near.yaml");
}

fn to_linked(world: &mut World, _ctx: &SystemCtx) {
    request(world, "levels/a.yaml");
}

fn request(world: &mut World, path: &str) {
    if let Some(switch) = world.resource_mut::<SceneSwitch>() {
        switch.request(path.to_owned(), "far".to_owned(), Vec::new());
    }
}

/// The entities after a tick in which `system` asked for a scene.
fn switched(project: &Path, system: fn(&mut World, &SystemCtx)) -> Vec<String> {
    let mut engine = Engine::builder()
        .project_root(project)
        .system("switch", system)
        .build()
        .unwrap();
    engine.load_inline_scene(SCENE).unwrap();
    step(&mut engine, 2);
    names(engine.world_mut())
}

fn step(engine: &mut Engine, ticks: u64) {
    engine
        .execute(Command::SimStep(SimStepParams { ticks, hash: false }))
        .unwrap();
}

#[test]
fn a_scene_switch_does_not_follow_a_link_out() {
    let (_dir, project, elsewhere) = tree("switch");
    let mut links = Links::default();
    let far = "format: 1\nentities:\n  - name: far\n    components:\n      Transform: {}\n";
    write(&elsewhere, "a.yaml", far);
    links.dir(&project.join("levels"), &elsewhere);
    // The same switch inside the project goes through: the refusal is the link's.
    write(&project, "near.yaml", far);
    assert_eq!(switched(&project, to_near), ["far"]);
    assert_eq!(switched(&project, to_linked), ["crate"]);
}

fn names(world: &mut World) -> Vec<String> {
    world
        .query_ids::<(&Name,)>()
        .map(|(_, (name,))| name.0.clone())
        .collect()
}

#[test]
fn links_inside_the_project_are_read_and_saved_through() {
    let (_dir, project, _elsewhere) = tree("inside");
    let mut links = Links::default();
    std::fs::create_dir_all(project.join("levels")).unwrap();
    write(&project, "levels/a.yaml", SCENE);
    links.dir(&project.join("again"), &project.join("levels"));
    let alias = project.parent().unwrap().join("alias");
    links.dir(&alias, &project);
    for root in [&project, &alias] {
        let mut engine = engine(root);
        load(&mut engine, "again/a.yaml").unwrap();
        save(&mut engine, "again/b.yaml", false).unwrap();
        assert!(project.join("levels/b.yaml").is_file());
        std::fs::remove_file(project.join("levels/b.yaml")).unwrap();
    }
}

#[test]
fn a_save_is_not_written_through_a_folder_link_out() {
    let (_dir, project, elsewhere) = tree("save-out");
    let mut links = Links::default();
    links.dir(&project.join("levels"), &elsewhere);
    let mut engine = engine(&project);
    for force in [false, true] {
        let found = save(&mut engine, "levels/a.yaml", force).unwrap_err();
        refused_for(&found, "levels");
    }
    assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);
}

#[test]
fn a_save_onto_a_link_is_refused_wherever_it_leads() {
    let (_dir, project, elsewhere) = tree("save-onto");
    let mut links = Links::default();
    write(&project, "held.yaml", SCENE);
    write(&elsewhere, "held.yaml", SCENE);
    for (name, target) in [("near.yaml", &project), ("far.yaml", &elsewhere)] {
        let link = project.join(name);
        if !links.file(&link, &target.join("held.yaml")) {
            return;
        }
        let mut engine = engine(&project);
        for force in [false, true] {
            refused_for(&save(&mut engine, name, force).unwrap_err(), name);
        }
        assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(read(target, "held.yaml"), SCENE);
    }
}

#[test]
fn prefab_writes_refuse_a_link() {
    let (_dir, project, elsewhere) = tree("prefab-write");
    let mut links = Links::default();
    links.dir(&project.join("shared"), &elsewhere);
    let mut engine = engine(&project);
    let entity = engine
        .world_mut()
        .query_ids::<(&Name,)>()
        .map(|(id, _)| id)
        .next()
        .unwrap();
    let found = engine
        .create_prefab(&[entity], "shared/new.prefab.yaml")
        .unwrap_err();
    refused_for(&found[0], "shared");
    assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);

    write(&project, "held.prefab.yaml", PREFAB);
    let link = project.join("lamp.prefab.yaml");
    if !links.file(&link, &project.join("held.prefab.yaml")) {
        return;
    }
    let ids = ludion_engine::spawn_prefab(
        engine.world_mut(),
        "lamp.prefab.yaml",
        None,
        Some("lamp-1"),
        false,
    )
    .unwrap();
    let moved = ludion_components::Transform {
        translation: [0.0, 5.0, 0.0],
        rotation: [0.0; 3],
        scale: [1.0; 3],
    };
    engine.world_mut().insert(ids[1], moved).unwrap();
    let found = engine.apply_prefab(ids[0], None).unwrap_err();
    refused_for(&found[0], "lamp.prefab.yaml");
    assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
    assert_eq!(read(&project, "held.prefab.yaml"), PREFAB);
}

#[test]
fn a_prefab_write_over_the_wire_follows_no_link_out() {
    let (_dir, project, elsewhere) = tree("prefab-wire-out");
    let shared = project.join("shared");
    std::fs::create_dir_all(&shared).unwrap();
    write(&shared, "lamp.prefab.yaml", PREFAB);
    write(&elsewhere, "lamp.prefab.yaml", PREFAB);
    let mut engine = engine(&project);
    let plain = engine
        .world_mut()
        .query_ids::<(&Name,)>()
        .map(|(id, _)| id)
        .next()
        .unwrap();
    let ids = ludion_engine::spawn_prefab(
        engine.world_mut(),
        "shared/lamp.prefab.yaml",
        None,
        Some("lamp-1"),
        false,
    )
    .unwrap();
    let moved = ludion_components::Transform {
        translation: [0.0, 5.0, 0.0],
        rotation: [0.0; 3],
        scale: [1.0; 3],
    };
    engine.world_mut().insert(ids[1], moved).unwrap();
    // The folder the instance came from is replaced by a link out under the session.
    std::fs::remove_dir_all(&shared).unwrap();
    let mut links = Links::default();
    links.dir(&shared, &elsewhere);

    let applied = engine
        .execute(Command::PrefabApply(PrefabApplyParams {
            instance: ids[0],
            parts: None,
        }))
        .unwrap_err();
    refused_for(&applied, "shared");
    for path in ["shared/lamp.prefab.yaml", "shared/new.prefab.yaml"] {
        let created = engine
            .execute(Command::PrefabCreate(PrefabCreateParams {
                entities: vec![plain],
                path: path.to_owned(),
            }))
            .unwrap_err();
        refused_for(&created, "shared");
    }
    assert_eq!(read(&elsewhere, "lamp.prefab.yaml"), PREFAB);
    assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 1);
}

/// The limit is the project, wherever in it the engine's root is and however it is spelled.
#[test]
fn a_prefab_write_stays_in_the_project_from_another_root() {
    let (dir, project, elsewhere) = tree("prefab-other-root");
    write(&elsewhere, "lamp.prefab.yaml", PREFAB);
    let scenes = project.join("scenes");
    std::fs::create_dir_all(&scenes).unwrap();
    let mut links = Links::default();
    links.dir(&scenes.join("out"), &elsewhere);
    let alias = dir.join("alias");
    links.dir(&alias, &project);

    for root in [scenes.clone(), alias.join("scenes"), alias.clone()] {
        let mut engine = engine(&root);
        let entity = engine
            .world_mut()
            .query_ids::<(&Name,)>()
            .map(|(id, _)| id)
            .next()
            .unwrap();
        let link_out = if root == alias { "scenes/out" } else { "out" };
        let absolute = elsewhere.join("new.prefab.yaml");
        let absolute = absolute.to_string_lossy();
        let linked = format!("{link_out}/new.prefab.yaml");
        for (path, refusal) in [
            (absolute.as_ref(), code::WIRE_PATH_OUTSIDE_ROOT),
            ("../new.prefab.yaml", code::WIRE_PATH_OUTSIDE_ROOT),
            (linked.as_str(), code::PREFAB_CREATE),
        ] {
            let found = engine
                .execute(Command::PrefabCreate(PrefabCreateParams {
                    entities: vec![entity],
                    path: path.to_owned(),
                }))
                .unwrap_err();
            assert_eq!(found.code, refusal, "{root:?} {path}: {found}");
        }
        // `component.set` can give an entity any source, so `prefab.apply` trusts none.
        for source in [
            absolute.as_ref(),
            "../lamp.prefab.yaml",
            &format!("{link_out}/lamp.prefab.yaml"),
        ] {
            engine
                .execute(Command::ComponentSet(ComponentSetParams {
                    entity,
                    component: "PrefabInstance".to_owned(),
                    value: serde_json::json!({"source": source, "part": "base", "root": entity}),
                }))
                .unwrap();
            engine
                .execute(Command::PrefabApply(PrefabApplyParams {
                    instance: entity,
                    parts: None,
                }))
                .expect_err(source);
        }
    }
    assert_eq!(read(&elsewhere, "lamp.prefab.yaml"), PREFAB);
    assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 1);
}

/// As [`a_prefab_write_stays_in_the_project_from_another_root`], for a scene save, forced or not.
#[test]
fn a_scene_save_stays_in_the_project_from_another_root() {
    let (dir, project, elsewhere) = tree("save-other-root");
    write(&elsewhere, "there.yaml", "outside\n");
    let scenes = project.join("scenes");
    std::fs::create_dir_all(&scenes).unwrap();
    let mut links = Links::default();
    links.dir(&scenes.join("out"), &elsewhere);
    let alias = dir.join("alias");
    links.dir(&alias, &project);

    for root in [scenes.clone(), alias.join("scenes"), alias.clone()] {
        let mut engine = engine(&root);
        let link_out = if root == alias { "scenes/out" } else { "out" };
        let absolute = elsewhere.join("new.yaml");
        for path in [
            absolute.to_string_lossy().into_owned(),
            "../new.yaml".to_owned(),
            format!("{link_out}/new.yaml"),
            format!("{link_out}/there.yaml"),
        ] {
            for force in [false, true] {
                let found = save(&mut engine, &path, force).unwrap_err();
                assert_eq!(
                    found.code,
                    code::WIRE_PATH_OUTSIDE_ROOT,
                    "{root:?} {path} force {force}: {found}"
                );
            }
        }
    }
    assert_eq!(read(&elsewhere, "there.yaml"), "outside\n");
    assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 1);
}

fn suspend(world: &mut World, _ctx: &SystemCtx) {
    if let Some(run) = world.resource_mut::<RunSave>() {
        run.suspend();
    }
}

#[test]
fn a_players_save_behind_a_link_still_loads_and_saves() {
    let (_dir, project, elsewhere) = tree("player");
    let mut links = Links::default();
    links.dir(&project.join("save"), &elsewhere);
    let boot = || {
        let mut engine = Engine::builder()
            .project_root(&project)
            .run_save()
            .persist_profile()
            .system("suspend", suspend)
            .build()
            .unwrap();
        engine.load_inline_scene(SCENE).unwrap();
        engine
    };
    let mut engine = boot();
    engine.advance_live();
    engine.advance_live();
    assert!(elsewhere.join("suspend.json").is_file());
    let engine = boot();
    assert!(
        engine
            .world()
            .resource::<RunSave>()
            .unwrap()
            .pending()
            .is_some()
    );
}

#[test]
fn a_map_spawn_reads_no_map_through_a_link_out() {
    let (_dir, project, elsewhere) = tree("map-spawn");
    let mut links = Links::default();
    write(
        &elsewhere,
        "ossuary.kit.yaml",
        "format: 1\nkind: map-kit\nname: k\ntiles:\n  \".\":\n    - name: floor\n      shape: cube\n",
    );
    write(
        &elsewhere,
        "crypt.map.yaml",
        "format: 1\nkind: map\nname: crypt\nkit: ossuary.kit.yaml\ncell_size: 2.0\norigin:\n  - 0.0\n  - 0.0\nrows:\n  - \".\"\n",
    );
    links.dir(&project.join("rooms"), &elsewhere);
    let mut engine = engine(&project);
    let found = engine
        .execute(Command::MapSpawn(MapSpawnParams {
            map: "rooms/crypt.map.yaml".to_owned(),
            kit: None,
            seed: None,
            mirror: None,
            placement: None,
            name: None,
        }))
        .map(drop)
        .unwrap_err();
    refused_for(&found, "rooms");
}

/// A project whose `levels/` folder has been loaded from and is then replaced by a link out.
fn swapped(tag: &str) -> (ScratchDir, PathBuf, PathBuf, Engine, Links) {
    let (dir, project, elsewhere) = tree(tag);
    let levels = project.join("levels");
    std::fs::create_dir_all(&levels).unwrap();
    write(&levels, "a.yaml", SCENE);
    write(
        &project,
        "based.yaml",
        "format: 1\nbase: levels/a.yaml\nentities: []\n",
    );
    let mut engine = engine(&project);
    load(&mut engine, "based.yaml").unwrap();
    std::fs::remove_dir_all(&levels).unwrap();
    write(&elsewhere, "a.yaml", SCENE);
    let mut links = Links::default();
    links.dir(&levels, &elsewhere);
    (dir, project, elsewhere, engine, links)
}

#[test]
fn a_folder_replaced_by_a_link_out_is_seen_by_the_next_save() {
    let (_dir, _project, elsewhere, mut engine, _links) = swapped("swap-save");
    let found = save(&mut engine, "levels/new.yaml", false).unwrap_err();
    refused_for(&found, "levels");
    assert!(!elsewhere.join("new.yaml").exists());
    // The help of a refused write does not offer what never allows one.
    let help = found.help.unwrap();
    assert!(!help.contains("LUDION_FOLLOW_LINKS"), "{help}");
}

#[test]
fn a_folder_replaced_by_a_link_out_is_seen_by_the_first_load() {
    let (_dir, _project, _elsewhere, mut engine, _links) = swapped("swap-load");
    refused_for(&load(&mut engine, "levels/a.yaml").unwrap_err(), "levels");
}

#[test]
fn a_folder_replaced_by_a_link_out_is_seen_by_scene_check() {
    let (_dir, _project, _elsewhere, mut engine, _links) = swapped("swap-check");
    let checked = engine
        .execute(Command::SceneCheck(SceneCheckParams {
            path: "levels/a.yaml".to_owned(),
        }))
        .unwrap();
    let ResponseBody::SceneChecked { valid, diagnostics } = checked.body else {
        panic!("{checked:?}");
    };
    assert!(!valid);
    refused_for(&diagnostics[0], "levels");
}

#[test]
fn the_content_walk_enters_no_link_out_and_no_link_to_a_folder_it_lies_in() {
    let (_dir, project, elsewhere) = tree("walk");
    let mut links = Links::default();
    write(&elsewhere, "secret.yaml", SCENE);
    std::fs::create_dir_all(project.join("sub")).unwrap();
    write(&project, "sub/x.yaml", SCENE);
    links.dir(&project.join("shared"), &elsewhere);
    links.dir(&project.join("alias"), &project.join("sub"));
    links.dir(&project.join("sub/back"), &project);
    let keys: Vec<String> = content_root_yaml(&project, None)
        .into_iter()
        .map(|(key, _)| key)
        .collect();
    assert_eq!(keys, ["alias/x.yaml", "main.yaml", "sub/x.yaml"]);
}

const PALETTE: &str = "format: 1\nkind: palette\npalette:\n  A:\n    color: \"#cc4422\"\n";
const PART: &str = "format: 1\nkind: part\nsize:\n  - 1\n  - 1\n  - 1\nslices:\n  -\n    - \"A\"\n";
const VOXEL: &str = "format: 1\nkind: voxel\nsize:\n  - 1\n  - 1\n  - 1\npalette:\n  from: lib/p.palette.yaml\nslices:\n  -\n    - \"A\"\n";
const ASSEMBLY: &str = "format: 1\nkind: assembly\nsize:\n  - 1\n  - 1\n  - 1\npalette:\n  from: lib/p.palette.yaml\nparts:\n  - name: body\n    file: m.part.yaml\n    place:\n      - 0\n      - 0\n      - 0\n";

#[test]
fn a_shared_palette_behind_a_link_out_is_not_read_for_a_scene() {
    let (_dir, project, elsewhere) = tree("palette");
    let mut links = Links::default();
    write(&project, "m.voxel.yaml", VOXEL);
    write(&project, "m.assembly.yaml", ASSEMBLY);
    write(&project, "m.part.yaml", PART);
    write(&elsewhere, "p.palette.yaml", PALETTE);
    links.dir(&project.join("lib"), &elsewhere);
    for (shape, model) in [("voxel", "m.voxel.yaml"), ("assembly", "m.assembly.yaml")] {
        let scene = format!(
            "format: 1\nentities:\n  - name: m\n    components:\n      Transform: {{}}\n      Mesh:\n        shape:\n          {shape}: {model}\n"
        );
        write(&project, "shown.yaml", &scene);
        let mut engine = engine(&project);
        let checked = engine
            .execute(Command::SceneCheck(SceneCheckParams {
                path: "shown.yaml".into(),
            }))
            .unwrap();
        let ResponseBody::SceneChecked { valid, diagnostics } = checked.body else {
            panic!("{:?}", checked.body);
        };
        assert!(!valid, "{model}");
        assert_eq!(diagnostics[0].code, code::CONTENT_PATH_OUTSIDE_ROOT);
        refused_for(&diagnostics[0], "lib");
        // A load opens no model: the read that draws it is refused.
        load(&mut engine, "shown.yaml").unwrap();
        let found = engine.extract_present_scene().map(drop).unwrap_err();
        assert_eq!(found.code, code::CONTENT_PATH_OUTSIDE_ROOT, "{found}");
        refused_for(&found, "lib");
    }
}

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

#[test]
fn a_model_sheet_reads_no_part_through_a_link_out() {
    let (_dir, project, elsewhere) = tree("sheets");
    let mut links = Links::default();
    let voxels = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/gallery/voxels");
    copy_tree(&voxels, &project.join("models"));
    copy_tree(&voxels.join("parts"), &elsewhere.join("parts"));
    std::fs::remove_dir_all(project.join("models/parts")).unwrap();
    links.dir(&project.join("models/parts"), &elsewhere.join("parts"));
    let assembly = project.join("models/humanoid.assembly.yaml");
    let anvil = project.join("models/anvil.voxel.yaml");
    // Alone, and copied beside another model for a lineup.
    for models in [
        &[assembly.as_path()][..],
        &[assembly.as_path(), anvil.as_path()][..],
    ] {
        let found = render_model_sheet(&ModelSheetRequest::new(models, 320, 240)).unwrap_err();
        assert_eq!(found[0].code, code::CONTENT_PATH_OUTSIDE_ROOT, "{found:?}");
        refused_for(&found[0], "parts");
    }
    let found = render_paired_sheet(&PairedSheetRequest {
        document: &project.join("models/choke.paired.yaml"),
        view: ModelView::Front,
        time: None,
        strip: None,
        width: 320,
        height: 240,
    })
    .unwrap_err();
    // The role that does not load comes first, the part's refusal after it.
    let part = found
        .iter()
        .find(|diagnostic| diagnostic.code == code::CONTENT_PATH_OUTSIDE_ROOT)
        .unwrap_or_else(|| panic!("{found:?}"));
    refused_for(part, "parts");
}

#[derive(serde::Serialize, serde::Deserialize, schemars::JsonSchema, Clone)]
struct Rules {
    lives: u32,
}

const ROOM: &str = "format: 1\nkind: map\nname: room\nkit: kit.yaml\ncell_size: 2.0\norigin:\n  - 0.0\n  - 0.0\nrows:\n  - \"####\"\n  - \"#..#\"\n  - \"#..#\"\n  - \"####\"\nmarkers:\n  - name: spawn\n    kind: torch\n    x: 5.0\n    z: 5.0\n";

fn spawn(engine: &mut Engine, map: &str, kit: Option<&str>) -> Result<(), Diagnostic> {
    engine
        .execute(Command::MapSpawn(
            ludion_protocol::command::MapSpawnParams {
                map: map.to_owned(),
                kit: kit.map(str::to_owned),
                seed: None,
                mirror: None,
                placement: None,
                name: None,
            },
        ))
        .map(drop)
}

/// The first spawn shows that the fixture is good, so the refusals are the link's.
#[test]
fn a_map_spawn_reads_no_kit_through_a_link_out() {
    let (_dir, project, elsewhere) = tree("map-kit");
    let mut links = Links::default();
    let kit = Path::new(env!("CARGO_MANIFEST_DIR")).join("../ludion-cli/tests/fixtures/kit.yaml");
    for at in [&project, &elsewhere] {
        std::fs::copy(&kit, at.join("kit.yaml")).unwrap();
        write(at, "room.map.yaml", ROOM);
    }
    links.dir(&project.join("shared"), &elsewhere);
    let mut engine = engine(&project);
    spawn(&mut engine, "room.map.yaml", None).unwrap();
    refused_for(
        &spawn(&mut engine, "shared/room.map.yaml", None).unwrap_err(),
        "shared",
    );
    refused_for(
        &spawn(&mut engine, "room.map.yaml", Some("shared/kit.yaml")).unwrap_err(),
        "shared",
    );
}

/// Every verb that looks at `levels` first, then the folder becomes a link out.
#[test]
fn a_folder_swapped_during_a_session_is_seen_by_every_next_verb() {
    for first in ["load", "check", "save"] {
        for then in ["load", "check", "save", "force", "prefab"] {
            let (_dir, project, elsewhere) = tree(&format!("swap-{first}-{then}"));
            let mut links = Links::default();
            let levels = project.join("levels");
            std::fs::create_dir_all(&levels).unwrap();
            write(&levels, "base.yaml", SCENE);
            write(
                &levels,
                "a.yaml",
                "format: 1\nbase: base.yaml\nentities: []\n",
            );
            let mut engine = engine(&project);
            let check = |engine: &mut Engine| {
                let body = engine
                    .execute(Command::SceneCheck(SceneCheckParams {
                        path: "levels/base.yaml".into(),
                    }))
                    .unwrap()
                    .body;
                let ResponseBody::SceneChecked { valid, diagnostics } = body else {
                    panic!()
                };
                if valid {
                    Ok(())
                } else {
                    Err(diagnostics[0].clone())
                }
            };
            match first {
                "load" => load(&mut engine, "levels/a.yaml").unwrap(),
                "check" => check(&mut engine).unwrap(),
                _ => save(&mut engine, "levels/new.yaml", false).unwrap(),
            }
            // A check last leaves the folder remembered, whatever came before.
            check(&mut engine).unwrap();
            write(&elsewhere, "base.yaml", SCENE);
            std::fs::remove_dir_all(&levels).unwrap();
            links.dir(&levels, &elsewhere);
            let before = std::fs::read_dir(&elsewhere).unwrap().count();
            let id = engine
                .world_mut()
                .query_ids::<(&Name,)>()
                .map(|(id, _)| id)
                .next()
                .unwrap();
            let found = match then {
                "load" => load(&mut engine, "levels/base.yaml"),
                "check" => check(&mut engine),
                "save" => save(&mut engine, "levels/out.yaml", false),
                "force" => save(&mut engine, "levels/base.yaml", true),
                _ => engine
                    .create_prefab(&[id], "levels/p.prefab.yaml")
                    .map(drop)
                    .map_err(|mut found| found.remove(0)),
            };
            let after = std::fs::read_dir(&elsewhere).unwrap().count();
            let held = read(&elsewhere, "base.yaml");
            assert_eq!(after, before, "{first}/{then}: written outside");
            assert_eq!(held, SCENE, "{first}/{then}: overwritten outside");
            let found = found.expect_err(&format!("{first}/{then}: the link was followed"));
            refused_for(&found, "levels");
            if matches!(then, "save" | "force" | "prefab") {
                let help = found.help.unwrap_or_default();
                assert!(
                    !help.contains("LUDION_FOLLOW_LINKS"),
                    "{then} advises: {help}"
                );
            }
        }
    }
}

/// Nothing names the linked folder, so a game with data documents still starts.
#[test]
fn an_unnamed_linked_folder_does_not_stop_a_game_with_data_documents() {
    let (_dir, project, elsewhere) = tree("walk-data");
    let mut links = Links::default();
    write(&project, "rules.yaml", "format: 1\nkind: rules\nlives: 3\n");
    write(
        &elsewhere,
        "rules.yaml",
        "format: 1\nkind: rules\nlives: 9\n",
    );
    write(&elsewhere, "b.yaml", SCENE);
    std::fs::create_dir_all(project.join("sub")).unwrap();
    links.dir(&project.join("refs"), &elsewhere);
    links.dir(&project.join("sub/back"), &project);
    let mut engine = Engine::builder()
        .project_root(&project)
        .doc_singleton::<Rules>("rules")
        .build()
        .unwrap();
    engine.load_inline_scene(SCENE).unwrap();
    load(&mut engine, "main.yaml").unwrap();
}

/// The help of a file that is missing behind a link out holds no name of the folder there.
#[test]
fn a_missing_file_behind_a_link_out_gets_no_name_from_outside() {
    let (_dir, project, elsewhere) = tree("suggest");
    let mut links = Links::default();
    links.dir(&project.join("art"), &elsewhere);
    for file in ["herp.png", "bolt.atlas.yml", "rocks.mesh.yaml"] {
        write(&elsewhere, file, "");
    }
    let registry = ludion_engine::builtin_registry();
    let sprites = "format: 1\nentities:\n  - name: a\n    components:\n      Transform: {}\n      Sprite:\n        texture: art/hero.png\n  - name: b\n    components:\n      Transform: {}\n      Sprite:\n        atlas: art/bolt.atlas.yaml\n        frame: f\n";
    let scene = ludion_scene::check(sprites, &registry).unwrap();
    let world = ludion_scene::instantiate(&scene, &registry).unwrap();
    let root = ludion_assets::AssetRoot::content(&project);
    let mut found = ludion_engine::extract(&world, (64, 64), root).expect_err("nothing is read");
    found.extend(ludion_engine::scene_atlas_diagnostics(&project, &scene));

    let visuals = ludion_engine::ProjectileVisuals {
        fallback: ludion_engine::ProjectileVisual {
            look: ludion_engine::ProjectileLook::Mesh {
                asset: "art/rock.mesh.yaml".to_string(),
            },
            ..ludion_engine::ProjectileVisual::default()
        },
        ..ludion_engine::ProjectileVisuals::default()
    };
    let built = Engine::builder()
        .project_root(&project)
        .projectiles(ludion_engine::ProjectileConfig::default())
        .projectile_visuals(visuals)
        .build();
    found.push(built.err().expect("the look is not read"));

    assert!(found.len() >= 3, "{found:?}");
    for fault in &found {
        refused_for(fault, "art");
        let said = fault.to_string();
        for name in ["herp", "atlas.yml", "rocks"] {
            assert!(!said.contains(name), "{said}");
        }
    }
}
