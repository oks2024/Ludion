//! The reads of a confined root stay in the project by where a file really is, not only by how
//! its path is spelled.

use std::path::{Path, PathBuf};

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;

use crate::tests::{link_dir, link_file, project_tree, remove_tree};
use crate::{
    AssetRoot, check_destination, check_links, check_png_header, check_readable, check_store,
    load_bytes,
};

/// A `project` with an `art` folder, beside an `outside` folder whose names and bytes no message
/// may carry.
fn tree(name: &str) -> PathBuf {
    let dir = project_tree(name);
    std::fs::create_dir_all(dir.join("project/art")).unwrap();
    std::fs::create_dir_all(dir.join("elsewhere")).unwrap();
    std::fs::write(dir.join("project/art/in.bin"), b"in").unwrap();
    std::fs::write(dir.join("elsewhere/secret.bin"), b"hunter2").unwrap();
    let png = crate::encode_png(1, 1, &[0, 0, 0, 255]).unwrap();
    std::fs::write(dir.join("elsewhere/secret.png"), png).unwrap();
    dir
}

/// The refusals of every way a confined root opens `path`.
fn refusals(root: &Path, path: &str) -> Vec<Diagnostic> {
    let root = AssetRoot::content(root);
    [
        load_bytes(root, path).map(drop),
        check_readable(root, path),
        check_png_header(root, path),
    ]
    .into_iter()
    .map(|read| read.expect_err("a link out is not followed"))
    .collect()
}

fn assert_link_refusal(faults: &[Diagnostic], link: &str) {
    for fault in faults {
        assert_eq!(
            fault.code,
            code::CONTENT_PATH_OUTSIDE_ROOT,
            "{}",
            fault.message
        );
        assert!(fault.message.contains(link), "{}", fault.message);
        let help = fault.help.as_deref().expect("a refusal says what to do");
        for way in ["copy", "[[import]]", "LUDION_FOLLOW_LINKS=1"] {
            assert!(help.contains(way), "{help}");
        }
        let said = format!("{} {help}", fault.message);
        for held in ["elsewhere", "hunter2"] {
            assert!(!said.contains(held), "{said}");
        }
    }
}

#[test]
fn a_folder_link_out_of_the_project_is_refused() {
    let dir = tree("links-folder-out");
    link_dir(&dir.join("project/shared"), &dir.join("elsewhere"));
    let faults = refusals(&dir.join("project"), "shared/secret.png");
    assert_link_refusal(&faults, "shared");
    remove_tree(&dir, &["project/shared"]);
}

#[test]
fn a_file_link_out_of_the_project_is_refused() {
    let dir = tree("links-file-out");
    if link_file(
        &dir.join("project/art/pic.png"),
        &dir.join("elsewhere/secret.png"),
    ) {
        let faults = refusals(&dir.join("project"), "art/pic.png");
        assert_link_refusal(&faults, "art/pic.png");
        remove_tree(&dir, &["project/art/pic.png"]);
    } else {
        remove_tree(&dir, &[]);
    }
}

#[test]
fn a_link_to_nothing_is_refused_and_not_called_missing() {
    let dir = tree("links-dangling");
    std::fs::create_dir_all(dir.join("gone")).unwrap();
    link_dir(&dir.join("project/shared"), &dir.join("gone"));
    std::fs::remove_dir(dir.join("gone")).unwrap();
    let faults = refusals(&dir.join("project"), "shared/secret.png");
    assert_link_refusal(&faults, "shared");
    remove_tree(&dir, &["project/shared"]);
}

#[test]
fn a_file_that_is_only_missing_keeps_its_refusal() {
    let dir = tree("links-missing");
    for path in ["art/no.png", "no/such/folder.png"] {
        for fault in refusals(&dir.join("project"), path) {
            assert_eq!(fault.code, code::ASSET_FILE_IO, "{}", fault.message);
        }
    }
    remove_tree(&dir, &[]);
}

#[test]
fn a_link_inside_the_project_and_a_project_through_a_link_are_read() {
    let dir = tree("links-inside");
    link_dir(&dir.join("project/again"), &dir.join("project/art"));
    link_dir(&dir.join("alias"), &dir.join("project"));
    for root in ["project", "alias"] {
        let root = dir.join(root);
        let read = load_bytes(AssetRoot::content(&root), "again/in.bin").unwrap();
        assert_eq!(read.bytes, b"in");
    }
    remove_tree(&dir, &["project/again", "alias"]);
}

