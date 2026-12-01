//! `ludion map-drift`: the map half of the drift gate, run over scratch projects that hold real tiny
//! maps compiled by the real `generate-map`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use ludion_core::ids::EntityId;
use ludion_core::math::f64 as math;
use ludion_ecs::{Parent, is_presentation};
use ludion_engine::hierarchy::world_transform;
use ludion_engine::{Engine, Name};

const ROOM: &str = "format: 1
kind: map
name: room
kit: kit.yaml
cell_size: 2.0
origin:
  - 0.0
  - 0.0
rows:
  - \"####\"
  - \"#..#\"
  - \"#..#\"
  - \"####\"
markers:
  - name: spawn
    kind: torch
    x: 5.0
    z: 5.0
";

/// The room with a gap in its right wall: the walker can leave.
const LEAKY: &str = "format: 1
kind: map
name: leaky
kit: kit.yaml
cell_size: 2.0
origin:
  - 0.0
  - 0.0
rows:
  - \"####\"
  - \"#...\"
  - \"#..#\"
  - \"####\"
markers:
  - name: spawn
    kind: torch
    x: 3.0
    z: 3.0
";

/// A sealed room with two `L1029` warnings: a `perch-` marker and another, both inside the well's
/// collider.
const PERCH: &str = "format: 1
kind: map
name: perch
kit: kit.yaml
cell_size: 2.0
origin:
  - 0.0
  - 0.0
rows:
  - \"####\"
  - \"#..#\"
  - \"#..#\"
  - \"####\"
markers:
  - name: spawn
    kind: torch
    x: 5.0
    z: 5.0
  - name: obstacle
    kind: well
    x: 3.0
    z: 3.0
  - name: perch-a
    kind: torch
    x: 3.0
    z: 3.0
  - name: buried
    kind: torch
    x: 3.0
    z: 3.0
";

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

/// A scratch project: `scenes/` holds the fixture kit and each `(file, text)` given.
fn scratch(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!("../../target/tmp/{name}"));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("scenes/rooms")).unwrap();
    std::fs::copy(fixtures().join("kit.yaml"), root.join("scenes/kit.yaml")).unwrap();
    for (file, text) in files {
        std::fs::write(root.join("scenes").join(file), text).unwrap();
    }
    root
}

fn ludion(cwd: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ludion"))
        .current_dir(cwd)
        .args(args)
        .output()
        .unwrap()
}

