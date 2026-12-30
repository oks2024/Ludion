//! What an export refuses before it writes: a link it will not follow, and a named file it would
//! not hold.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::tests::{TERRAIN_RECIPE, bare_project, export_named, gray16_png, touch};
use super::{Failure, Shipped};

/// A directory link `link` -> `target`; a junction on Windows, which needs no privilege.
fn link_dir(link: &Path, target: &Path) {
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
}

/// A file link, or `false` with a line saying why the test is skipped: Windows makes one only for
/// an administrator or in developer mode.
fn link_file(link: &Path, target: &Path) -> bool {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    if let Err(error) = std::os::windows::fs::symlink_file(target, link) {
        eprintln!("skipped: this system makes no file link ({error})");
        return false;
    }
    true
}

/// Takes the links out first, so that removing the scratch tree follows none of them.
fn remove_tree(root: &Path, links: &[&str]) {
    for link in links {
        let link = root.join(link);
        std::fs::remove_dir(&link)
            .or_else(|_| std::fs::remove_file(&link))
            .unwrap();
    }
    let _ = std::fs::remove_dir_all(root);
}

fn write(project: &Path, file: &str, text: &str) {
    let path = project.join(file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// A scene of one entity with `components`, each line indented as written under `components:`.
fn scene(components: &str) -> String {
    format!("format: 1\nentities:\n  - name: a\n    components:\n{components}")
}

fn sprite(texture: &str) -> String {
    scene(&format!("      Sprite:\n        texture: {texture}\n"))
}

fn export(root: &Path, project: &Path) -> Result<Shipped, Failure> {
    export_named(root, project, "probe", &[])
}

/// The refusal of a first export, which must leave no `out` behind.
fn refused(root: &Path, project: &Path) -> String {
    let message = match export(root, project) {
        Ok(_) => panic!("the export was not refused"),
        Err(Failure::Diagnostic(diagnostic)) => diagnostic.message,
        Err(failure) => panic!("{failure:?}"),
    };
    assert!(!root.join("out").exists(), "a refused export made `out`");
    message
}

fn shipped(root: &Path, project: &Path) {
    if let Err(failure) = export(root, project) {
        panic!("{failure:?}");
    }
}

/// Every file and folder below `dir`, a folder's bytes being `None`.
fn snapshot(dir: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    let mut found = BTreeMap::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(snapshot(&path));
            found.insert(path, None);
        } else {
            let bytes = std::fs::read(&path).unwrap();
            found.insert(path, Some(bytes));
        }
    }
    found
}

#[test]
fn a_link_to_a_folder_outside_the_project_is_refused() {
    let (root, project) = bare_project("link-out");
    touch(&root.join("elsewhere/secret.txt"));
    link_dir(&project.join("scenes/out"), &root.join("elsewhere"));
    link_dir(&project.join("scenes/broken"), &root.join("elsewhere"));
    let message = refused(&root, &project);
    assert!(message.contains("`scenes/out` leads outside"), "{message}");
    assert!(
        message.contains("`scenes/broken` leads outside"),
        "{message}"
    );
    remove_tree(&root, &["project/scenes/out", "project/scenes/broken"]);
}

#[test]
fn a_link_to_a_file_outside_the_project_is_refused() {
    let (root, project) = bare_project("file-out");
    touch(&root.join("elsewhere.txt"));
    if !link_file(
        &project.join("scenes/note.txt"),
        &root.join("elsewhere.txt"),
    ) {
        return remove_tree(&root, &[]);
    }
    let message = refused(&root, &project);
    assert!(
        message.contains("`scenes/note.txt` leads outside"),
        "{message}"
    );
    remove_tree(&root, &["project/scenes/note.txt"]);
}

#[test]
fn a_link_to_a_folder_that_holds_it_is_refused() {
    let (root, project) = bare_project("link-up");
    link_dir(&project.join("scenes/up"), &project);
    let message = refused(&root, &project);
    assert!(message.contains("`scenes/up` leads back"), "{message}");
    remove_tree(&root, &["project/scenes/up"]);
}

#[test]
fn two_folders_linking_to_each_other_end() {
    let (root, project) = bare_project("link-ring");
    std::fs::create_dir_all(project.join("other")).unwrap();
    link_dir(&project.join("scenes/other"), &project.join("other"));
    link_dir(&project.join("other/back"), &project.join("scenes"));
    let message = refused(&root, &project);
    assert!(
        message.contains("`scenes/other/back` leads back"),
        "{message}"
    );
    remove_tree(&root, &["project/scenes/other", "project/other/back"]);
}