#[test]
fn a_scene_folder_reaches_a_link_elsewhere_in_its_project_and_not_one_out_of_it() {
    let dir = tree("links-climb");
    std::fs::create_dir_all(dir.join("project/scenes")).unwrap();
    link_dir(&dir.join("project/again"), &dir.join("project/art"));
    link_dir(&dir.join("project/shared"), &dir.join("elsewhere"));
    let scenes = dir.join("project/scenes");
    let root = AssetRoot::content(&scenes);
    assert_eq!(load_bytes(root, "../again/in.bin").unwrap().bytes, b"in");
    assert_link_refusal(&refusals(&scenes, "../shared/secret.png"), "shared");
    remove_tree(&dir, &["project/again", "project/shared"]);
}

#[test]
fn a_scene_folder_that_is_itself_a_link_out_is_refused() {
    let dir = tree("links-root-out");
    link_dir(&dir.join("project/scenes"), &dir.join("elsewhere"));
    let faults = refusals(&dir.join("project/scenes"), "secret.png");
    assert_link_refusal(&faults, "scenes");
    remove_tree(&dir, &["project/scenes"]);
}

#[test]
fn the_engine_link_of_a_project_is_followed_when_it_is_an_engine() {
    let dir = tree("links-engine");
    std::fs::create_dir_all(dir.join("engine/crates/ludion")).unwrap();
    std::fs::write(dir.join("engine/Cargo.toml"), "[workspace]\n").unwrap();
    std::fs::write(dir.join("engine/crates/ludion/Cargo.toml"), "[package]\n").unwrap();
    std::fs::write(dir.join("engine/notes.bin"), b"engine").unwrap();
    std::fs::create_dir_all(dir.join("project/.ludion")).unwrap();
    link_dir(&dir.join("project/.ludion/engine"), &dir.join("engine"));
    let project = dir.join("project");
    let root = AssetRoot::content(&project);
    let read = load_bytes(root, ".ludion/engine/notes.bin").unwrap();
    assert_eq!(read.bytes, b"engine");
    // A project file cannot widen its own reach by pointing that link anywhere else.
    remove_tree_link(&project.join(".ludion/engine"));
    link_dir(&project.join(".ludion/engine"), &dir.join("elsewhere"));
    crate::forget_checked_folders();
    let faults = refusals(&project, ".ludion/engine/secret.png");
    assert_link_refusal(&faults, ".ludion/engine");
    remove_tree(&dir, &["project/.ludion/engine"]);
}

fn remove_tree_link(link: &Path) {
    std::fs::remove_dir(link)
        .or_else(|_| std::fs::remove_file(link))
        .unwrap();
}

#[test]
fn a_path_the_user_typed_follows_links() {
    let dir = tree("links-typed");
    link_dir(&dir.join("project/shared"), &dir.join("elsewhere"));
    let project = dir.join("project");
    let root = AssetRoot::local_document_unconfined(&project);
    assert_eq!(
        load_bytes(root, "shared/secret.bin").unwrap().bytes,
        b"hunter2"
    );
    remove_tree(&dir, &["project/shared"]);
}

#[test]
fn a_linked_manifest_makes_the_folder_that_holds_the_link_the_project() {
    let dir = tree("links-manifest");
    std::fs::remove_file(dir.join("project/ludion.toml")).unwrap();
    std::fs::write(dir.join("elsewhere/ludion.toml"), "name = \"p\"\n").unwrap();
    if link_file(
        &dir.join("project/ludion.toml"),
        &dir.join("elsewhere/ludion.toml"),
    ) {
        let project = dir.join("project");
        let scenes = project.join("art");
        let root = AssetRoot::content(&scenes);
        std::fs::write(project.join("top.bin"), b"top").unwrap();
        assert_eq!(load_bytes(root, "../top.bin").unwrap().bytes, b"top");
        remove_tree(&dir, &["project/ludion.toml"]);
    } else {
        remove_tree(&dir, &[]);
    }
}

#[test]
fn a_remembered_folder_still_refuses_a_file_that_is_a_link_out() {
    let dir = tree("links-remembered");
    let project = dir.join("project");
    let root = AssetRoot::content(&project);
    assert_eq!(load_bytes(root, "art/in.bin").unwrap().bytes, b"in");
    if link_file(
        &project.join("art/pic.png"),
        &dir.join("elsewhere/secret.png"),
    ) {
        assert_link_refusal(&refusals(&project, "art/pic.png"), "art/pic.png");
        remove_tree(&dir, &["project/art/pic.png"]);
    } else {
        remove_tree(&dir, &[]);
    }
}

