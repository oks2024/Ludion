//! Links that lead out of a project: a load, `check-scene` and a save judge them alike, and only the
//! user's own environment can have them followed.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use ludion_engine::Engine;
use ludion_protocol::Command as Wire;
use ludion_protocol::command::{SceneLoadParams, SceneSaveParams};
use ludion_testkit::ScratchDir;

const VARIABLE: &str = "LUDION_FOLLOW_LINKS";

const BASE: &str = "format: 1\nentities:\n  - name: floor\n    components:\n      Transform: {}\n";
const PREFAB: &str = "format: 1\nkind: prefab\nname: lamp\nentities:\n  - name: bulb\n    components:\n      Transform: {}\n";

/// The scenes of a project that each name a file below `shared/`.
const SCENES: [(&str, &str); 3] = [
    (
        "based.yaml",
        "format: 1\nbase: shared/base.yaml\nentities: []\n",
    ),
    (
        "placed.yaml",
        "format: 1\nentities:\n  - name: l\n    prefab: shared/lamp.prefab.yaml\n",
    ),
    (
        "meshed.yaml",
        "format: 1\nentities:\n  - name: rock\n    components:\n      Mesh:\n        shape:\n          asset: shared/rock.mesh.yaml\n",
    ),
];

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
            let made = Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .args([native(link), native(target)])
                .output()
                .unwrap();
            assert!(made.status.success(), "{made:?}");
        }
        self.0.push(link.to_path_buf());
    }

    fn remove(&mut self, link: &Path) {
        std::fs::remove_dir(link)
            .or_else(|_| std::fs::remove_file(link))
            .unwrap();
        self.0.retain(|held| held != link);
    }
}

impl Drop for Links {
    fn drop(&mut self) {
        for link in &self.0 {
            let _ = std::fs::remove_dir(link).or_else(|_| std::fs::remove_file(link));
        }
    }
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// The files `shared/` holds.
fn fill(shared: &Path) {
    let mesh = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/good_mesh.mesh.yaml");
    write(&shared.join("base.yaml"), BASE);
    write(&shared.join("lamp.prefab.yaml"), PREFAB);
    write(
        &shared.join("rock.mesh.yaml"),
        &std::fs::read_to_string(mesh).unwrap(),
    );
}

/// A `project` with its manifest and scenes, beside `elsewhere`, which holds what `shared/` does.
fn tree(tag: &str) -> (ScratchDir, PathBuf, PathBuf) {
    let dir = ScratchDir::new(&format!("cli-links-{tag}"));
    let (project, elsewhere) = (dir.join("project"), dir.join("elsewhere"));
    write(&project.join("ludion.toml"), "name = \"p\"\n");
    for (name, text) in SCENES {
        write(&project.join(name), text);
    }
    fill(&elsewhere);
    (dir, project, elsewhere)
}

/// Runs `ludion` in `folder`, with the variable as `follow` says.
fn ludion(folder: &Path, args: &[&str], follow: Option<&str>) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ludion"));
    command.args(args).current_dir(folder).env_remove(VARIABLE);
    if let Some(value) = follow {
        command.env(VARIABLE, value);
    }
    command.output().expect("run ludion")
}