fn generate(root: &Path, args: &[&str]) {
    let mut all = vec!["generate-map"];
    all.extend_from_slice(args);
    let output = ludion(root, &all);
    assert!(
        output.status.success(),
        "{all:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// The clean project: a scene, a prefab and a mirrored prefab, all from one room map.
fn clean_project(name: &str) -> PathBuf {
    let root = scratch(name, &[("room.map.yaml", ROOM)]);
    generate(&root, &["scenes/room.map.yaml"]);
    generate(
        &root,
        &[
            "scenes/room.map.yaml",
            "--out",
            "scenes/rooms/room.prefab.yaml",
            "--prefab",
        ],
    );
    generate(
        &root,
        &[
            "scenes/room.map.yaml",
            "--out",
            "scenes/rooms/room-mx.prefab.yaml",
            "--mirror",
            "x",
            "--prefab",
        ],
    );
    root
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn a_clean_scene_prefab_and_mirrored_prefab_pass() {
    let root = clean_project("map-drift-clean");
    let output = ludion(&root, &["map-drift"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(
        stdout(&output).contains("1 map(s), 3 output(s) checked, none drifted"),
        "{}",
        stdout(&output)
    );

    // `--root` from elsewhere, and a positional scan dir.
    let elsewhere = ludion(
        &std::env::temp_dir(),
        &["map-drift", "--root", root.to_str().unwrap()],
    );
    assert!(elsewhere.status.success(), "{}", stderr(&elsewhere));
    let positional = ludion(&root, &["map-drift", "scenes/rooms"]);
    assert!(!positional.status.success(), "no map under scenes/rooms");
    assert!(
        stderr(&positional).contains("[L1041]"),
        "{}",
        stderr(&positional)
    );
}

#[test]
fn sensor_colliders_raise_no_warning_under_deny_warnings() {
    let root = scratch(
        "map-drift-sensors",
        &[
            (
                "sensor-skip.map.yaml",
                include_str!("fixtures/sensor-skip.map.yaml"),
            ),
            (
                "sensor-skip-frag.yaml",
                include_str!("fixtures/sensor-skip-frag.yaml"),
            ),
        ],
    );
    generate(&root, &["scenes/sensor-skip.map.yaml"]);
    let output = ludion(&root, &["map-drift", "--deny-warnings"]);
    assert!(output.status.success(), "{}", stderr(&output));
}

#[test]
fn an_edited_prefab_drifts_with_the_command_that_fixes_it() {
    let root = clean_project("map-drift-edited");
    let mx = root.join("scenes/rooms/room-mx.prefab.yaml");
    let mut text = std::fs::read_to_string(&mx).unwrap();
    text.push_str("# hand edit\n");
    std::fs::write(&mx, text).unwrap();

    let output = ludion(&root, &["map-drift"]);
    assert!(!output.status.success());
    let err = stderr(&output);
    assert!(err.contains("[L1039]"), "{err}");
    for part in [
        "ludion generate-map scenes/room.map.yaml",
        "--out scenes/rooms/room-mx.prefab.yaml",
        "--mirror x",
        "--prefab",
    ] {
        assert!(err.contains(part), "missing `{part}` in:\n{err}");
    }

    generate(
        &root,
        &[
            "scenes/room.map.yaml",
            "--out",
            "scenes/rooms/room-mx.prefab.yaml",
            "--mirror",
            "x",
            "--prefab",
        ],
    );
    let output = ludion(&root, &["map-drift"]);
    assert!(output.status.success(), "{}", stderr(&output));
}

#[test]
fn a_prefab_only_map_needs_no_default_scene_but_an_orphan_map_does() {
    let root = clean_project("map-drift-prefab-only");
    std::fs::remove_file(root.join("scenes/room.yaml")).unwrap();
    let output = ludion(&root, &["map-drift"]);
    assert!(output.status.success(), "{}", stderr(&output));

    std::fs::remove_file(root.join("scenes/rooms/room.prefab.yaml")).unwrap();
    std::fs::remove_file(root.join("scenes/rooms/room-mx.prefab.yaml")).unwrap();
    let output = ludion(&root, &["map-drift"]);
    assert!(!output.status.success());
    let err = stderr(&output);
    assert!(
        err.contains("[L1041]") && err.contains("scenes/room.yaml"),
        "{err}"
    );
}

#[test]
fn a_moved_copy_and_a_bad_recorded_flag_are_faults() {
    let root = clean_project("map-drift-moved");
    std::fs::copy(root.join("scenes/room.yaml"), root.join("scenes/copy.yaml")).unwrap();
    let output = ludion(&root, &["map-drift"]);
    assert!(!output.status.success());
    let err = stderr(&output);
    assert!(
        err.contains("[L1041]") && err.contains("moved or orphaned copy"),
        "{err}"
    );
    assert!(err.contains("scenes/copy.yaml"), "{err}");

    std::fs::remove_file(root.join("scenes/copy.yaml")).unwrap();
    std::fs::write(
        root.join("scenes/bad.yaml"),
        "format: 1\ngenerated_from: room.map.yaml --bogus 1\nentities: []\n",
    )
    .unwrap();
    let output = ludion(&root, &["map-drift"]);
    assert!(!output.status.success());
    let err = stderr(&output);
    assert!(err.contains("[L1041]") && err.contains("--bogus"), "{err}");
}

#[test]
fn a_leaking_map_fails_with_the_leak_attached() {
    let root = scratch("map-drift-leak", &[("leaky.map.yaml", LEAKY)]);
    generate(&root, &["scenes/leaky.map.yaml"]);
    let output = ludion(&root, &["map-drift"]);
    assert!(!output.status.success());
    let err = stderr(&output);
    assert!(err.contains("[L1040]") && err.contains("[L1041]"), "{err}");
}

#[test]
fn deny_warnings_and_allow_follow_the_perch_case() {
    let root = scratch("map-drift-perch", &[("perch.map.yaml", PERCH)]);
    generate(&root, &["scenes/perch.map.yaml"]);

    let plain = ludion(&root, &["map-drift"]);
    assert!(plain.status.success(), "{}", stderr(&plain));

    let denied = ludion(&root, &["map-drift", "--deny-warnings"]);
    assert!(!denied.status.success());
    let err = stderr(&denied);
    assert!(
        err.contains("denied warning L1029") && err.contains("perch-a") && err.contains("buried"),
        "{err}"
    );

    let allow = "L1029:marker `perch-";
    let partly = ludion(&root, &["map-drift", "--deny-warnings", "--allow", allow]);
    assert!(!partly.status.success());
    let err = stderr(&partly);
    assert!(err.contains("buried"), "{err}");
    assert!(
        !err.contains("perch-a"),
        "the allowed warning must not print:\n{err}"
    );

    let map = root.join("scenes/perch.map.yaml");
    let text = std::fs::read_to_string(&map).unwrap();
    let kept = text.split("  - name: buried").next().unwrap();
    std::fs::write(&map, kept).unwrap();
    generate(&root, &["scenes/perch.map.yaml"]);
    let clean = ludion(&root, &["map-drift", "--deny-warnings", "--allow", allow]);
    assert!(clean.status.success(), "{}", stderr(&clean));
}

#[test]
fn a_bad_allow_is_a_usage_error() {
    let root = clean_project("map-drift-allow-usage");
    let output = ludion(&root, &["map-drift", "--deny-warnings", "--allow", "nope"]);
    assert!(!output.status.success());
    assert!(stderr(&output).contains("--allow"), "{}", stderr(&output));
}

#[test]
fn json_carries_ok_and_the_files() {
    let root = clean_project("map-drift-json");
    let output = ludion(&root, &["map-drift", "--json"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let value: serde_json::Value = serde_json::from_str(stdout(&output).trim()).unwrap();
    assert_eq!(value["ok"], true);
    assert_eq!(value["maps"], 1);
    assert!(value["files"].as_array().unwrap().is_empty());

    std::fs::remove_file(root.join("scenes/room.yaml")).unwrap();
    std::fs::remove_file(root.join("scenes/rooms/room.prefab.yaml")).unwrap();
    std::fs::remove_file(root.join("scenes/rooms/room-mx.prefab.yaml")).unwrap();
    let output = ludion(&root, &["map-drift", "--json"]);
    assert!(!output.status.success());
    let value: serde_json::Value = serde_json::from_str(stdout(&output).trim()).unwrap();
    assert_eq!(value["ok"], false);
    let files = value["files"].as_array().unwrap();
    assert!(
        files
            .iter()
            .any(|f| f["file"] == "scenes/room.yaml" && f["diagnostics"][0]["code"] == "L1041"),
        "{value}"
    );
}

/// A sealed room whose wall tile is a merged, non-uniformly scaled blocker under a merged
/// presentation coping, with a rotated lamp marker.
const PARTS_ROOM: &str = "format: 1
kind: map
name: parts
kit: kit.yaml
cell_size: 2.0
origin:
  - 0.0
  - 0.0
rows:
  - \"####\"
  - \"#  #\"
  - \"#  #\"
  - \"####\"
markers:
  - name: spawn
    kind: torch
    x: 3.0
    z: 3.0
  - name: lamp
    kind: lamp
    x: 5.0
    z: 5.0
    rotation: 30.0
";

const PARTS_KIT: &str = "format: 1
kind: map-kit
tiles:
  \"#\":
    - name: wall
      shape: cube
      y: 1.5
      scale:
        - 2.0
        - 3.0
        - 1.5
      merge: true
      collider:
        aabb:
          - 1.0
          - 1.0
    - name: coping
      shape: cube
      y: 3.2
      scale:
        - 2.2
        - 0.25
        - 2.5
      merge: true
      presentation: true
kinds:
  torch:
    - shape: sphere
      y: 1.0
  lamp:
    - collider:
        box:
          - 0.2
          - 1.0
          - 0.2
      y: 1.0
    - shape: cube
      y: 0.9
      scale:
        - 0.1
        - 1.8
        - 0.3
      presentation: true
    - shape: cube
      y: 2.1
      scale:
        - 0.7
        - 0.4
        - 0.6
      presentation: true
";

#[test]
fn a_presentation_kit_parents_parts_at_their_world_pose_and_passes_drift() {
    let plain_kit = PARTS_KIT.replace("      presentation: true\n", "");
    assert_ne!(plain_kit, PARTS_KIT);
    let build = |name: &str, kit: &str| {
        let root = scratch(name, &[("parts.map.yaml", PARTS_ROOM), ("kit.yaml", kit)]);
        generate(&root, &["scenes/parts.map.yaml"]);
        let text = std::fs::read_to_string(root.join("scenes/parts.yaml")).unwrap();
        (root, text)
    };
    let (root, text) = build("map-drift-parts", PARTS_KIT);
    let (plain_root, plain_text) = build("map-drift-parts-plain", &plain_kit);

    let drift = ludion(&root, &["map-drift", "--deny-warnings"]);
    assert!(drift.status.success(), "{}", stderr(&drift));
    let colliders = |root: &Path| {
        let output = ludion(root, &["map-check", "scenes/parts.map.yaml"]);
        assert!(output.status.success(), "{}", stderr(&output));
        let report = stdout(&output);
        let (_, count) = report
            .lines()
            .find_map(|line| line.split_once(", colliders "))
            .unwrap_or_else(|| panic!("no collider count in:\n{report}"));
        count.to_string()
    };
    assert_eq!(colliders(&root), colliders(&plain_root));

    let plain = ludion_scene::parse(&plain_text).expect("the plain scene parses");
    let mut engine = Engine::with_project_root(root.join("scenes"));
    engine
        .load_inline_scene(&text)
        .expect("the parts scene loads");
    let world = engine.world_mut();
    let named: BTreeMap<String, EntityId> = world
        .query_ids::<(&Name,)>()
        .map(|(id, (name,))| (name.0.clone(), id))
        .collect();

    let mut parts = 0;
    for (name, &id) in &named {
        if !is_presentation(id) {
            continue;
        }
        parts += 1;
        let want = plain
            .entities
            .iter()
            .find(|e| e.name.as_deref() == Some(name))
            .and_then(|e| e.components.iter().find(|(n, _)| n == "Transform"))
            .map(|(_, transform)| transform)
            .expect("the plain kit emits the same name");
        let want_of = |field: &str| -> Vec<f64> {
            want[field]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_f64().unwrap())
                .collect()
        };
        let got = world_transform(world, id).expect("a posed part").trs;
        let yaw = want_of("rotation")[1].to_radians() / 2.0;
        // `q` and `-q` are one rotation.
        let [qx, qy, qz, qw] = got.rotation.map(f64::from);
        let sign = if qw < 0.0 { -1.0 } else { 1.0 };
        for (got, want) in
            [qx, qy, qz, qw]
                .into_iter()
                .zip([0.0, math::sin(yaw), 0.0, math::cos(yaw)])
        {
            assert!((sign * got - want).abs() < 1e-5, "{name}: rotation");
        }
        for (field, got) in [("translation", got.translation), ("scale", got.scale)] {
            for (got, want) in got.iter().zip(want_of(field)) {
                assert!(
                    (f64::from(*got) - want).abs() < 1e-5,
                    "{name} {field}: {got} vs {want}"
                );
            }
        }
        let parent = world.get::<Parent>(id).unwrap().expect("a parented part").0;
        let parent_name = &world.get::<Name>(parent).unwrap().expect("named").0;
        let expected = match name.strip_prefix("coping") {
            // The coping's anchor and extent are its wall's.
            Some(rect) => format!("wall{}", rect.trim_start_matches("-p1")),
            None => "lamp".to_string(),
        };
        assert_eq!(parent_name, &expected, "{name}");
        assert!(!is_presentation(parent), "{parent_name}");
    }
    assert!(
        parts >= 4,
        "the coping rects and both lamp parts: {named:?}"
    );
}

#[test]
fn explain_knows_the_fault_code() {
    let output = ludion(&std::env::temp_dir(), &["explain", "L1041"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stdout(&output).contains("map-drift"), "{}", stdout(&output));
}

#[test]
fn a_themed_prefab_seals_against_the_kit_it_ships_with() {
    let root = scratch("map-drift-themed", &[("room.map.yaml", ROOM)]);
    let kit = std::fs::read_to_string(fixtures().join("kit.yaml")).unwrap();
    std::fs::write(root.join("scenes/kit2.yaml"), &kit).unwrap();
    let themed = [
        "scenes/room.map.yaml",
        "--kit",
        "scenes/kit2.yaml",
        "--out",
        "scenes/rooms/themed.prefab.yaml",
        "--prefab",
    ];
    generate(&root, &["scenes/room.map.yaml"]);
    generate(&root, &themed);
    let output = ludion(&root, &["map-drift"]);
    assert!(output.status.success(), "{}", stderr(&output));

    // The themed kit's walls lose their collider: the room leaks only under that kit.
    let leaky = kit.replace(
        "      collider:\n        aabb:\n          - 1.0\n          - 1.0\n",
        "",
    );
    assert_ne!(leaky, kit);
    std::fs::write(root.join("scenes/kit2.yaml"), leaky).unwrap();
    generate(&root, &themed);
    let output = ludion(&root, &["map-drift"]);
    assert!(!output.status.success());
    let err = stderr(&output);
    assert!(err.contains("[L1040]") && err.contains("[L1041]"), "{err}");
    assert!(err.contains("room.map.yaml --kit kit2.yaml"), "{err}");
}