#[test]
fn a_folder_replaced_by_a_link_is_seen_again_once_forgotten() {
    let dir = tree("links-swapped");
    let project = dir.join("project");
    let root = AssetRoot::content(&project);
    assert_eq!(load_bytes(root, "art/in.bin").unwrap().bytes, b"in");
    std::fs::remove_dir_all(project.join("art")).unwrap();
    link_dir(&project.join("art"), &dir.join("elsewhere"));
    crate::forget_checked_folders();
    assert_link_refusal(&refusals(&project, "art/secret.png"), "art");
    remove_tree(&dir, &["project/art"]);
}

#[test]
fn a_refused_link_replaced_by_a_real_folder_is_read_without_forgetting() {
    let dir = tree("links-repaired");
    let project = dir.join("project");
    link_dir(&project.join("shared"), &dir.join("elsewhere"));
    assert_link_refusal(&refusals(&project, "shared/secret.png"), "shared");
    remove_tree_link(&project.join("shared"));
    std::fs::create_dir_all(project.join("shared")).unwrap();
    std::fs::write(project.join("shared/secret.png"), b"copied in").unwrap();
    let read = load_bytes(AssetRoot::content(&project), "shared/secret.png").unwrap();
    assert_eq!(read.bytes, b"copied in");
    remove_tree(&dir, &[]);
}

#[test]
fn a_folder_remembered_for_one_project_is_not_remembered_for_another() {
    let dir = tree("links-two");
    std::fs::create_dir_all(dir.join("other")).unwrap();
    std::fs::write(dir.join("other/ludion.toml"), "name = \"o\"\n").unwrap();
    // The same folder by the same spelling: inside for the project reached through the link, a
    // link out for the other.
    link_dir(&dir.join("via"), &dir.join("project"));
    let (alias, other) = (dir.join("via"), dir.join("other"));
    let file = alias.join("art/in.bin");
    check_links(&alias, &file).unwrap();
    check_links(&other, &file).unwrap_err();
    check_links(&alias, &file).unwrap();
    remove_tree(&dir, &["via"]);
}

#[test]
fn a_file_beside_a_folder_with_no_project_is_read_when_no_link_is_on_the_way() {
    let dir = tree("links-no-project");
    let meshes = dir.join("loose/meshes");
    std::fs::create_dir_all(&meshes).unwrap();
    std::fs::create_dir_all(dir.join("loose/textures")).unwrap();
    std::fs::write(dir.join("loose/textures/base.png"), b"png").unwrap();
    check_links(&meshes, &meshes.join("../textures/base.png")).unwrap();
    link_dir(&dir.join("loose/linked"), &dir.join("elsewhere"));
    check_links(&meshes, &meshes.join("../linked/secret.png")).unwrap_err();
    remove_tree(&dir, &["loose/linked"]);
}

#[test]
fn having_no_manifest_is_no_way_around_a_link() {
    let dir = tree("links-no-project-around");
    let meshes = dir.join("loose/meshes");
    std::fs::create_dir_all(&meshes).unwrap();
    // The folder climbed into is itself the link.
    link_dir(&dir.join("loose/textures"), &dir.join("elsewhere"));
    check_links(&meshes, &meshes.join("../textures/secret.png")).unwrap_err();
    remove_tree_link(&dir.join("loose/textures"));
    // Or holds one.
    std::fs::create_dir_all(dir.join("loose/textures")).unwrap();
    link_dir(&dir.join("loose/textures/more"), &dir.join("elsewhere"));
    check_links(&meshes, &meshes.join("../textures/more/secret.png")).unwrap_err();
    remove_tree(&dir, &["loose/textures/more"]);
}

#[test]
fn climbing_above_a_project_is_still_refused_by_the_path_rule() {
    let dir = tree("links-climbing");
    let project = dir.join("project");
    let found = load_bytes(AssetRoot::content(&project), "../elsewhere/secret.png").unwrap_err();
    assert_eq!(found.code.as_str(), "L1321", "{found}");
    assert!(!found.message.contains("link"), "{found}");
    remove_tree(&dir, &[]);
}

