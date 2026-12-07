//! Integration tests for `ludion terrain check`, driven against the built binary. CPU only.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;

fn example() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/terrain/valley.terrain.yaml")
}

fn scratch(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("terrain-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn run_ludion(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ludion"))
        .args(args)
        .output()
        .expect("failed to run the ludion binary")
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn json(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).expect("--json emits one JSON object")
}

/// Copies the example into a fresh directory, applying `edit` to its text.
fn recipe(name: &str, edit: impl Fn(String) -> String) -> PathBuf {
    let dir = scratch(name);
    let path = dir.join("valley.terrain.yaml");
    std::fs::write(&path, edit(std::fs::read_to_string(example()).unwrap())).unwrap();
    path
}

#[test]
fn the_example_checks_and_the_second_run_hits_the_cache() {
    let path = recipe("ok", |text| text);
    let path = path.to_str().unwrap();
    let first = run_ludion(&["terrain", "check", path, "--json"]);
    assert!(first.status.success(), "{}", stderr(&first));
    let report = json(&first);
    assert_eq!(report["ok"], true);
    assert_eq!(report["size"], serde_json::json!([257, 257]));
    assert_eq!(report["cache"], "miss");
    let second = json(&run_ludion(&["terrain", "check", path, "--json"]));
    assert_eq!(second["cache"], "hit");
    assert_eq!(second["height_range"], report["height_range"]);
    let uncached = json(&run_ludion(&[
        "terrain",
        "check",
        path,
        "--json",
        "--no-cache",
    ]));
    assert_eq!(uncached["cache"], "off");
    assert_eq!(uncached["height_range"], report["height_range"]);
}

#[test]
fn the_text_report_names_size_range_and_cache() {
    let path = recipe("text", |text| text);
    let output = run_ludion(&["terrain", "check", path.to_str().unwrap()]);
    assert!(output.status.success(), "{}", stderr(&output));
    let out = String::from_utf8_lossy(&output.stdout);
    assert!(out.starts_with("OK (257x257 points"), "{out}");
    assert!(out.contains("cache miss"), "{out}");
}

#[test]
fn an_invalid_recipe_exits_non_zero_with_its_code() {
    let path = recipe("bad", |text| text.replace("path: river", "path: rivr"));
    let output = run_ludion(&["terrain", "check", path.to_str().unwrap(), "--json"]);
    assert!(!output.status.success());
    assert_eq!(json(&output)["ok"], false);
    let err = stderr(&output);
    assert!(
        err.contains("L1777") && err.contains("did you mean `river`"),
        "{err}"
    );
}

#[test]
fn a_missing_image_is_l1778() {
    let path = recipe("missing", |text| {
        text.replace(
            "heights:\n",
            "heights:\n  - op: image\n    file: terrain/none.png\n    low: 0.0\n    high: 10.0\n",
        )
    });
    let output = run_ludion(&["terrain", "check", path.to_str().unwrap()]);
    assert!(!output.status.success());
    assert!(stderr(&output).contains("L1778"), "{}", stderr(&output));
}

#[test]
fn a_file_path_may_climb_only_to_the_project_root() {
    let root = scratch("climb");
    let dir = root.join("project/terrain");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(root.join("project/ludion.toml"), "name = \"climb\"\n").unwrap();
    // Both files exist, so only the climb can refuse them.
    std::fs::write(root.join("project/inside.glb"), "").unwrap();
    std::fs::write(root.join("outside.glb"), "").unwrap();
    let path = dir.join("valley.terrain.yaml");
    for (mesh, ok) in [("../inside.glb", true), ("../../outside.glb", false)] {
        let text = format!(
            "format: 1\nkind: terrain\nsize:\n  - 9\n  - 9\nspacing: 1.0\nscatter:\n  - name: t\n    density: 0.1\n    kinds:\n      - mesh: {mesh}\n"
        );
        std::fs::write(&path, text).unwrap();
        for verb in [&["terrain", "check"][..], &["check-scene"][..]] {
            let mut args = verb.to_vec();
            args.push(path.to_str().unwrap());
            let output = run_ludion(&args);
            assert_eq!(output.status.success(), ok, "{mesh}: {}", stderr(&output));
            assert_eq!(
                stderr(&output).contains("L1778"),
                !ok,
                "{}",
                stderr(&output)
            );
        }
    }
}

fn height_png(path: &Path) {
    let file = std::fs::File::create(path).unwrap();
    let mut encoder = png::Encoder::new(file, 2, 2);
    encoder.set_color(png::ColorType::Grayscale);
    encoder.set_depth(png::BitDepth::Sixteen);
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(&[0; 8]).unwrap();
}

#[test]
fn a_parent_segment_in_the_recipe_path_adds_no_climb() {
    let root = scratch("dotted");
    std::fs::create_dir_all(root.join("project/t/a")).unwrap();
    std::fs::write(root.join("project/ludion.toml"), "name = \"dotted\"\n").unwrap();
    // Both images exist, so only the climb can refuse them.
    height_png(&root.join("project/x.png"));
    height_png(&root.join("x.png"));
    let path = root.join("project/t/a/../v.terrain.yaml");
    for (image, ok) in [
        ("../x.png", true),
        ("none/../../x.png", true),
        ("../../../x.png", false),
        ("../../x.png", false),
    ] {
        let text = format!(
            "format: 1\nkind: terrain\nsize:\n  - 9\n  - 9\nspacing: 1.0\nheights:\n  - op: image\n    file: {image}\n    low: 0.0\n    high: 1.0\n"
        );
        std::fs::write(&path, text).unwrap();
        for verb in [&["terrain", "check"][..], &["check-scene"][..]] {
            let mut args = verb.to_vec();
            args.push(path.to_str().unwrap());
            let output = run_ludion(&args);
            let err = stderr(&output);
            assert_eq!(output.status.success(), ok, "{image}: {err}");
            assert_eq!(err.contains("L1778"), !ok, "{image}: {err}");
        }
    }
    assert!(root.join("project/.ludion/terrain").is_dir());
}

#[test]
fn check_scene_validates_a_terrain_recipe() {
    let output = run_ludion(&["check-scene", example().to_str().unwrap()]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(String::from_utf8_lossy(&output.stdout).contains("OK (terrain)"));
    let path = recipe("scene-bad", |text| {
        text.replace("spacing: 1.0", "spacing: -1.0")
    });
    let output = run_ludion(&["check-scene", path.to_str().unwrap()]);
    assert!(!output.status.success());
    assert!(stderr(&output).contains("L1774"), "{}", stderr(&output));
}