#[test]
fn links_inside_the_project_ship_what_they_lead_to() {
    let (root, project) = bare_project("link-in");
    write(&project, "art/kit/a.txt", "kit");
    write(&project, "art/note.txt", "note");
    link_dir(&project.join("scenes/kit"), &project.join("art/kit"));
    let file = link_file(
        &project.join("scenes/note.txt"),
        &project.join("art/note.txt"),
    );
    shipped(&root, &project);
    let content = root.join("out/content/scenes");
    assert_eq!(std::fs::read(content.join("kit/a.txt")).unwrap(), b"kit");
    let mut links = vec!["project/scenes/kit"];
    if file {
        assert_eq!(std::fs::read(content.join("note.txt")).unwrap(), b"note");
        links.push("project/scenes/note.txt");
    }
    remove_tree(&root, &links);
}

#[test]
fn a_save_folder_that_links_out_is_left_out_and_not_followed() {
    let (root, project) = bare_project("save-link");
    touch(&root.join("elsewhere/profile.yaml"));
    link_dir(&project.join("scenes/save"), &root.join("elsewhere"));
    shipped(&root, &project);
    assert!(!root.join("out/content/scenes/save").exists());
    remove_tree(&root, &["project/scenes/save"]);
}

#[test]
fn an_import_tree_reached_through_a_link_out_is_refused() {
    let (root, project) = bare_project("tree-out");
    touch(&root.join("elsewhere/derived/a.txt"));
    link_dir(&project.join("assets"), &root.join("elsewhere"));
    write(
        &project,
        "ludion.toml",
        "name = \"probe\"\ndefault_scene = \"scenes/main.yaml\"\n\n[cook]\nroots = [\"assets/derived\"]\n",
    );
    let message = refused(&root, &project);
    assert!(message.contains("`assets` leads outside"), "{message}");
    remove_tree(&root, &["project/assets"]);
}