/// A project whose `.ludion/engine` links a checkout beside it.
fn engine_linked(name: &str) -> (PathBuf, PathBuf) {
    let dir = tree(name);
    std::fs::create_dir_all(dir.join("engine/crates/ludion")).unwrap();
    std::fs::write(dir.join("engine/Cargo.toml"), "[workspace]\n").unwrap();
    std::fs::write(dir.join("engine/crates/ludion/Cargo.toml"), "[package]\n").unwrap();
    let project = dir.join("project");
    std::fs::create_dir_all(project.join(".ludion")).unwrap();
    link_dir(&project.join(".ludion/engine"), &dir.join("engine"));
    (dir, project)
}

#[test]
fn the_engine_link_is_for_reading_only() {
    let (dir, project) = engine_linked("links-engine-write");
    let target = project.join(".ludion/engine/crates/ludion/new.yaml");
    // A read first, so that the folder is one already asked about.
    check_links(&project, &target).unwrap();
    check_destination(&project, &target).unwrap_err();
    remove_tree(&dir, &["project/.ludion/engine"]);
}

#[test]
fn a_store_that_leads_into_the_linked_engine_is_not_used() {
    let (dir, project) = engine_linked("links-engine-store");
    std::fs::create_dir_all(dir.join("engine/store")).unwrap();
    link_dir(&project.join(".ludion/terrain"), &dir.join("engine/store"));
    assert!(!check_store(&project.join(".ludion/terrain")));
    remove_tree(&dir, &["project/.ludion/engine", "project/.ludion/terrain"]);
}

#[test]
fn a_destination_is_looked_at_afresh() {
    let dir = tree("links-fresh");
    let project = dir.join("project");
    check_links(&project, &project.join("art/in.bin")).unwrap();
    std::fs::remove_dir_all(project.join("art")).unwrap();
    link_dir(&project.join("art"), &dir.join("elsewhere"));
    let found = check_destination(&project, &project.join("art/new.bin")).unwrap_err();
    let help = crate::link_help(&found, "");
    assert!(help.contains("inside the project"), "{help}");
    assert!(!help.contains("LUDION_FOLLOW_LINKS"), "{help}");
    remove_tree(&dir, &["project/art"]);
}

#[test]
fn the_link_named_is_the_one_that_leads_out() {
    let dir = tree("links-named");
    let project = dir.join("project");
    link_dir(&project.join("again"), &project.join("art"));
    link_dir(&project.join("art/x"), &dir.join("elsewhere"));
    let found = check_links(&project, &project.join("again/x/secret.bin")).unwrap_err();
    assert!(found.to_string().contains("`again/x`"), "{found}");
    remove_tree(&dir, &["project/again", "project/art/x"]);
}

#[test]
fn a_refusal_in_a_folder_of_no_project_also_names_the_manifest() {
    let dir = tree("links-loose-help");
    let loose = dir.join("loose");
    std::fs::create_dir_all(&loose).unwrap();
    link_dir(&loose.join("shared"), &dir.join("elsewhere"));
    link_dir(&dir.join("project/shared"), &dir.join("elsewhere"));
    let help = |folder: &Path| {
        let found = check_links(folder, &folder.join("shared/secret.png")).unwrap_err();
        crate::link_help(&found, "").to_owned()
    };
    assert!(help(&loose).contains("ludion.toml"), "{}", help(&loose));
    assert_eq!(help(&dir.join("project")), crate::LINK_HELP);
    remove_tree(&dir, &["loose/shared", "project/shared"]);
}

/// No spelling of a project folder refuses a file inside it or passes one outside.
#[test]
fn every_spelling_of_the_project_folder_gives_one_answer() {
    let dir = tree("links-spelling");
    let project = dir.join("project");
    link_dir(&project.join("shared"), &dir.join("elsewhere"));
    let mut roots = vec![
        project.clone(),
        project.join("art/.."),
        project.join("."),
        project.canonicalize().unwrap(),
    ];
    if cfg!(windows) {
        roots.push(PathBuf::from(project.to_str().unwrap().to_uppercase()));
        roots.push(PathBuf::from(project.to_str().unwrap().replace('\\', "/")));
    }
    let answers: Vec<_> = roots
        .iter()
        .map(|root| {
            let native = root.components().collect::<PathBuf>();
            (
                root.clone(),
                check_links(&native, &native.join("art").join("in.bin")).is_ok(),
                check_links(&native, &native.join("shared").join("secret.bin")).is_err(),
            )
        })
        .collect();
    remove_tree(&dir, &["project/shared"]);
    for (root, inside, outside) in answers {
        assert!(inside && outside, "{}: {inside} {outside}", root.display());
    }
}
