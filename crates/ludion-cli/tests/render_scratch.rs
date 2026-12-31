//! `ludion render --scratch`: one picture per document below `.ludion/scratch/render/` of its
//! project, and nothing else written. The sprite render needs no GPU.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use ludion_testkit::ScratchDir;

use crate::common::{Links, file_link};

const SPRITE: &str = "art/ship.sprite.yaml";
const PICTURE: &str = ".ludion/scratch/render/art/ship.sprite.png";
const SCENE: &str = "format: 1\nname: s\nentities: []\n";
const VOXEL: &str = include_str!("fixtures/good_voxel.voxel.yaml");

/// A `project` with its manifest, a sprite and a scene, beside an empty `elsewhere`.
fn tree(tag: &str) -> (ScratchDir, PathBuf, PathBuf) {
    let dir = ScratchDir::new(&format!("cli-scratch-{tag}"));
    let (project, elsewhere) = (dir.join("project"), dir.join("elsewhere"));
    std::fs::create_dir_all(project.join("art")).unwrap();
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::fs::write(project.join("ludion.toml"), "name = \"p\"\n").unwrap();
    std::fs::write(project.join("scene.yaml"), SCENE).unwrap();
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/atlas/ship.sprite.yaml");
    std::fs::copy(fixture, project.join(SPRITE)).unwrap();
    (dir, project, elsewhere)
}

fn run_in(folder: &Path, args: &[&str], follow: bool) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ludion"));
    command.current_dir(folder).arg("render").args(args);
    if follow {
        command.env("LUDION_FOLLOW_LINKS", "1");
    } else {
        command.env_remove("LUDION_FOLLOW_LINKS");
    }
    command.output().expect("run ludion")
}

fn scratch(folder: &Path, sprite: &str) -> Output {
    run_in(folder, &["--scratch", "--sprite", sprite], false)
}

fn said(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// Every file and link below `dir`, links not followed.
fn files(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                folders.push(entry.path());
            } else {
                found.push(entry.path());
            }
        }
    }
    found.sort();
    found
}

/// The run fails saying `expected`, and nothing below `dir` is new.
fn refused(dir: &Path, folder: &Path, args: &[&str], follow: bool, expected: &str) {
    let before = files(dir);
    let output = run_in(folder, args, follow);
    let said = said(&output);
    assert!(!output.status.success(), "{said}");
    assert!(said.contains(expected), "{expected:?} in {said}");
    assert_eq!(files(dir), before, "{said}");
}

#[test]
fn it_writes_one_picture_replaces_it_and_prints_its_path() {
    let (dir, project, _) = tree("ok");
    let mine = project.join(".ludion/scratch/mine.png");
    std::fs::create_dir_all(mine.parent().unwrap()).unwrap();
    std::fs::write(&mine, "mine").unwrap();
    let mut expected = files(&dir);
    expected.push(project.join(PICTURE));
    expected.sort();

    for _ in 0..2 {
        let output = scratch(&project, SPRITE);
        assert!(output.status.success(), "{}", said(&output));
        let printed = String::from_utf8_lossy(&output.stdout).replace('\\', "/");
        assert!(
            printed.starts_with(&format!("wrote {PICTURE} (")),
            "{printed}"
        );
        assert_eq!(files(&dir), expected);
        std::fs::write(project.join(PICTURE), "stale").unwrap();
    }
    assert_eq!(std::fs::read(&mine).unwrap(), b"mine");
}

#[test]
fn the_picture_lands_in_the_documents_project_from_above_and_below_it() {
    let (dir, project, _) = tree("cwd");
    let above = scratch(&dir, &format!("project/{SPRITE}"));
    assert!(above.status.success(), "{}", said(&above));
    let printed = String::from_utf8_lossy(&above.stdout).replace('\\', "/");
    assert!(
        printed.starts_with(&format!("wrote project/{PICTURE} (")),
        "{printed}"
    );
    std::fs::remove_file(project.join(PICTURE)).unwrap();

    let below = scratch(&project.join("art"), "ship.sprite.yaml");
    assert!(below.status.success(), "{}", said(&below));
    let printed = String::from_utf8_lossy(&below.stdout).into_owned();
    let path = printed
        .strip_prefix("wrote ")
        .and_then(|rest| rest.split_once(".png ("))
        .expect("a path")
        .0;
    assert!(Path::new(&format!("{path}.png")).is_absolute(), "{printed}");
    assert!(project.join(PICTURE).is_file(), "{printed}");
}

