//! Integration tests for `ludion check-scene`, driven against the built `ludion` binary.

use std::path::Path;
use std::process::{Command, Output};

fn run_check_scene(file: &str) -> Output {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(file);
    Command::new(env!("CARGO_BIN_EXE_ludion"))
        .arg("check-scene")
        .arg(fixture)
        .output()
        .expect("failed to run the ludion binary")
}

/// A valid scene checks clean: zero exit and a one-line summary with the counts.
#[test]
fn good_scene_succeeds() {
    let output = run_check_scene("good.yaml");
    assert!(
        output.status.success(),
        "expected success, stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("OK"), "stdout was: {stdout}");
    assert!(stdout.contains("2 entities"), "stdout was: {stdout}");
    assert!(stdout.contains("1 component)"), "stdout was: {stdout}");
}

/// A broken scene exits non-zero and prints, per defect: the L-code, the JSON Pointer to the
/// offending node, and a concrete suggestion. This is the Phase 1 exit criterion for the CLI.
#[test]
fn broken_scene_prints_code_pointer_and_suggestion() {
    let output = run_check_scene("broken.yaml");
    assert!(!output.status.success(), "expected a non-zero exit");
    let stderr = String::from_utf8_lossy(&output.stderr);

    // Defect 1: component name typo → unknown component with a nearest-match suggestion.
    assert!(stderr.contains("error[L1013]"), "stderr was: {stderr}");
    assert!(
        stderr.contains("/entities/0/components/Parnet"),
        "stderr was: {stderr}"
    );
    assert!(
        stderr.contains("nearest match is `Parent`"),
        "stderr was: {stderr}"
    );

    // Defect 2: negative entity index → schema range violation at the exact field.
    assert!(stderr.contains("error[L1014]"), "stderr was: {stderr}");
    assert!(
        stderr.contains("/entities/1/components/Parent/index"),
        "stderr was: {stderr}"
    );

    // The summary counts both.
    assert!(stderr.contains("2 errors found"), "stderr was: {stderr}");
}

/// A name in a document cannot drive the terminal: its control characters print as text.
#[test]
fn a_name_with_an_escape_sequence_prints_no_raw_escape() {
    let dir = std::env::temp_dir().join(format!("ludion-check-escape-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let scene = dir.join("escape.yaml");
    std::fs::write(
        &scene,
        "format: 1\nname: escape\nentities:\n  - name: a\n    components:\n      \"Red\\x1b[31m\": {}\n",
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_ludion"))
        .arg("check-scene")
        .arg(&scene)
        .output()
        .expect("failed to run the ludion binary");
    let _ = std::fs::remove_dir_all(&dir);

    assert!(!output.status.success(), "expected a non-zero exit");
    assert!(!output.stdout.contains(&0x1b));
    assert!(!output.stderr.contains(&0x1b));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("Red\\u{1b}[31m"), "stderr was: {stderr}");
}

/// A grid one cell over the limit is refused at its `rows`.
#[test]
fn a_grid_over_the_cell_limit_is_l1351() {
    let dir = std::env::temp_dir().join(format!("ludion-check-grid-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let scene = dir.join("grid.yaml");
    let row = format!("          - \"{}\"\n", "#".repeat(1024));
    std::fs::write(
        &scene,
        format!(
            "format: 1\nname: grid\nentities:\n  - components:\n      Tilemap:\n        legend:\n          \
             \"#\": {{}}\n        rows:\n{}          - \"#\"\n",
            row.repeat(1024)
        ),
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_ludion"))
        .arg("check-scene")
        .arg(&scene)
        .output()
        .expect("failed to run the ludion binary");
    let _ = std::fs::remove_dir_all(&dir);

    assert!(!output.status.success(), "expected a non-zero exit");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("error[L1351]"), "stderr was: {stderr}");
    assert!(
        stderr.contains("/entities/0/components/Tilemap/rows"),
        "stderr was: {stderr}"
    );
    assert!(stderr.contains("1 error found"), "stderr was: {stderr}");
}

/// A missing file is an L1015 diagnostic, not a panic.
#[test]
fn missing_file_is_l1015() {
    let output = Command::new(env!("CARGO_BIN_EXE_ludion"))
        .args(["check-scene", "does-not-exist.yaml"])
        .output()
        .expect("failed to run the ludion binary");
    assert!(!output.status.success(), "expected a non-zero exit");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("error[L1015]"), "stderr was: {stderr}");
    assert!(
        stderr.contains("does-not-exist.yaml"),
        "stderr was: {stderr}"
    );
}

/// Every L-code check-scene can print has a working `ludion explain` entry — the two commands
/// are two halves of one loop (see error → explain error).
#[test]
fn scene_codes_are_explainable() {
    for code in ["L1013", "L1014", "L1015"] {
        let output = Command::new(env!("CARGO_BIN_EXE_ludion"))
            .args(["explain", code])
            .output()
            .expect("failed to run the ludion binary");
        assert!(
            output.status.success(),
            "`ludion explain {code}` failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

fn run_check_scene_args(file: &str, args: &[&str]) -> Output {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(file);
    Command::new(env!("CARGO_BIN_EXE_ludion"))
        .arg("check-scene")
        .arg(fixture)
        .args(args)
        .output()
        .expect("failed to run the ludion binary")
}

/// `--bounds` on a scene prints the resolved symmetric layer matrix before the `OK` line: `sensor`
/// ignores `default`, so `default` lists `sensor` too, and `dummy` ignores itself.
#[test]
fn bounds_prints_the_resolved_layer_matrix() {
    let output = run_check_scene_args("layers.yaml", &["--bounds"]);
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(
        lines[..4],
        [
            "layers:",
            "  default: ignores sensor",
            "  dummy: ignores dummy",
            "  sensor: ignores default",
        ],
        "stdout was: {stdout}"
    );
    assert!(lines[4].contains("OK"), "stdout was: {stdout}");
}

/// `--bounds --json` is the summary object with the layer matrix added.
#[test]
fn bounds_json_prints_one_object() {
    let output = run_check_scene_args("layers.yaml", &["--bounds", "--json"]);
    assert!(output.status.success());
    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("stdout is one JSON object");
    assert_eq!(value["ok"], true);
    assert_eq!(value["kind"], "scene");
    assert_eq!(
        value["layers"],
        serde_json::json!([
            { "name": "default", "ignores": ["sensor"], "query_only": 0 },
            { "name": "dummy", "ignores": ["dummy"], "query_only": 0 },
            { "name": "sensor", "ignores": ["default"], "query_only": 0 },
        ])
    );
}

/// `--bounds` appends `(N query-only)` to a layer's line only when entities list it in `QueryLayers`.
#[test]
fn bounds_text_shows_query_only_counts() {
    let output = run_check_scene_args("layers-query-only.yaml", &["--bounds"]);
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(
        lines[..4],
        [
            "layers:",
            "  default: ignores sensor",
            "  dummy: ignores dummy (3 query-only)",
            "  sensor: ignores default (1 query-only)",
        ],
        "stdout was: {stdout}"
    );
}

/// Under `--json` every layer carries `query_only`, zero included.
#[test]
fn bounds_json_shows_query_only_counts() {
    let output = run_check_scene_args("layers-query-only.yaml", &["--bounds", "--json"]);
    assert!(output.status.success());
    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("stdout is one JSON object");
    assert_eq!(
        value["layers"],
        serde_json::json!([
            { "name": "default", "ignores": ["sensor"], "query_only": 0 },
            { "name": "dummy", "ignores": ["dummy"], "query_only": 3 },
            { "name": "sensor", "ignores": ["default"], "query_only": 1 },
        ])
    );
}

/// An `Animation.hold` above 1 is echoed once, in text before the `OK` line; the entity at the
/// default hold is not.
#[test]
fn a_stepped_animation_is_echoed_in_text() {
    let output = run_check_scene("stepped.yaml");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stepped: Vec<&str> = stdout.lines().filter(|l| l.contains("stepped:")).collect();
    assert_eq!(stepped.len(), 1, "stdout was: {stdout}");
    assert!(
        stepped[0].contains("stepped: hero hold 5"),
        "stdout was: {stdout}"
    );
}

/// Under `--bounds --json` the stepped entities are a `stepped` array; a scene with no hold has no
/// such key.
#[test]
fn stepped_animations_are_in_the_json_only_when_present() {
    let output = run_check_scene_args("stepped.yaml", &["--bounds", "--json"]);
    assert!(output.status.success());
    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("stdout is one JSON object");
    assert_eq!(
        value["stepped"],
        serde_json::json!([{ "entity": 0, "name": "hero", "hold": 5 }])
    );

    let output = run_check_scene_args("good.yaml", &["--bounds", "--json"]);
    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("stdout is one JSON object");
    assert!(value.get("stepped").is_none(), "{value}");
}

/// A scene that declares no layers says so instead of printing a matrix.
#[test]
fn bounds_on_an_unlayered_scene_says_none_declared() {
    let output = run_check_scene_args("layers-unlayered.yaml", &["--bounds"]);
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.starts_with("layers: none declared"),
        "stdout was: {stdout}"
    );
}

/// A collider naming an undeclared layer is `L1186` with the pointer and the nearest match.
#[test]
fn an_undeclared_layer_is_l1186() {
    let output = run_check_scene_args("layers-unknown.yaml", &[]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("L1186"), "stderr was: {stderr}");
    assert!(
        stderr.contains("/entities/0/components/Collider/layer"),
        "stderr was: {stderr}"
    );
    assert!(
        stderr.contains("nearest match is `dummy`"),
        "stderr was: {stderr}"
    );
}

/// A `SurfaceTag` naming an undeclared surface is `L1690` with the pointer and the nearest match.
#[test]
fn an_undeclared_surface_is_l1690() {
    let output = run_check_scene_args("surfaces-unknown.yaml", &[]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("L1690"), "stderr was: {stderr}");
    assert!(
        stderr.contains("/entities/0/components/SurfaceTag/surface"),
        "stderr was: {stderr}"
    );
    assert!(
        stderr.contains("nearest match is `metal_grate`"),
        "stderr was: {stderr}"
    );
}

/// A `SurfaceOverlay` on a solid (non-sensor) collider is `L1693` with the pointer.
#[test]
fn an_overlay_on_a_solid_is_l1693() {
    let output = run_check_scene_args("surface-overlay-solid.yaml", &[]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("L1693"), "stderr was: {stderr}");
    assert!(
        stderr.contains("/entities/0/components/SurfaceOverlay"),
        "stderr was: {stderr}"
    );
}

/// A `SurfaceTag.parts` index past the entity's `compound` parts is `L1694` with the pointer.
#[test]
fn a_part_index_past_the_compound_is_l1694() {
    let output = run_check_scene_args("surface-part-out-of-range.yaml", &[]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("L1694"), "stderr was: {stderr}");
    assert!(
        stderr.contains("/entities/0/components/SurfaceTag/parts/0/part"),
        "stderr was: {stderr}"
    );
}

/// A layer on a 2D collider the solver does not claim is `L1187`.
#[test]
fn a_layer_on_an_unclaimed_collider_is_l1187() {
    let output = run_check_scene_args("layers-unclaimed.yaml", &[]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("L1187"), "stderr was: {stderr}");
    assert!(
        stderr.contains("/entities/0/components/Collider/layer"),
        "stderr was: {stderr}"
    );
}

/// A sensor on a rigid body is `L1291`.
#[test]
fn a_rigid_sensor_is_l1291() {
    let output = run_check_scene_args("sensor-rigid.yaml", &[]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("L1291"), "stderr was: {stderr}");
    assert!(
        stderr.contains("/entities/0/components/Collider/sensor"),
        "stderr was: {stderr}"
    );
}

/// A sensor on a heightfield (or mesh) is `L1292`.
#[test]
fn a_heightfield_sensor_is_l1292() {
    let output = run_check_scene_args("sensor-heightfield.yaml", &[]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("L1292"), "stderr was: {stderr}");
    assert!(
        stderr.contains("/entities/0/components/Collider/sensor"),
        "stderr was: {stderr}"
    );
}

/// A sensor on a 2D collider the solver does not claim is `L1293`.
#[test]
fn a_sensor_on_an_unclaimed_collider_is_l1293() {
    let output = run_check_scene_args("sensor-unclaimed.yaml", &[]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("L1293"), "stderr was: {stderr}");
    assert!(
        stderr.contains("/entities/0/components/Collider/sensor"),
        "stderr was: {stderr}"
    );
}

/// A `SkinBone` naming a bone that is not a joint of its skin's mesh document is `L1195`, with the
/// pointer at `bone` and the nearest joint name.
#[test]
fn a_skin_bone_unknown_bone_is_l1195() {
    let output = run_check_scene_args("skin-bone-unknown-bone.yaml", &[]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("L1195"), "stderr was: {stderr}");
    assert!(
        stderr.contains("/entities/1/components/SkinBone/bone"),
        "stderr was: {stderr}"
    );
    assert!(
        stderr.contains("nearest match is `child`"),
        "stderr was: {stderr}"
    );
}

/// `--json` alone prints the scene's summary object: `layers.yaml` has one entity and one component.
#[test]
fn json_alone_prints_the_scene_summary() {
    let output = run_check_scene_args("layers.yaml", &["--json"]);
    assert!(output.status.success());
    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("stdout is one JSON object");
    assert_eq!(value["kind"], "scene");
    assert_eq!(value["ok"], true);
    assert_eq!(value["entities"], 1);
    assert_eq!(value["components"], 1);
}

/// A document another verb validates is refused with `L0031`, pointed at `/kind`, and the help names
/// that verb.
#[test]
fn a_kind_checked_elsewhere_is_l0031() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("check_scene_elsewhere");
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    let file = dir.join("town.yaml");
    std::fs::write(&file, "kind: map\n").expect("write the map document");
    let output = Command::new(env!("CARGO_BIN_EXE_ludion"))
        .arg("check-scene")
        .arg(&file)
        .output()
        .expect("failed to run the ludion binary");
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.starts_with("error[L0031]: "), "stderr was: {stderr}");
    assert!(stderr.contains("--> /kind"), "stderr was: {stderr}");
    assert!(stderr.contains("generate-map"), "stderr was: {stderr}");
}

/// A rigid body under a `Parent` is `L1221`, pointed at its `body`, naming the parent.
#[test]
fn a_rigid_child_is_l1221() {
    let output = run_check_scene_args("hierarchy-rigid-child.yaml", &[]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("L1221"), "stderr was: {stderr}");
    assert!(
        stderr.contains("/entities/1/components/Collider/body"),
        "stderr was: {stderr}"
    );
    assert!(stderr.contains("`platform`"), "stderr was: {stderr}");
}

/// A `SurfaceTag.cells` table whose runs miss the heightfield's `(rows-1)*(cols-1)` cells is `L1696`.
#[test]
fn a_cell_run_that_misses_the_grid_is_l1696() {
    let output = run_check_scene_args("surface-cells-wrong-count.yaml", &[]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("L1696"), "stderr was: {stderr}");
    assert!(
        stderr.contains("/entities/0/components/SurfaceTag/cells"),
        "stderr was: {stderr}"
    );
}

/// A `kind: sculpt` document is refused with the way out.
#[test]
fn a_sculpt_document_is_refused() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("check_scene_sculpt");
    std::fs::create_dir_all(&dir).unwrap();
    let model = dir.join("ball.sculpt.yaml");
    std::fs::write(&model, "format: 1\nkind: sculpt\nresolution: 16\n").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_ludion"))
        .arg("check-scene")
        .arg(&model)
        .output()
        .expect("failed to run the ludion binary");

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "stderr was: {stderr}");
    assert!(
        stderr.contains("L1248")
            && stderr.contains("`kind: sculpt` was removed")
            && stderr.contains("export or generate a `kind: mesh` document"),
        "stderr was: {stderr}"
    );
}

/// A scene whose only finding is a warning prints it and passes, in text and under `--json`.
#[test]
fn a_scene_that_only_warns_passes_and_lists_the_warning() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("check-scene-warned");
    std::fs::create_dir_all(&dir).unwrap();
    let scene = dir.join("warned.yaml");
    std::fs::write(
        &scene,
        "format: 1\nentities:\n  - name: hud\n    components:\n      UiRect:\n        size:\n          - 10.0\n          - 10.0\n        fill: true\n",
    )
    .unwrap();
    let run = |extra: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_ludion"))
            .arg("check-scene")
            .arg(&scene)
            .args(extra)
            .output()
            .expect("failed to run the ludion binary")
    };

    let text = run(&[]);
    let stderr = String::from_utf8_lossy(&text.stderr);
    assert!(text.status.success(), "stderr was: {stderr}");
    assert!(stderr.contains("warning[L1316]"), "stderr was: {stderr}");

    let json = run(&["--json"]);
    assert!(json.status.success());
    let object: serde_json::Value = serde_json::from_slice(&json.stdout).expect("one object");
    assert_eq!(object["ok"], true);
    assert!(
        object["diagnostics"].to_string().contains("L1316"),
        "{object}"
    );
}

/// A `prefab:` entry with a number outside `f32` fails the check, as it fails a load.
#[test]
fn a_prefab_entry_placed_beyond_f32_fails_the_check() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("check-scene-wide-entry");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("point.prefab.yaml"),
        "format: 1\nkind: prefab\nname: point\nentities:\n  - name: base\n    components:\n      Transform: {}\n",
    )
    .unwrap();
    let scene = dir.join("wide.yaml");
    std::fs::write(
        &scene,
        "format: 1\nentities:\n  - name: one\n    prefab: point.prefab.yaml\n    transform:\n      translation:\n        - 1.0e39\n        - 0.0\n        - 0.0\n",
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_ludion"))
        .arg("check-scene")
        .arg(&scene)
        .output()
        .expect("failed to run the ludion binary");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "stderr was: {stderr}");
    assert!(
        stderr.contains("L1014") && stderr.contains("outside the f32 range"),
        "stderr was: {stderr}"
    );
}