fn said(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn refused(output: &Output, link: &str) {
    let said = said(output);
    assert!(!output.status.success(), "{said}");
    assert!(said.contains(link) && said.contains("link"), "{said}");
    assert!(said.contains("LUDION_FOLLOW_LINKS=1"), "{said}");
}

fn load(engine: &mut Engine, path: &str) -> Result<(), String> {
    engine
        .execute(Wire::SceneLoad(SceneLoadParams {
            path: path.to_owned(),
        }))
        .map(drop)
        .map_err(|found| found.to_string())
}

/// A save over the scene's own file, which the engine judges as a load would before writing.
fn save(engine: &mut Engine, path: &str) -> Result<String, String> {
    engine
        .execute(Wire::SceneSave(SceneSaveParams {
            path: path.to_owned(),
            force: false,
        }))
        .map(|response| format!("{:?}", response.body))
        .map_err(|found| found.to_string())
}

#[test]
fn load_check_scene_and_a_save_give_one_answer_about_a_link() {
    let (dir, project, elsewhere) = tree("one-answer");
    let mut links = Links::default();
    let shared = project.join("shared");
    let alias = dir.join("alias");
    links.dir(&alias, &project);
    std::fs::create_dir_all(project.join("real")).unwrap();
    fill(&project.join("real"));

    for (name, _) in SCENES {
        // A link inside the project, and the project reached through a link.
        links.dir(&shared, &project.join("real"));
        for root in [&project, &alias] {
            let checked = ludion(root, &["check-scene", name], None);
            assert!(checked.status.success(), "{name}: {}", said(&checked));
            let mut engine = Engine::with_project_root(root);
            load(&mut engine, name).unwrap_or_else(|found| panic!("{name}: {found}"));
            let saved = save(&mut engine, name).unwrap();
            assert!(!saved.contains("will not load"), "{name}: {saved}");
        }
        // The same files behind a link out: loaded while inside, then swapped under the session.
        let mut engine = Engine::with_project_root(&project);
        load(&mut engine, name).unwrap();
        links.remove(&shared);
        links.dir(&shared, &elsewhere);

        refused(&ludion(&project, &["check-scene", name], None), "shared");
        let loaded = load(&mut Engine::with_project_root(&project), name);
        let before = std::fs::read_to_string(project.join(name)).unwrap();
        let saved = save(&mut engine, name);
        if name == "meshed.yaml" {
            // A load does not open a mesh, linked or missing: the read that draws it is refused.
            loaded.unwrap();
            saved.unwrap();
            let root = ludion_assets::AssetRoot::content(&project);
            let found = ludion_assets::load_bytes(root, "shared/rock.mesh.yaml").unwrap_err();
            assert!(found.message.contains("shared"), "{found}");
            write(
                &project.join("gone.yaml"),
                &SCENES[2].1.replace("shared/", "none/"),
            );
            load(&mut Engine::with_project_root(&project), "gone.yaml").unwrap();
        } else {
            let found = loaded.expect_err(name);
            assert!(found.contains("shared"), "{name}: {found}");
            let found = saved.expect_err(name);
            assert!(found.contains("shared"), "{name}: {found}");
            assert_eq!(std::fs::read_to_string(project.join(name)).unwrap(), before);
        }
        links.remove(&shared);
    }
}

#[test]
fn no_file_of_a_project_has_links_followed() {
    let (_dir, project, elsewhere) = tree("switch-on");
    let mut links = Links::default();
    links.dir(&project.join("shared"), &elsewhere);
    write(
        &project.join("ludion.toml"),
        "name = \"p\"\nLUDION_FOLLOW_LINKS = \"1\"\n[env]\nLUDION_FOLLOW_LINKS = \"1\"\n",
    );
    write(
        &project.join(".cargo/config.toml"),
        "[env]\nLUDION_FOLLOW_LINKS = { value = \"1\", force = true }\n",
    );
    write(&project.join(".ludion/env"), "LUDION_FOLLOW_LINKS=1\n");
    write(
        &project.join(".ludion/settings.toml"),
        "LUDION_FOLLOW_LINKS = \"1\"\n",
    );
    write(
        &project.join("asking.yaml"),
        "# LUDION_FOLLOW_LINKS=1\nformat: 1\nname: LUDION_FOLLOW_LINKS=1\nbase: shared/base.yaml\nentities: []\n",
    );
    refused(
        &ludion(&project, &["check-scene", "asking.yaml"], None),
        "shared",
    );
}

#[test]
fn the_users_variable_follows_a_link_and_says_so_once() {
    let (_dir, project, elsewhere) = tree("follow");
    let mut links = Links::default();
    links.dir(&project.join("shared"), &elsewhere);
    write(
        &project.join("both.yaml"),
        "format: 1\nbase: shared/base.yaml\nentities:\n  - name: l\n    prefab: shared/lamp.prefab.yaml\n",
    );

    let followed = ludion(&project, &["check-scene", "both.yaml"], Some("1"));
    let text = said(&followed);
    assert!(followed.status.success(), "{text}");
    assert_eq!(text.matches("is followed").count(), 1, "{text}");
    assert!(
        text.contains("shared") && !text.contains("elsewhere"),
        "{text}"
    );

    for value in ["0", "true", ""] {
        let output = ludion(&project, &["check-scene", "both.yaml"], Some(value));
        refused(&output, "shared");
        let text = said(&output);
        assert_eq!(
            text.matches("read as unset").count(),
            1,
            "{value:?}: {text}"
        );
    }
}

#[test]
fn a_texture_recipe_a_mesh_edit_and_a_font_source_follow_no_link_out() {
    let (_dir, project, elsewhere) = tree("pipeline");
    let mut links = Links::default();
    links.dir(&project.join("shared"), &elsewhere);
    let png = ludion_assets::encode_png(4, 4, &[128; 64]).unwrap();
    std::fs::write(elsewhere.join("height.png"), png).unwrap();
    std::fs::write(elsewhere.join("face.ttf"), b"not read").unwrap();

    write(
        &project.join("s.texture.yaml"),
        "format: 1\nkind: texture\nsteps:\n  src:\n    op: image\n    path: shared/height.png\n  gray:\n    op: grayscale\n    input: src\noutputs:\n  base_color: src\n  roughness: gray\n  height: gray\n",
    );
    refused(
        &ludion(&project, &["texture", "build", "s.texture.yaml"], None),
        "shared",
    );

    write(
        &project.join("e.mesh-edit.yaml"),
        "format: 1\nkind: mesh-edit\nname: e\nsource: shared/rock.mesh.yaml\nops:\n  - op: paint\n    map: emissive\n    color:\n      - 0.1\n      - 1.0\n      - 0.3\n    region:\n      sphere:\n        at:\n          - 0.0\n          - 0.0\n          - 0.0\n        radius: 10.0\n",
    );
    refused(
        &ludion(&project, &["mesh", "apply", "e.mesh-edit.yaml"], None),
        "shared",
    );

    write(
        &project.join("f.font-source.yaml"),
        "format: 1\nkind: font-source\nname: f\nfile: shared/face.ttf\nmode: sdf\nem_px: 32\nspread_px: 4\ncharset:\n  chars: \"a\"\n",
    );
    refused(
        &ludion(&project, &["generate-atlas", "f.font-source.yaml"], None),
        "shared",
    );
}

#[test]
fn a_terrain_recipe_reads_no_height_picture_through_a_link_out() {
    let (_dir, project, elsewhere) = tree("terrain");
    let mut links = Links::default();
    links.dir(&project.join("shared"), &elsewhere);
    let png = ludion_assets::encode_png(9, 9, &[128; 324]).unwrap();
    std::fs::write(elsewhere.join("height.png"), png).unwrap();
    write(
        &project.join("t.terrain.yaml"),
        "format: 1\nkind: terrain\nsize:\n  - 9\n  - 9\nspacing: 1.0\nheights:\n  - op: image\n    file: shared/height.png\n    low: 0.0\n    high: 1.0\n",
    );
    for verb in [&["terrain", "check"][..], &["check-scene"][..]] {
        let mut args = verb.to_vec();
        args.push("t.terrain.yaml");
        refused(&ludion(&project, &args, None), "shared");
    }
}

const ROOM: &str = "format: 1\nkind: map\nname: room\nkit: kit.yaml\ncell_size: 2.0\norigin:\n  - 0.0\n  - 0.0\nrows:\n  - \"####\"\n  - \"#..#\"\n  - \"#..#\"\n  - \"####\"\nmarkers:\n  - name: spawn\n    kind: torch\n    x: 5.0\n    z: 5.0\n";

#[test]
fn terrain_bakes_are_not_kept_behind_a_link_out() {
    for linked in [".ludion", ".ludion/terrain"] {
        let (_dir, project, elsewhere) = tree("store");
        let mut links = Links::default();
        std::fs::create_dir_all(project.join(linked).parent().unwrap()).unwrap();
        links.dir(&project.join(linked), &elsewhere);
        write(
            &project.join("t.terrain.yaml"),
            "format: 1\nkind: terrain\nsize:\n  - 9\n  - 9\nspacing: 1.0\n",
        );
        let check = ["terrain", "check", "t.terrain.yaml"];
        let entries = || std::fs::read_dir(&elsewhere).unwrap().count();
        let before = entries();

        let output = ludion(&project, &check, None);
        let said = String::from_utf8_lossy(&output.stderr).into_owned();
        assert!(output.status.success(), "{linked}: {said}");
        assert!(said.contains("not kept"), "{linked}: {said}");
        assert!(said.contains(linked), "{linked}: {said}");
        assert_eq!(entries(), before, "{linked}: nothing is written outside");

        let output = ludion(&project, &check, Some("1"));
        let said = String::from_utf8_lossy(&output.stderr).into_owned();
        assert!(output.status.success(), "{linked}: {said}");
        assert!(!said.contains("not kept"), "{linked}: {said}");
        assert!(entries() > before, "{linked}: followed, the store is used");
    }
}

#[test]
fn map_drift_walks_no_link_out_and_each_folder_once() {
    let (_dir, project, elsewhere) = tree("drift");
    let mut links = Links::default();
    let scenes = project.join("scenes");
    std::fs::create_dir_all(scenes.join("rooms")).unwrap();
    let kit = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/kit.yaml");
    std::fs::copy(kit, scenes.join("kit.yaml")).unwrap();
    write(&scenes.join("room.map.yaml"), ROOM);
    let made = ludion(&project, &["generate-map", "scenes/room.map.yaml"], None);
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    // Out there: a map with no output, which would be a fault if it were read.
    write(&elsewhere.join("other.map.yaml"), ROOM);
    links.dir(&scenes.join("shared"), &elsewhere);
    links.dir(&scenes.join("rooms/back"), &scenes);

    let output = ludion(
        &project,
        &["map-drift", "scenes", "scenes/rooms/back"],
        None,
    );
    let said = String::from_utf8_lossy(&output.stderr).into_owned();
    let out = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(output.status.success(), "{out}{said}");
    assert!(out.contains("1 map(s), 1 output(s)"), "{out}{said}");
    assert_eq!(said.matches("shared").count(), 1, "named once: {said}");

    let followed = ludion(&project, &["map-drift"], Some("1"));
    let said = String::from_utf8_lossy(&followed.stderr).into_owned();
    assert!(!followed.status.success(), "{said}");
    assert!(said.contains("other.map.yaml"), "{said}");
}

#[test]
fn map_check_reads_no_companion_scene_through_a_link_out() {
    let (_dir, project, elsewhere) = tree("companion");
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    for file in ["kit.yaml", "gate-healthy.map.yaml"] {
        std::fs::copy(fixtures.join(file), project.join(file)).unwrap();
    }
    let scene = elsewhere.join("target.yaml");
    write(&scene, &BASE.replace("floor", "from-here"));
    let link = project.join("target.yaml");
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(&scene, &link);
    #[cfg(windows)]
    let made = std::os::windows::fs::symlink_file(&scene, &link);
    // A file link needs a privilege some Windows machines do not give.
    if made.is_err() {
        return;
    }
    let mut links = Links::default();
    links.0.push(link);
    let check = ["map-check", "gate-healthy.map.yaml"];
    let output = ludion(&project, &check, None);
    let said = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(!output.status.success() && said.contains("L1027"), "{said}");
    assert!(ludion(&project, &check, Some("1")).status.success());
}

#[test]
fn check_scene_on_a_document_of_a_project_reads_nothing_through_a_link_out() {
    let (_dir, project, elsewhere) = tree("loose");
    let mut links = Links::default();
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sprite");
    for entry in std::fs::read_dir(fixtures).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_file() {
            std::fs::copy(entry.path(), project.join(entry.file_name())).unwrap();
        }
    }
    let made = ludion(
        &project,
        &["generate-atlas", "good.atlas-source.yaml"],
        None,
    );
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    let atlas = project.join("bolt.atlas.yaml");
    let text = std::fs::read_to_string(&atlas).unwrap();
    assert!(text.contains("color: bolt.png"), "{text}");
    std::fs::rename(project.join("bolt.png"), elsewhere.join("bolt.png")).unwrap();
    write(
        &atlas,
        &text.replace("color: bolt.png", "color: shared/bolt.png"),
    );
    links.dir(&project.join("shared"), &elsewhere);
    let check = ["check-scene", atlas.to_str().unwrap()];
    refused(&ludion(&project, &check, None), "shared");
    assert!(ludion(&project, &check, Some("1")).status.success());
}