#[test]
fn a_name_with_a_space_a_quote_and_an_accent_is_kept() {
    let (_dir, project, _) = tree("name");
    let sprite = "art/l'été ship.sprite.yaml";
    std::fs::copy(project.join(SPRITE), project.join(sprite)).unwrap();
    let output = scratch(&project, sprite);
    assert!(output.status.success(), "{}", said(&output));
    assert!(
        project
            .join(".ludion/scratch/render/art/l'été ship.sprite.png")
            .is_file()
    );
}

#[test]
fn options_that_write_elsewhere_are_refused() {
    let (dir, project, _) = tree("options");
    for (option, value) in [
        ("--out", "x.png"),
        ("--dump-timings", "t.json"),
        ("--dump-voxels", "v.png"),
        ("--dump-gi", "g.png"),
        ("--dump-probes", "probes"),
    ] {
        refused(
            &dir,
            &project,
            &["--scene", "scene.yaml", option, value, "--scratch"],
            false,
            &format!("the argument '{option}' cannot be used with '--scratch'"),
        );
    }
    refused(
        &dir,
        &project,
        &["--scratch", "--model", "a.voxel.yaml,b.voxel.yaml"],
        false,
        "a lineup cannot be used with '--scratch'",
    );
}

#[test]
fn a_link_on_the_way_to_the_picture_is_refused() {
    for (tag, link) in [
        ("top", ".ludion"),
        ("mid", ".ludion/scratch"),
        ("leaf", ".ludion/scratch/render"),
    ] {
        let (dir, project, elsewhere) = tree(tag);
        let link = project.join(link);
        std::fs::create_dir_all(link.parent().unwrap()).unwrap();
        let mut links = Links::default();
        links.dir(&link, &elsewhere);
        let args = ["--scratch", "--sprite", SPRITE];
        refused(&dir, &project, &args, false, "L1038");
        assert!(files(&elsewhere).is_empty());
    }
}

#[test]
fn a_link_to_a_folder_of_the_project_is_refused_with_and_without_following_links() {
    let (dir, project, _) = tree("inside");
    let link = project.join(".ludion/scratch/render");
    std::fs::create_dir_all(link.parent().unwrap()).unwrap();
    let mut links = Links::default();
    links.dir(&link, &project.join("art"));
    for follow in [false, true] {
        let args = ["--scratch", "--sprite", SPRITE];
        refused(&dir, &project, &args, follow, "is a link");
    }
}

#[test]
fn a_link_or_a_folder_at_the_picture_is_refused() {
    let (dir, project, elsewhere) = tree("target");
    let picture = project.join(PICTURE);
    let args = ["--scratch", "--sprite", SPRITE];
    std::fs::create_dir_all(&picture).unwrap();
    refused(&dir, &project, &args, false, "is a folder");
    std::fs::remove_dir(&picture).unwrap();

    let outside = elsewhere.join("keep.png");
    std::fs::write(&outside, "keep").unwrap();
    let Some(_links) = file_link(&picture, &outside) else {
        eprintln!("skipped: this system makes no file link");
        return;
    };
    refused(&dir, &project, &args, false, "is a link");
    assert_eq!(std::fs::read(&outside).unwrap(), b"keep");
}

#[test]
fn a_document_outside_the_callers_project_is_refused() {
    let (dir, project, elsewhere) = tree("foreign");
    let sprite = project.join(SPRITE);
    let args = ["--scratch", "--sprite", sprite.to_str().unwrap()];
    refused(&dir, &elsewhere, &args, false, "another project");

    std::fs::remove_file(project.join("ludion.toml")).unwrap();
    refused(&dir, &project, &args, false, "add a `ludion.toml`");
}