#[test]
fn a_file_outside_the_exported_folders_ships_once_its_folder_is_a_cook_root() {
    let (root, project) = bare_project("shared");
    write(&project, "shared/x.png", "png");
    write(&project, "scenes/main.yaml", &sprite("../shared/x.png"));
    let message = refused(&root, &project);
    assert!(
        message.contains(
            "`shared/x.png` is outside the exported folders, named at scenes/main.yaml \
             /entities/0/components/Sprite/texture"
        ),
        "{message}"
    );
    write(
        &project,
        "ludion.toml",
        "name = \"probe\"\ndefault_scene = \"scenes/main.yaml\"\n\n[cook]\nroots = [\"shared\"]\n",
    );
    shipped(&root, &project);
    assert!(root.join("out/content/shared/x.png").is_file());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_name_in_another_letter_case_is_refused() {
    let (root, project) = bare_project("case");
    write(&project, "scenes/art/Hero.png", "png");
    write(&project, "scenes/main.yaml", &sprite("art/hero.png"));
    let message = refused(&root, &project);
    assert!(
        message.contains("`scenes/art/hero.png` differs in letter case from `scenes/art/Hero.png`"),
        "{message}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn every_missing_file_of_every_document_is_listed() {
    let (root, project) = bare_project("all-missing");
    write(
        &project,
        "scenes/main.yaml",
        "format: 1\npreload:\n  - early.prefab.yaml\nentities:\n  - name: a\n    prefab: gone.prefab.yaml\n    overrides:\n      body:\n        Sprite:\n          texture: override.png\n",
    );
    write(
        &project,
        "scenes/child.yaml",
        "format: 1\nbase: nowhere.yaml\nentities: []\n",
    );
    write(
        &project,
        "scenes/parts/p.prefab.yaml",
        "format: 1\nkind: prefab\nclips:\n  run: run.anim.yaml\nentities:\n  - name: inner\n    prefab: inner.prefab.yaml\n",
    );
    let message = refused(&root, &project);
    for line in [
        "`scenes/gone.prefab.yaml` is not there, named at scenes/main.yaml /entities/0/prefab",
        "`scenes/early.prefab.yaml` is not there, named at scenes/main.yaml /preload/0",
        "`scenes/override.png` is not there, named at scenes/main.yaml /entities/0/overrides/body/Sprite/texture",
        "`scenes/nowhere.yaml` is not there, named at scenes/child.yaml /base",
        "`scenes/parts/run.anim.yaml` is not there, named at scenes/parts/p.prefab.yaml /clips/run",
        "`scenes/parts/inner.prefab.yaml` is not there, named at scenes/parts/p.prefab.yaml /entities/0/prefab",
    ] {
        assert!(message.contains(line), "{line}\n{message}");
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_nested_scene_may_name_from_the_root_folder_or_its_own() {
    let (root, project) = bare_project("nested");
    write(&project, "scenes/art/root.png", "png");
    write(&project, "scenes/levels/own.png", "png");
    write(&project, "scenes/levels/a.yaml", &sprite("art/root.png"));
    write(&project, "scenes/levels/b.yaml", &sprite("own.png"));
    shipped(&root, &project);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_games_own_component_and_a_broken_document_are_left_alone() {
    let (root, project) = bare_project("unjudged");
    write(
        &project,
        "scenes/main.yaml",
        &scene("      Loot:\n        texture: gone.png\n      Sprite:\n        texture: \"\"\n"),
    );
    write(&project, "scenes/broken.yaml", "entities: [\n");
    write(&project, "scenes/data.yaml", "kind: weapon\ndamage: 1\n");
    shipped(&root, &project);
    let _ = std::fs::remove_dir_all(&root);
}

/// The refusal of an export over an earlier one, which must leave `out` byte for byte.
fn refused_again(root: &Path, project: &Path, replays: &[PathBuf]) -> Failure {
    let out = root.join("out");
    let before = snapshot(&out);
    let failure = match export_named(root, project, "probe", replays) {
        Ok(_) => panic!("the export was not refused"),
        Err(failure) => failure,
    };
    assert!(
        snapshot(&out) == before,
        "a refused export changed `out`: {failure:?}"
    );
    failure
}

#[test]
fn a_refused_export_leaves_the_previous_one_as_it_was() {
    let (root, project) = bare_project("kept");
    write(&project, "scenes/a.txt", "first");
    shipped(&root, &project);
    write(&project, "scenes/a.txt", "second");
    write(&project, "scenes/main.yaml", &sprite("gone.png"));
    refused_again(&root, &project, &[]);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_replay_ships_with_its_bytes_and_ships_again_over_the_first() {
    let (root, project) = bare_project("replay");
    write(&root, "runs/one.lrp", "first run");
    let replays = [root.join("runs/one.lrp")];
    for _ in 0..2 {
        if let Err(failure) = export_named(&root, &project, "probe", &replays) {
            panic!("{failure:?}");
        }
        assert_eq!(
            std::fs::read(root.join("out/content/one.lrp")).unwrap(),
            b"first run"
        );
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_replay_named_like_something_shipped_is_refused() {
    let (root, project) = bare_project("replay-clash");
    shipped(&root, &project);
    for file in [
        "x/scenes",
        "x/ludion.toml",
        "y/LUDION.TOML",
        "a/r.lrp",
        "b/R.lrp",
    ] {
        write(&root, file, file);
    }
    for names in [
        &["x/scenes"][..],
        &["x/ludion.toml"],
        &["y/LUDION.TOML"],
        &["a/r.lrp", "b/R.lrp"],
    ] {
        let replays: Vec<PathBuf> = names.iter().map(|name| root.join(name)).collect();
        let Failure::Diagnostic(diagnostic) = refused_again(&root, &project, &replays) else {
            panic!("{names:?}");
        };
        assert!(
            diagnostic.message.contains("would overwrite"),
            "{names:?}: {}",
            diagnostic.message
        );
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_terrain_that_cannot_be_baked_leaves_the_previous_export_as_it_was() {
    let (root, project) = bare_project("terrain-kept");
    write(&project, "scenes/a.txt", "first");
    std::fs::write(project.join("scenes/h.png"), gray16_png(9)).unwrap();
    write(&project, "scenes/ground.terrain.yaml", TERRAIN_RECIPE);
    assert_eq!(export(&root, &project).unwrap().terrains, 1);
    write(&project, "scenes/a.txt", "second");
    write(&project, "maps/h.png", "outside");
    for recipe in [
        "kind: terrain\n".to_string(),
        TERRAIN_RECIPE.replace("h.png", "../maps/h.png"),
    ] {
        write(&project, "scenes/ground.terrain.yaml", &recipe);
        let Failure::Diagnostics(faults) = refused_again(&root, &project, &[]) else {
            panic!("{recipe}");
        };
        assert!(
            faults[0].message.contains("ground.terrain.yaml"),
            "{faults:?}"
        );
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_swings_mesh_is_never_opened_so_it_may_be_missing() {
    let (root, project) = bare_project("unread-swing");
    write(
        &project,
        "scenes/main.yaml",
        &scene(
            "      MeleeSwing:\n        shape:\n          mesh:\n            path: gone.mesh.yaml\n",
        ),
    );
    shipped(&root, &project);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_cameras_last_applied_path_may_be_missing() {
    let (root, project) = bare_project("unread-camera");
    write(
        &project,
        "scenes/main.yaml",
        &scene(
            "      CameraRig:\n        state:\n          last_applied:\n            mode:\n              track:\n                path: gone.path.yaml\n",
        ),
    );
    shipped(&root, &project);
    let _ = std::fs::remove_dir_all(&root);
}

const MESH_COLLIDER: &str =
    "      Collider:\n        shape:\n          mesh:\n            path: gone.mesh.yaml\n";

#[test]
fn a_mesh_collider_of_a_scene_without_physics_may_be_missing() {
    let (root, project) = bare_project("unread-collider");
    write(&project, "scenes/main.yaml", &scene(MESH_COLLIDER));
    shipped(&root, &project);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_mesh_collider_is_checked_in_a_prefab_and_wherever_physics_reaches() {
    const LINE: &str = "`scenes/gone.mesh.yaml` is not there";
    let (root, project) = bare_project("read-collider");
    let physics = "physics:\n  space: free\n";
    let own = scene(MESH_COLLIDER).replace("format: 1\n", &format!("format: 1\n{physics}"));
    write(&project, "scenes/main.yaml", &own);
    assert!(refused(&root, &project).contains(LINE));

    // A base has no `physics:` of its own, and is loaded with its child's.
    write(&project, "scenes/main.yaml", &scene(MESH_COLLIDER));
    write(
        &project,
        "scenes/child.yaml",
        &format!("format: 1\nbase: main.yaml\n{physics}entities: []\n"),
    );
    assert!(refused(&root, &project).contains(LINE));

    std::fs::remove_file(project.join("scenes/child.yaml")).unwrap();
    write(&project, "scenes/main.yaml", "format: 1\nentities: []\n");
    write(
        &project,
        "scenes/p.prefab.yaml",
        &scene(MESH_COLLIDER).replace("format: 1\n", "format: 1\nkind: prefab\n"),
    );
    assert!(refused(&root, &project).contains(LINE));
    let _ = std::fs::remove_dir_all(&root);
}

const IMPORT: &str = "name = \"probe\"\ndefault_scene = \"scenes/main.yaml\"\n\n[[import]]\nfrom = \"art/*/export/*.gltf\"\nto = \"assets/derived\"\n";

#[test]
fn no_lock_is_made_through_a_link_out_of_the_project() {
    let cook =
        "name = \"probe\"\ndefault_scene = \"scenes/main.yaml\"\n\n[cook]\nroots = [\"shared\"]\n";
    for (tag, link, manifest) in [
        ("lock-import", "assets", IMPORT),
        ("lock-cook", ".ludion", cook),
    ] {
        let (root, project) = bare_project(tag);
        std::fs::create_dir_all(project.join("shared")).unwrap();
        let elsewhere = root.join("elsewhere");
        std::fs::create_dir_all(elsewhere.join("derived")).unwrap();
        link_dir(&project.join(link), &elsewhere);
        write(&project, "ludion.toml", manifest);
        let before = snapshot(&elsewhere);
        let message = refused(&root, &project);
        assert!(snapshot(&elsewhere) == before, "{tag} wrote outside");
        assert!(message.contains("leads outside"), "{message}");
        remove_tree(&root, &[&format!("project/{link}")]);
    }
}

fn grid(component: &str, field: &str, rows: &str) -> String {
    scene(&format!(
        "      {component}:\n        legend:\n          A:\n            {field}: used.png\n          B:\n            {field}: unused.png\n{rows}"
    ))
}

#[test]
fn a_legend_entry_no_row_uses_may_be_missing() {
    for component in ["Tilemap", "MeshGrid"] {
        let (root, project) = bare_project(&format!("legend-{component}"));
        let field = if component == "Tilemap" {
            "texture"
        } else {
            "shape:\n              asset"
        };
        let rows = "        rows:\n          - AA\n";
        write(&project, "scenes/main.yaml", &grid(component, field, rows));
        let message = refused(&root, &project);
        assert!(message.contains("used.png` is not there"), "{message}");
        assert!(!message.contains("unused.png"), "{message}");
        write(&project, "scenes/used.png", "png");
        shipped(&root, &project);
        // Without rows, as in an override of the legend alone, any entry may be used.
        write(&project, "scenes/main.yaml", &grid(component, field, ""));
        let failure = refused_again(&root, &project, &[]);
        assert!(format!("{failure:?}").contains("unused.png"), "{failure:?}");
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[test]
fn a_file_an_export_leaves_out_is_said_to_be_left_out() {
    let (root, project) = bare_project("left-out");
    for (file, named) in [
        ("scenes/.art/a.png", ".art/a.png"),
        ("scenes/save/b.png", "save/b.png"),
    ] {
        write(&project, file, "png");
        write(&project, "scenes/main.yaml", &sprite(named));
        let failure = match export(&root, &project) {
            Err(Failure::Diagnostic(diagnostic)) => diagnostic,
            other => panic!("{:?}", other.map(|_| ())),
        };
        let help = failure.help.unwrap();
        assert!(
            failure.message.contains(&format!("`{file}` is left out")),
            "{}",
            failure.message
        );
        assert!(help.contains("dot entries and `save/`"), "{help}");
        assert!(!help.contains("[cook] roots"), "{help}");
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_document_is_read_whatever_the_case_of_its_ending() {
    let (root, project) = bare_project("ending");
    write(&project, "scenes/level.YAML", &sprite("gone.png"));
    let message = refused(&root, &project);
    assert!(message.contains("scenes/level.YAML"), "{message}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn every_file_a_model_names_is_in_the_export() {
    let (root, project) = bare_project("model-files");
    write(&project, "scenes/main.yaml", &scene("      Tag: {}\n"));
    write(
        &project,
        "scenes/props/lamp.voxel.yaml",
        "format: 1\nkind: voxel\nsize:\n  - 1\n  - 1\n  - 1\npalette:\n  \
         from: ../../art/lamp.palette.yaml\nslices:\n  -\n    - A\n",
    );
    write(
        &project,
        "scenes/props/man.assembly.yaml",
        "format: 1\nkind: assembly\nsize:\n  - 1\n  - 1\n  - 1\npalette:\n  \
         from: man.palette.yaml\nparts:\n  - name: body\n    file: body.part.yaml\n    \
         place:\n      - 0\n      - 0\n      - 0\nclips:\n  idle:\n    clip: idle.anim.yaml\n",
    );
    write(
        &project,
        "scenes/props/skin.assembly.yaml",
        "format: 1\nkind: assembly\nmesh: skin.mesh.yaml\n",
    );
    let message = refused(&root, &project);
    for line in [
        "`art/lamp.palette.yaml` is not there, named at scenes/props/lamp.voxel.yaml /palette/from",
        "`scenes/props/man.palette.yaml` is not there, named at scenes/props/man.assembly.yaml /palette/from",
        "`scenes/props/body.part.yaml` is not there, named at scenes/props/man.assembly.yaml /parts/0/file",
        "`scenes/props/idle.anim.yaml` is not there, named at scenes/props/man.assembly.yaml /clips/idle",
        "`scenes/props/skin.mesh.yaml` is not there, named at scenes/props/skin.assembly.yaml /mesh",
    ] {
        assert!(message.contains(line), "{line}: {message}");
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn the_content_check_refuses_and_writes_nothing() {
    let (root, project) = bare_project("check-first");
    write(&project, "scenes/main.yaml", &sprite("gone.png"));
    let before = snapshot(&root);
    let manifest = ludion_engine::manifest::load(&project).unwrap();
    assert!(super::check_content(&project, &manifest).is_err());
    assert!(snapshot(&root) == before);
    write(&project, "scenes/gone.png", "png");
    super::check_content(&project, &manifest).unwrap();
    let _ = std::fs::remove_dir_all(&root);
}