const PALETTE: &str = "format: 1\nkind: palette\npalette:\n  A:\n    color: \"#cc4422\"\n";
const PART: &str = "format: 1\nkind: part\nsize:\n  - 1\n  - 1\n  - 1\nslices:\n  -\n    - \"A\"\n";
const VOXEL: &str = "format: 1\nkind: voxel\nsize:\n  - 1\n  - 1\n  - 1\npalette:\n  from: lib/p.palette.yaml\nslices:\n  -\n    - \"A\"\n";
const ASSEMBLY: &str = "format: 1\nkind: assembly\nsize:\n  - 1\n  - 1\n  - 1\npalette:\n  from: lib/p.palette.yaml\nparts:\n  - name: body\n    file: m.part.yaml\n    place:\n      - 0\n      - 0\n      - 0\n";

#[test]
fn check_scene_on_a_model_reads_no_shared_palette_through_a_link_out() {
    let (_dir, project, elsewhere) = tree("palette");
    let mut links = Links::default();
    let models = project.join("models");
    write(&models.join("m.voxel.yaml"), VOXEL);
    write(&models.join("m.assembly.yaml"), ASSEMBLY);
    write(&models.join("m.part.yaml"), PART);
    write(&models.join("lib/p.palette.yaml"), PALETTE);
    write(&elsewhere.join("p.palette.yaml"), PALETTE);
    let named = ["m.voxel.yaml", "m.assembly.yaml"];
    for name in named {
        let path = format!("models/{name}");
        let checked = ludion(&project, &["check-scene", &path], None);
        assert!(checked.status.success(), "{name}: {}", said(&checked));
    }
    std::fs::remove_dir_all(models.join("lib")).unwrap();
    links.dir(&models.join("lib"), &elsewhere);
    for name in named {
        // Named from the project's folder, and as a bare file name from the model's own.
        let path = format!("models/{name}");
        for (folder, path) in [(&project, path.as_str()), (&models, name)] {
            let check = ["check-scene", path];
            refused(&ludion(folder, &check, None), "lib");
            let followed = ludion(folder, &check, Some("1"));
            assert!(followed.status.success(), "{path}: {}", said(&followed));
        }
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
fn check_scene_on_a_paired_document_reads_no_part_through_a_link_out() {
    let (_dir, project, elsewhere) = tree("paired");
    let mut links = Links::default();
    let voxels = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/gallery/voxels");
    let models = project.join("models");
    copy_tree(&voxels, &models);
    let check = ["check-scene", "models/choke.paired.yaml"];
    let checked = ludion(&project, &check, None);
    assert!(checked.status.success(), "{}", said(&checked));
    copy_tree(&models.join("parts"), &elsewhere.join("parts"));
    std::fs::remove_dir_all(models.join("parts")).unwrap();
    links.dir(&models.join("parts"), &elsewhere.join("parts"));
    refused(&ludion(&project, &check, None), "parts");
    assert!(ludion(&project, &check, Some("1")).status.success());
}

#[test]
fn a_followed_terrain_recipe_keeps_its_bake_in_the_project() {
    let (_dir, project, elsewhere) = tree("followed-recipe");
    let mut links = Links::default();
    write(
        &elsewhere.join("t.terrain.yaml"),
        "format: 1\nkind: terrain\nsize:\n  - 9\n  - 9\nspacing: 1.0\n",
    );
    links.dir(&project.join("levels"), &elsewhere);
    write(
        &project.join("ground.yaml"),
        "format: 1\nphysics:\n  space: free\nentities:\n  - name: ground\n    components:\n      Transform: {}\n      Terrain:\n        source: levels/t.terrain.yaml\n",
    );
    let run = ludion(&project, &["sim-hash", "--scene", "ground.yaml"], Some("1"));
    assert!(run.status.success(), "{}", said(&run));
    assert!(project.join(".ludion/terrain").is_dir(), "{}", said(&run));
    assert!(
        !elsewhere.join(".ludion").exists(),
        "nothing written outside"
    );
}

/// Without a manifest, a working folder reached through a link and a `..` in the named file.
#[test]
fn a_linked_working_folder_is_no_link_out_of_itself() {
    let dir = ScratchDir::new("cli-links-loose-cwd");
    let mut links = Links::default();
    let loose = dir.join("loose");
    fill(&loose.join("shared"));
    let edit = "format: 1\nkind: mesh-edit\nname: e\nsource: ../shared/rock.mesh.yaml\nops:\n  - op: paint\n    map: emissive\n    color:\n      - 0.1\n      - 1.0\n      - 0.3\n    region:\n      sphere:\n        at:\n          - 0.0\n          - 0.0\n          - 0.0\n        radius: 10.0\n";
    write(&loose.join("meshes/e.mesh-edit.yaml"), edit);
    links.dir(&dir.join("alias"), &loose);
    let direct = said(&ludion(
        &loose,
        &["mesh", "apply", "meshes/e.mesh-edit.yaml"],
        None,
    ));
    let alias = said(&ludion(
        &dir.join("alias"),
        &["mesh", "apply", "meshes/e.mesh-edit.yaml"],
        None,
    ));
    assert!(!direct.contains("is a link"), "{direct}");
    assert!(!alias.contains("is a link"), "{alias}");
}

/// Refused through the link out, and run with the variable.
fn refused_then_followed(folder: &Path, args: &[&str], link: &str) {
    refused(&ludion(folder, args, None), link);
    let followed = ludion(folder, args, Some("1"));
    assert!(followed.status.success(), "{args:?}: {}", said(&followed));
}

/// `file`, a file of `project`, moved to `elsewhere` behind a new `shared` link.
fn move_out(links: &mut Links, project: &Path, elsewhere: &Path, file: &str) {
    std::fs::rename(project.join(file), elsewhere.join(file)).unwrap();
    links.dir(&project.join("shared"), elsewhere);
}

/// Names `shared/<picture>` in the document `doc` where it named `picture`.
fn point_at_shared(doc: &Path, key: &str, picture: &str) {
    let text = std::fs::read_to_string(doc).unwrap();
    let named = format!("{key}: {picture}");
    assert!(text.contains(&named), "{text}");
    write(
        doc,
        &text.replace(&named, &format!("{key}: shared/{picture}")),
    );
}

/// The sheet commands over an atlas of `project`, with `extra`: passing with the picture inside,
/// refused once it is behind a link out.
fn an_atlas_sheet_follows_no_link_out(tag: &str, extra: &[&str]) {
    let (_dir, project, elsewhere) = tree(tag);
    let mut links = Links::default();
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sprite");
    copy_tree(&fixtures, &project);
    let made = ludion(
        &project,
        &["generate-atlas", "good.atlas-source.yaml"],
        None,
    );
    assert!(made.status.success(), "{}", said(&made));
    let mut args = vec!["render", "--atlas", "bolt.atlas.yaml", "--out", "sheet.png"];
    args.extend_from_slice(extra);
    let inside = ludion(&project, &args, None);
    assert!(inside.status.success(), "{}", said(&inside));
    move_out(&mut links, &project, &elsewhere, "bolt.png");
    point_at_shared(&project.join("bolt.atlas.yaml"), "color", "bolt.png");
    refused_then_followed(&project, &args, "shared");
}

#[test]
fn an_atlas_sheet_reads_no_colour_map_through_a_link_out() {
    an_atlas_sheet_follows_no_link_out("atlas-sheet", &[]);
}

#[test]
fn an_atlas_clip_reads_no_colour_map_through_a_link_out() {
    an_atlas_sheet_follows_no_link_out("atlas-clip", &["--clip", "bolt/spark"]);
}

#[test]
fn a_font_sheet_reads_no_picture_through_a_link_out() {
    let (_dir, project, elsewhere) = tree("font-sheet");
    let mut links = Links::default();
    let fonts = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/gallery/fonts");
    for file in ["silkscreen.font.yaml", "silkscreen.png"] {
        std::fs::copy(fonts.join(file), project.join(file)).unwrap();
    }
    let args = [
        "render",
        "--font",
        "silkscreen.font.yaml",
        "--out",
        "sheet.png",
    ];
    let inside = ludion(&project, &args, None);
    assert!(inside.status.success(), "{}", said(&inside));
    move_out(&mut links, &project, &elsewhere, "silkscreen.png");
    point_at_shared(
        &project.join("silkscreen.font.yaml"),
        "image",
        "silkscreen.png",
    );
    refused_then_followed(&project, &args, "shared");
}

#[test]
fn a_mesh_pick_reads_no_map_through_a_link_out() {
    let (_dir, project, elsewhere) = tree("pick");
    let mut links = Links::default();
    write(
        &project.join("meshes/plate.mesh.yaml"),
        crate::mesh::PLATE_MESH,
    );
    let png = ludion_assets::encode_png(64, 64, &[128; 64 * 64 * 4]).unwrap();
    std::fs::create_dir_all(project.join("textures")).unwrap();
    std::fs::write(project.join("textures/base.png"), &png).unwrap();
    let args = [
        "mesh",
        "pick",
        "meshes/plate.mesh.yaml",
        "--view",
        "front",
        "--pixel",
        "960,563",
    ];
    let inside = ludion(&project, &args, None);
    assert!(inside.status.success(), "{}", said(&inside));
    std::fs::remove_dir_all(project.join("textures")).unwrap();
    std::fs::write(elsewhere.join("base.png"), &png).unwrap();
    links.dir(&project.join("textures"), &elsewhere);
    refused_then_followed(&project, &args, "textures");
}

/// Every folder and file below `dir`, with the bytes of each file.
fn snapshot(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_dir() {
            found.push((entry.path(), Vec::new()));
            found.extend(snapshot(&entry.path()));
        } else {
            found.push((entry.path(), std::fs::read(entry.path()).unwrap()));
        }
    }
    found.sort();
    found
}

/// A write refused for the link `link`: the message names it and says what to do.
fn refused_write(output: &Output, link: &str) {
    let said = said(output);
    assert!(!output.status.success(), "{said}");
    assert!(said.contains(link) && said.contains("link"), "{said}");
    assert!(said.contains("replace the link"), "{said}");
}

const GEM: &str = r#"{"format":1,"kind":"voxel-gen","name":"gem","size":[2,1,2],"palette":{"A":{"color":[1.0,0.0,0.0,1.0]}},"layers":[["AA","AA"]]}"#;

/// Puts in `project` what the verbs that write derived files read.
fn inputs(project: &Path) {
    let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let fixtures = crate_dir.join("tests/fixtures");
    for file in ["gate-healthy.map.yaml", "kit.yaml", "good_voxel.voxel.yaml"] {
        std::fs::copy(fixtures.join(file), project.join(file)).unwrap();
    }
    copy_tree(&fixtures.join("sprite"), &project.join("sprite"));
    copy_tree(
        &crate_dir.join("../../examples/import-textured"),
        &project.join("model"),
    );
    std::fs::copy(
        crate_dir.join("../../examples/textures/cobble.texture.yaml"),
        project.join("cobble.texture.yaml"),
    )
    .unwrap();
    std::fs::copy(fixtures.join("sprite/ship.png"), project.join("ship.png")).unwrap();
    write(&project.join("gem.json"), GEM);
}

#[test]
fn no_verb_writes_derived_files_through_a_link_out() {
    let (_dir, project, elsewhere) = tree("derived");
    let mut links = Links::default();
    inputs(&project);
    let out = elsewhere.join("out");
    write(&out.join("ludion.toml"), "name = \"other\"\n");
    // The folders a verb writes without being told, and the one a command line names.
    let default_set = project.join("cobble");
    let default_preview = project.join(".ludion/texture/cobble");
    std::fs::create_dir_all(default_preview.parent().unwrap()).unwrap();
    let build = ["texture", "build", "cobble.texture.yaml", "--size", "8"];
    let with = |extra: &[&'static str]| [&build[..], extra].concat();
    let named = project.join("out");
    let verbs: Vec<(&Path, Vec<&str>)> = vec![
        (
            &named,
            vec![
                "generate-map",
                "gate-healthy.map.yaml",
                "--out",
                "out/g.yaml",
            ],
        ),
        (
            &named,
            vec![
                "generate-map",
                "gate-healthy.map.yaml",
                "--out",
                "out/g.yaml",
                "--check",
            ],
        ),
        (
            &named,
            vec![
                "generate-atlas",
                "sprite/good.atlas-source.yaml",
                "--out-dir",
                "out",
            ],
        ),
        (
            &named,
            vec![
                "generate-atlas",
                "sprite/good.atlas-source.yaml",
                "--out-dir",
                "out",
                "--check",
            ],
        ),
        (&default_set, with(&[])),
        (
            &default_set,
            vec!["texture", "check", "cobble.texture.yaml"],
        ),
        (
            &default_preview,
            with(&["--out", "set", "--preview", "--no-render"]),
        ),
        (&named, with(&["--out", "out"])),
        (
            &named,
            vec![
                "voxel",
                "upscale",
                "good_voxel.voxel.yaml",
                "--factor",
                "2",
                "--out",
                "out/u.voxel.yaml",
            ],
        ),
        (
            &named,
            vec![
                "voxel",
                "from-json",
                "--in",
                "gem.json",
                "--out",
                "out/gem.voxel.yaml",
            ],
        ),
        (
            &named,
            vec!["voxel", "new", "out/n.voxel.yaml", "--size", "2,2,2"],
        ),
        (&named, vec!["import", "model/scene.gltf", "--out", "out"]),
        (
            &named,
            vec!["import", "ship.png", "--out", "out/s.sprite.yaml"],
        ),
    ];
    for (link, args) in verbs {
        links.dir(link, &out);
        let before = snapshot(&elsewhere);
        let name = link.file_name().unwrap().to_str().unwrap();
        for follow in [None, Some("1")] {
            let output = ludion(&project, &args, follow);
            refused_write(&output, name);
            assert_eq!(snapshot(&elsewhere), before, "{args:?}");
        }
        links.remove(link);
    }
}

/// The variable has a document behind a link out read, and nothing of it written.
#[test]
fn no_verb_writes_in_place_through_a_link_out() {
    let (_dir, project, elsewhere) = tree("in-place");
    let mut links = Links::default();
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    std::fs::copy(
        fixtures.join("good_voxel.voxel.yaml"),
        elsewhere.join("m.voxel.yaml"),
    )
    .unwrap();
    write(
        &project.join("ops.yaml"),
        "format: 1\nkind: voxel-ops\nops:\n  - op: set\n    at: \"0,0,0\"\n    glyph: B\n",
    );
    links.dir(&project.join("linked"), &elsewhere);
    let before = snapshot(&elsewhere);
    let apply = ["voxel", "apply", "linked/m.voxel.yaml", "--ops", "ops.yaml"];
    refused(&ludion(&project, &apply, None), "linked");
    refused_write(&ludion(&project, &apply, Some("1")), "linked");
    assert_eq!(snapshot(&elsewhere), before);
    let dry = [&apply[..], &["--dry-run"]].concat();
    let followed = ludion(&project, &dry, Some("1"));
    assert!(followed.status.success(), "{}", said(&followed));
}

const EDIT: &str = "format: 1\nkind: mesh-edit\nname: e\nsource: plate.mesh.yaml\nops:\n  - op: paint\n    map: emissive\n    size: 8\n    color:\n      - 0.1\n      - 1.0\n      - 0.3\n    region:\n      sphere:\n        at:\n          - 0.0\n          - 0.0\n          - 0.0\n        radius: 10.0\n";

#[test]
fn mesh_apply_writes_and_deletes_nothing_through_a_link_out() {
    let (_dir, project, elsewhere) = tree("apply");
    let mut links = Links::default();
    write(
        &project.join("meshes/plate.mesh.yaml"),
        crate::mesh::PLATE_MESH,
    );
    let png = ludion_assets::encode_png(64, 64, &[128; 64 * 64 * 4]).unwrap();
    std::fs::create_dir_all(project.join("textures")).unwrap();
    std::fs::write(project.join("textures/base.png"), &png).unwrap();
    write(&project.join("meshes/e.mesh-edit.yaml"), EDIT);
    let apply = ["mesh", "apply", "meshes/e.mesh-edit.yaml"];
    let check = ["mesh", "apply", "meshes/e.mesh-edit.yaml", "--check"];
    let out = project.join("meshes/e");

    // The derived folder is a link out.
    std::fs::create_dir_all(elsewhere.join("tree")).unwrap();
    links.dir(&out, &elsewhere.join("tree"));
    let before = snapshot(&elsewhere);
    for args in [&apply[..], &check[..]] {
        for follow in [None, Some("1")] {
            refused_write(&ludion(&project, args, follow), "meshes/e");
            assert_eq!(snapshot(&elsewhere), before, "{args:?}");
        }
    }
    links.remove(&out);

    // Its `textures` is one, with a map of an earlier derive's naming behind it.
    let made = ludion(&project, &apply, None);
    assert!(made.status.success(), "{}", said(&made));
    std::fs::remove_dir_all(out.join("textures")).unwrap();
    std::fs::create_dir_all(elsewhere.join("maps")).unwrap();
    std::fs::write(elsewhere.join("maps/0123456789abcdef.png"), &png).unwrap();
    links.dir(&out.join("textures"), &elsewhere.join("maps"));
    let before = snapshot(&elsewhere);
    // Also an edit that derives no map of its own, which only lists the folder.
    let no_ops = format!("{}ops: []\n", &EDIT[..EDIT.find("ops:").unwrap()]);
    for edit in [EDIT.to_string(), no_ops] {
        write(&project.join("meshes/e.mesh-edit.yaml"), &edit);
        for args in [&apply[..], &check[..]] {
            for follow in [None, Some("1")] {
                refused_write(&ludion(&project, args, follow), "textures");
                assert_eq!(snapshot(&elsewhere), before, "{args:?}");
            }
        }
    }
    links.remove(&out.join("textures"));

    // The edit itself lies behind a link to a folder with a manifest of its own. The variable lets
    // it be read, and still nothing is written or removed there.
    let far = elsewhere.join("other");
    write(&far.join("ludion.toml"), "name = \"other\"\n");
    write(&far.join("plate.mesh.yaml"), crate::mesh::PLATE_MESH);
    std::fs::create_dir_all(far.join("textures")).unwrap();
    std::fs::write(far.join("textures/base.png"), &png).unwrap();
    write(&far.join("e.mesh-edit.yaml"), EDIT);
    links.dir(&project.join("meshes/linked"), &far);
    let through = ["mesh", "apply", "meshes/linked/e.mesh-edit.yaml"];
    let through_check = [&through[..], &["--check"]].concat();
    let untouched = |args: &[&str]| {
        let before = snapshot(&elsewhere);
        refused_write(&ludion(&project, args, Some("1")), "linked");
        assert_eq!(snapshot(&elsewhere), before, "{args:?}");
    };
    untouched(&through);
    untouched(&through_check);
    // With a tree derived there under its own name, and a map an earlier derive left.
    let made = ludion(&far, &["mesh", "apply", "e.mesh-edit.yaml"], None);
    assert!(made.status.success(), "{}", said(&made));
    std::fs::write(far.join("e/textures/0123456789abcdef.png"), &png).unwrap();
    untouched(&through);
    untouched(&through_check);
    links.remove(&project.join("meshes/linked"));

    // A link that stays inside the project is written through.
    std::fs::create_dir_all(project.join("maps")).unwrap();
    links.dir(&out.join("textures"), &project.join("maps"));
    write(&project.join("meshes/e.mesh-edit.yaml"), EDIT);
    for args in [&apply[..], &check[..]] {
        let output = ludion(&project, args, None);
        assert!(output.status.success(), "{}", said(&output));
    }
}

/// The verbs `sync` and the editor's host call, and the ones that write derived files, in a project
/// that is itself reached through a link and holds the trees `sync` makes.
#[test]
fn derived_files_are_still_written_in_a_project_reached_through_a_link() {
    let (dir, project, _elsewhere) = tree("derived-alias");
    let mut links = Links::default();
    inputs(&project);
    write(
        &project.join("ludion.toml"),
        "name = \"p\"\ndefault_scene = \"scenes/main.yaml\"\n\n[[import]]\nfrom = \"model/*.gltf\"\nto = \"derived\"\n",
    );
    write(&project.join("scenes/main.yaml"), BASE);
    let alias = dir.join("alias");
    links.dir(&alias, &project);
    let named = alias.to_str().unwrap();
    let atlas = alias.join("sprite/good.atlas-source.yaml");
    let atlas = atlas.to_str().unwrap();
    let verbs: [&[&str]; 9] = [
        &["sync", "--project", named, "--json"],
        &["generate-map", "gate-healthy.map.yaml"],
        &["generate-map", "gate-healthy.map.yaml", "--check"],
        &["generate-atlas", atlas],
        &["generate-atlas", atlas, "--check"],
        &["import", "model/scene.gltf", "--out", "derived/again"],
        &["texture", "build", "cobble.texture.yaml", "--size", "8"],
        &[
            "voxel",
            "from-json",
            "--in",
            "gem.json",
            "--out",
            "derived/gem.voxel.yaml",
        ],
        &["sync", "--project", named, "--json"],
    ];
    for folder in [&alias, &project] {
        for args in verbs {
            let output = ludion(folder, args, None);
            assert!(output.status.success(), "{args:?}: {}", said(&output));
        }
    }
}

/// A document named on a command line through a link out of its project is not opened.
#[test]
fn no_verb_reads_a_document_named_through_a_link_out() {
    let (_dir, project, elsewhere) = tree("typed");
    let mut links = Links::default();
    inputs(&elsewhere);
    write(&elsewhere.join("bare.yaml"), BASE);
    // A manifest at the link's target makes it no part of the project that holds the link.
    write(&elsewhere.join("ludion.toml"), "name = \"other\"\n");
    write(&elsewhere.join("plate.mesh.yaml"), crate::mesh::PLATE_MESH);
    write(
        &elsewhere.join("t.terrain.yaml"),
        "format: 1\nkind: terrain\nsize:\n  - 9\n  - 9\nspacing: 1.0\n",
    );
    links.dir(&project.join("linked"), &elsewhere);
    let verbs: [&[&str]; 13] = [
        &["check-scene", "linked/bare.yaml"],
        &["sim-hash", "--scene", "linked/bare.yaml", "--frames", "1"],
        &["trace", "--scene", "linked/bare.yaml", "--frames", "1"],
        &["check-scene", "linked/good_voxel.voxel.yaml"],
        &[
            "voxel",
            "apply",
            "linked/good_voxel.voxel.yaml",
            "--ops",
            "linked/none.yaml",
        ],
        &[
            "generate-map",
            "linked/gate-healthy.map.yaml",
            "--out",
            "g.yaml",
        ],
        &[
            "generate-atlas",
            "linked/sprite/good.atlas-source.yaml",
            "--out-dir",
            ".",
        ],
        &[
            "texture",
            "build",
            "linked/cobble.texture.yaml",
            "--out",
            "set",
            "--size",
            "8",
        ],
        &["terrain", "check", "linked/t.terrain.yaml"],
        &[
            "mesh",
            "pick",
            "linked/plate.mesh.yaml",
            "--view",
            "front",
            "--pixel",
            "960,563",
        ],
        &["check-scene", "linked/gate-healthy.map.yaml"],
        &["import", "linked/model/scene.gltf", "--out", "imported"],
        &["import", "linked/ship.png", "--out", "ship.sprite.yaml"],
    ];
    for args in verbs {
        refused(&ludion(&project, args, None), "linked");
    }
    // The ones that need a GPU, a server, or never end, refuse before any of that matters.
    let gpu: [&[&str]; 13] = [
        &["dump-graph", "--scene", "linked/bare.yaml"],
        &["render", "--scene", "linked/bare.yaml", "--out", "a.png"],
        &[
            "render",
            "--scene",
            "linked/bare.yaml",
            "--out",
            "a.png",
            "--frames",
            "2",
        ],
        &[
            "render",
            "--model",
            "linked/good_voxel.voxel.yaml",
            "--out",
            "a.png",
        ],
        &[
            "render",
            "--model",
            "linked/good_voxel.voxel.yaml",
            "--swatch",
            "--out",
            "a.png",
        ],
        &[
            "render",
            "--sprite",
            "linked/sprite/good.sprite.yaml",
            "--out",
            "a.png",
        ],
        &[
            "render",
            "--atlas",
            "linked/sprite/ship.atlas.yaml",
            "--out",
            "a.png",
        ],
        &[
            "render",
            "--font",
            "linked/none.font.yaml",
            "--out",
            "a.png",
        ],
        &[
            "serve",
            "--scene",
            "linked/bare.yaml",
            "--addr",
            "127.0.0.1:0",
        ],
        &["gen", "check", "linked/r.generation.yaml"],
        &["mesh", "apply", "linked/e.mesh-edit.yaml"],
        &["terrain", "stats", "linked/t.terrain.yaml"],
        &["profile", "--scene", "linked/bare.yaml"],
    ];
    for args in gpu {
        refused(&ludion(&project, args, None), "linked");
    }
    let passing: [&[&str]; 6] = [verbs[0], verbs[1], verbs[2], verbs[3], verbs[11], verbs[12]];
    for args in passing {
        let followed = ludion(&project, args, Some("1"));
        assert!(followed.status.success(), "{args:?}: {}", said(&followed));
    }
    // Spelled outside the project, the same files are the user's own.
    let outside = elsewhere.join("bare.yaml");
    let output = ludion(&project, &["check-scene", outside.to_str().unwrap()], None);
    assert!(output.status.success(), "{}", said(&output));
    let output = ludion(&elsewhere, &["check-scene", "bare.yaml"], None);
    assert!(output.status.success(), "{}", said(&output));
}

/// The engine checkout a project links is part of it to read, typed or not.
#[test]
fn a_document_below_the_linked_engine_opens_when_typed() {
    let (dir, project, _elsewhere) = tree("typed-engine");
    let mut links = Links::default();
    let engine = dir.join("engine");
    write(&engine.join("Cargo.toml"), "[workspace]\n");
    write(&engine.join("crates/ludion/Cargo.toml"), "[package]\n");
    write(&engine.join("docs/bare.yaml"), BASE);
    std::fs::create_dir_all(project.join(".ludion")).unwrap();
    links.dir(&project.join(".ludion/engine"), &engine);
    let output = ludion(
        &project,
        &["check-scene", ".ludion/engine/docs/bare.yaml"],
        None,
    );
    assert!(output.status.success(), "{}", said(&output));
}

/// Side files, a recipe's workflow and images, and `[[import]]` sources are read below the engine
/// checkout `.ludion/engine` links, as the files a scene names are.
#[test]
fn readers_that_follow_no_link_out_still_read_the_linked_engine() {
    let (dir, project, _elsewhere) = tree("engine-readers");
    let mut links = Links::default();
    let engine = dir.join("engine");
    write(&engine.join("Cargo.toml"), "[workspace]\n");
    write(&engine.join("crates/ludion/Cargo.toml"), "[package]\n");
    write(&project.join("scenes/main.yaml"), BASE);
    write(
        &project.join("ludion.toml"),
        "name = \"p\"\ndefault_scene = \"scenes/main.yaml\"\n\n[[import]]\nfrom = \"art/*.gltf\"\nto = \"derived\"\n",
    );
    std::fs::create_dir_all(project.join(".ludion")).unwrap();
    links.dir(&project.join(".ludion/engine"), &engine);

    // A side file of a model, a source of an `[[import]]` table and a recipe's two files.
    let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let model =
        std::fs::read_to_string(crate_dir.join("../../examples/import-textured/scene.gltf"))
            .unwrap();
    let mut model: serde_json::Value = serde_json::from_str(&model).unwrap();
    model["images"][0] = serde_json::json!({ "uri": "lib/a.png" });
    write(&project.join("model/scene.gltf"), &model.to_string());
    std::fs::create_dir_all(engine.join("lib")).unwrap();
    let png = ludion_assets::encode_png(4, 4, &[128; 4 * 4 * 4]).unwrap();
    std::fs::write(engine.join("lib/a.png"), png).unwrap();
    links.dir(&project.join("model/lib"), &engine.join("lib"));
    copy_tree(
        &crate_dir.join("../../examples/import-textured"),
        &engine.join("art"),
    );
    links.dir(&project.join("art"), &engine.join("art"));
    let fixtures = crate_dir.join("tests/fixtures/gen");
    copy_tree(&fixtures, &engine.join("flows"));
    let recipe = std::fs::read_to_string(fixtures.join("idol-variation.gen.yaml"))
        .unwrap()
        .replace("img2img.json", "flows/img2img.json")
        .replace("subject.png", "flows/subject.png");
    write(&project.join("idol.gen.yaml"), &recipe);
    links.dir(&project.join("flows"), &engine.join("flows"));

    let imported = ludion(
        &project,
        &["import", "model/scene.gltf", "--out", "out"],
        None,
    );
    assert!(imported.status.success(), "{}", said(&imported));
    let synced = ludion(&project, &["sync", "--project", "."], None);
    assert!(synced.status.success(), "{}", said(&synced));
    assert!(
        project.join("derived/scene/model.prefab.yaml").is_file(),
        "{}",
        said(&synced)
    );
    let resolved = ludion_gen::recipe::resolve(&project.join("idol.gen.yaml"));
    assert!(resolved.is_ok(), "{:?}", resolved.err());
}

/// An outer project's manifest takes nothing from a project nested in it: its own linked engine
/// checkout is still read.
#[test]
fn a_nested_projects_linked_engine_opens_when_typed() {
    let (dir, project, _elsewhere) = tree("nested-engine");
    let mut links = Links::default();
    let engine = dir.join("engine");
    write(&engine.join("Cargo.toml"), "[workspace]\n");
    write(&engine.join("crates/ludion/Cargo.toml"), "[package]\n");
    write(&engine.join("docs/bare.yaml"), BASE);
    write(&project.join("inner/ludion.toml"), "name = \"inner\"\n");
    std::fs::create_dir_all(project.join("inner/.ludion")).unwrap();
    links.dir(&project.join("inner/.ludion/engine"), &engine);
    let scene = "inner/.ludion/engine/docs/bare.yaml";
    let verbs: [&[&str]; 2] = [
        &["check-scene", scene],
        &["sim-hash", "--scene", scene, "--frames", "1"],
    ];
    for args in verbs {
        let output = ludion(&project, args, None);
        assert!(output.status.success(), "{args:?}: {}", said(&output));
    }
}

/// A folder argument is judged by the files written in it, so a link that stays inside the project
/// is a folder like any other, and one that leads out is not.
#[test]
fn a_folder_argument_may_be_a_link_that_stays_inside_the_project() {
    let (_dir, project, elsewhere) = tree("folder-args");
    let mut links = Links::default();
    inputs(&project);
    std::fs::create_dir_all(project.join("real")).unwrap();
    std::fs::create_dir_all(elsewhere.join("out")).unwrap();
    links.dir(&project.join("inside"), &project.join("real"));
    links.dir(&project.join("outside"), &elsewhere.join("out"));
    let verbs = |folder: &str| -> [Vec<String>; 5] {
        [
            vec!["import", "ship.png", "--out", folder],
            vec!["import", "model/scene.gltf", "--out", folder],
            vec![
                "generate-atlas",
                "sprite/good.atlas-source.yaml",
                "--out-dir",
                folder,
            ],
            vec![
                "texture",
                "build",
                "cobble.texture.yaml",
                "--size",
                "8",
                "--out",
                folder,
            ],
            vec![
                "texture",
                "build",
                "cobble.texture.yaml",
                "--size",
                "8",
                "--preview",
                "--preview-out",
                folder,
            ],
        ]
        .map(|args| args.into_iter().map(String::from).collect())
    };
    // A folder each, since a tree or a set refuses to share one.
    // Drawing a preview needs a GPU, so only its refusal is tried.
    for args in verbs("inside").into_iter().take(4) {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let output = ludion(&project, &args, None);
        assert!(output.status.success(), "{args:?}: {}", said(&output));
        std::fs::remove_dir_all(project.join("real")).unwrap();
        std::fs::create_dir_all(project.join("real")).unwrap();
    }
    let before = snapshot(&elsewhere);
    for args in verbs("outside") {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        for follow in [None, Some("1")] {
            refused_write(&ludion(&project, &args, follow), "outside");
            assert_eq!(snapshot(&elsewhere), before, "{args:?}");
        }
    }
}

/// The size a set records is a document beside the recipe like any other.
#[test]
fn texture_seeds_reads_no_recorded_size_through_a_link_out() {
    let (_dir, project, elsewhere) = tree("recorded");
    let mut links = Links::default();
    inputs(&project);
    // A size no build accepts, so that reading it shows.
    let record =
        "{\"generated_by\":\"ludion texture build\",\"recipe\":\"r\",\"size\":0,\"maps\":[]}";
    write(&elsewhere.join("generated.json"), record);
    links.dir(&project.join("cobble"), &elsewhere);
    let output = ludion(
        &project,
        &["texture", "seeds", "cobble.texture.yaml", "--seeds", "1"],
        None,
    );
    assert!(output.status.success(), "{}", said(&output));
}

/// `map-drift` compares a scene it would generate with what stands at its path, not through a link.
#[test]
fn map_drift_compares_no_output_through_a_link_out() {
    let (_dir, project, elsewhere) = tree("drift-out");
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    for file in ["kit.yaml", "gate-healthy.map.yaml"] {
        std::fs::copy(fixtures.join(file), project.join(file)).unwrap();
    }
    let made = ludion(&project, &["generate-map", "gate-healthy.map.yaml"], None);
    assert!(made.status.success(), "{}", said(&made));
    let out = project.join("gate-healthy.yaml");
    let far = elsewhere.join("gate-healthy.yaml");
    std::fs::rename(&out, &far).unwrap();
    let Some(mut links) = file_link(&out, &far) else {
        return;
    };
    let output = ludion(&project, &["map-drift", "."], None);
    let said = said(&output);
    assert!(
        !output.status.success() && said.contains("is not compared"),
        "{said}"
    );
    links.remove(&out);
}

/// The manifest of a project is one of its documents.
#[test]
fn a_manifest_that_is_a_link_out_is_not_read() {
    let (_dir, project, elsewhere) = tree("manifest");
    let far = elsewhere.join("other.toml");
    write(&far, "secret-line = [\n");
    let manifest = project.join("ludion.toml");
    std::fs::remove_file(&manifest).unwrap();
    let Some(mut links) = file_link(&manifest, &far) else {
        return;
    };
    let output = ludion(&project, &["sync", "--project", "."], None);
    let said = said(&output);
    assert!(!output.status.success() && said.contains("link"), "{said}");
    assert!(!said.contains("secret-line"), "{said}");
    links.remove(&manifest);
}

/// A file link, or `None` on a machine that does not give the privilege one needs.
fn file_link(link: &Path, target: &Path) -> Option<Links> {
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(target, link);
    #[cfg(windows)]
    let made = std::os::windows::fs::symlink_file(target, link);
    made.ok()?;
    let mut links = Links::default();
    links.0.push(link.to_path_buf());
    Some(links)
}