#[test]
fn a_picture_or_a_run_too_large_is_refused_before_anything_is_drawn() {
    let (dir, project, _) = tree("large");
    std::fs::write(project.join("m.voxel.yaml"), VOXEL).unwrap();
    let huge = ["--width", "4000000000", "--height", "4000000000"];
    let large = ["--width", "20000", "--height", "20000"];
    let swept = ["--sweep", "/name=a,b,c,d,e,f,g,h,i,j,k,l,m,n,o,p"];
    let sweep = [&["--scene", "scene.yaml"][..], &swept, &large].concat();
    let model = [&["--model", "m.voxel.yaml"][..], &large].concat();
    let strip = [&["--scene", "scene.yaml", "--frames", "0,1"][..], &huge].concat();
    for args in [sweep, model, strip] {
        let out = [&args[..], &["--out", "x.png"]].concat();
        refused(&dir, &project, &out, false, "L2012");
        let with = [&["--scratch"][..], &args].concat();
        refused(&dir, &project, &with, false, "px of area '--scratch' draws");
    }
    let args = ["--scratch", "--scene", "scene.yaml", "--frames", "0,3601"];
    let expected = "the value '3601' for '--frames' is over the 3600 ticks '--scratch' runs";
    refused(&dir, &project, &args, false, expected);
}

#[test]
fn needs_gpu_a_swept_model_leaves_no_temporary_file() {
    let (dir, project, _) = tree("temp");
    std::fs::write(project.join("m.voxel.yaml"), VOXEL).unwrap();
    let temp = dir.join("temp");
    std::fs::create_dir(&temp).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_ludion"))
        .current_dir(&project)
        .envs(["TMPDIR", "TEMP", "TMP"].map(|name| (name, &temp)))
        .args(["render", "--scratch", "--model", "m.voxel.yaml"])
        .args(["--set", "/palette/A/color=#ff0000", "--views", "front"])
        .output()
        .expect("run ludion");
    // The copies are staged before the adapter, so this holds on a machine without one too.
    assert_eq!(files(&temp), Vec::<PathBuf>::new(), "{}", said(&output));
    assert!(std::fs::read_dir(&temp).unwrap().next().is_none());
    if !output.status.success() {
        if ludion_core::require_gpu::skip_no_adapter(said(&output).contains("error[L2003]")) {
            return;
        }
        panic!("render failed: {}", said(&output));
    }
}

#[test]
#[cfg(unix)]
fn a_line_break_in_a_name_does_not_break_the_result_line() {
    let (_dir, project, _) = tree("break");
    let sprite = "art/two\nlines.sprite.yaml";
    std::fs::copy(project.join(SPRITE), project.join(sprite)).unwrap();
    let output = scratch(&project, sprite);
    assert!(output.status.success(), "{}", said(&output));
    let printed = String::from_utf8_lossy(&output.stdout);
    let first = printed.lines().next().expect("a result line");
    assert!(first.starts_with("wrote "), "{printed}");
    assert!(first.contains("two\\u{a}lines.sprite.png ("), "{printed}");
}

#[test]
fn needs_gpu_a_terrain_render_leaves_the_bake_store_alone() {
    let (_dir, project, _) = tree("terrain");
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/terrain");
    for file in ["valley.yaml", "valley.terrain.yaml"] {
        std::fs::copy(example.join(file), project.join(file)).unwrap();
    }
    let args = [
        "--scratch",
        "--scene",
        "valley.yaml",
        "--width",
        "320",
        "--height",
        "180",
    ];
    let output = run_in(&project, &args, false);
    // The bake comes before the adapter, so this holds on a machine without one too.
    assert!(
        !project.join(".ludion/terrain").exists(),
        "{}",
        said(&output)
    );
    if !output.status.success() {
        if ludion_core::require_gpu::skip_no_adapter(said(&output).contains("error[L2003]")) {
            eprintln!("SKIPPED a_terrain_render_leaves_the_bake_store_alone: no GPU adapter");
            return;
        }
        panic!("render failed: {}", said(&output));
    }
    assert!(project.join(".ludion/scratch/render/valley.png").is_file());
}
