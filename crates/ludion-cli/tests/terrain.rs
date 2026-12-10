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

/// The river valley (513 points, 2 m): a copy of its recipe in a fresh directory, so the bake cache
/// lands under the scratch dir and not the example's.
fn river(name: &str) -> PathBuf {
    let dir = scratch(name);
    let path = dir.join("river-valley.terrain.yaml");
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/terrain/river-valley.terrain.yaml");
    std::fs::copy(source, &path).unwrap();
    path
}

fn river_scene() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/terrain/river-valley.yaml")
}

fn probe(path: &Path, x: &str, z: &str) -> Output {
    run_ludion(&["terrain", "probe", path.to_str().unwrap(), x, z, "--json"])
}

#[test]
fn stats_reports_the_ground_in_numbers() {
    let path = river("stats");
    let output = run_ludion(&["terrain", "stats", path.to_str().unwrap(), "--json"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let report = json(&output);
    assert_eq!(report["ok"], true);
    assert_eq!(report["size"], serde_json::json!([513, 513]));
    let bands = report["slope_bands"].as_object().unwrap();
    let keys: Vec<&str> = bands.keys().map(String::as_str).collect();
    assert_eq!(keys, ["0-10", "10-20", "20-30", "30-45", "45-90"]);
    let sum: f64 = bands.values().map(|v| v.as_f64().unwrap()).sum();
    assert!((sum - 1.0).abs() < 1e-5, "{sum}");
    assert!(report["layers"][0]["name"].is_string());
    assert!(report["surfaces"].is_array());
    assert!(report["water"]["wet_fraction"].as_f64().unwrap() > 0.0);
    assert!(report["water"]["max_depth"].as_f64().unwrap() > 0.0);
    assert_eq!(report["cache"], "miss");
}

#[test]
fn stats_text_has_a_header_and_four_indented_lines() {
    let path = river("stats-text");
    let output = run_ludion(&["terrain", "stats", path.to_str().unwrap()]);
    assert!(output.status.success(), "{}", stderr(&output));
    let out = String::from_utf8_lossy(&output.stdout);
    let lines: Vec<&str> = out.lines().collect();
    assert!(lines[0].starts_with("OK (513x513 points"), "{out}");
    let heads: Vec<&str> = lines[1..]
        .iter()
        .map(|l| l.split(':').next().unwrap())
        .collect();
    assert_eq!(
        heads,
        ["  slopes (deg)", "  layers", "  surfaces", "  water"]
    );
}

#[test]
fn probe_reads_the_ford_and_the_hill() {
    let path = river("probe");
    let ford = json(&probe(&path, "0", "60"));
    assert_eq!(ford["ok"], true);
    assert!(ford["water_depth"].as_f64().unwrap() > 0.0, "{ford}");
    assert!(ford["surface"].is_string(), "{ford}");
    assert_eq!(ford["point"], serde_json::json!([0.0, 60.0]));
    // Negative coordinates parse as numbers, not flags.
    let hill_out = probe(&path, "-200", "150");
    assert!(hill_out.status.success(), "{}", stderr(&hill_out));
    let hill = json(&hill_out);
    assert!(hill["height"].as_f64().unwrap() > ford["height"].as_f64().unwrap());
    let stats = json(&run_ludion(&[
        "terrain",
        "stats",
        path.to_str().unwrap(),
        "--json",
    ]));
    let [low, high] = [0, 1].map(|i| stats["height_range"][i].as_f64().unwrap());
    let height = hill["height"].as_f64().unwrap();
    assert!((low..=high).contains(&height), "{height} in {low}..{high}");
    let normal: f64 = hill["normal"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_f64().unwrap() * c.as_f64().unwrap())
        .sum();
    assert!((normal - 1.0).abs() < 1e-5);
    assert!(!hill["weights"].as_object().unwrap().is_empty());
}

#[test]
fn probe_outside_the_extent_is_l1782() {
    let path = river("probe-out");
    let output = probe(&path, "5000", "0");
    assert!(!output.status.success());
    assert!(stderr(&output).contains("L1782"), "{}", stderr(&output));
    let report = json(&output);
    assert_eq!(report["ok"], false);
    assert_eq!(report["diagnostics"][0]["code"], "L1782");
}

#[test]
fn map_writes_the_listed_pngs_at_the_stride_size() {
    let path = river("map");
    let out = scratch("map-out");
    let output = run_ludion(&[
        "terrain",
        "map",
        path.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
        "--stride",
        "4",
        "--json",
    ]);
    assert!(output.status.success(), "{}", stderr(&output));
    let report = json(&output);
    assert_eq!(report["stride"], 4);
    assert_eq!(report["orientation"], "x right, +z up");
    let files = report["files"].as_array().unwrap();
    let layers: Vec<&str> = files.iter().map(|f| f["layer"].as_str().unwrap()).collect();
    assert_eq!(layers, ["height", "slope", "layers", "water"]);
    for file in files {
        let path = file["path"].as_str().unwrap();
        let (width, height) = png_size(Path::new(path));
        assert_eq!([width, height], [129, 129], "{path}");
        assert_eq!(file["size"], serde_json::json!([129, 129]));
    }
    assert!(report["legend"]["water"].is_string());
}

/// The IHDR width and height of a PNG.
fn png_size(path: &Path) -> (u32, u32) {
    let bytes = std::fs::read(path).unwrap();
    assert_eq!(&bytes[1..4], b"PNG");
    let word = |at: usize| u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap());
    (word(16), word(20))
}

#[test]
fn map_walkable_needs_a_scene() {
    let path = river("map-usage");
    let out = scratch("map-usage-out");
    let output = run_ludion(&[
        "terrain",
        "map",
        path.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
        "--layer",
        "walkable",
    ]);
    assert_eq!(output.status.code(), Some(2), "{}", stderr(&output));
    assert!(stderr(&output).contains("--scene"), "{}", stderr(&output));
    assert!(!out.join("walkable.png").exists());
}

#[test]
fn map_with_a_scene_writes_a_walkable_png_per_class() {
    let path = river("map-scene");
    let out = scratch("map-scene-out");
    let scene = river_scene();
    let output = run_ludion(&[
        "terrain",
        "map",
        path.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
        "--scene",
        scene.to_str().unwrap(),
        "--stride",
        "8",
        "--json",
    ]);
    assert!(output.status.success(), "{}", stderr(&output));
    let report = json(&output);
    let walkable: Vec<&Value> = report["files"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["layer"] == "walkable")
        .collect();
    assert!(!walkable.is_empty(), "{report}");
    for file in walkable {
        assert!(Path::new(file["path"].as_str().unwrap()).is_file());
        assert!(file["class"].is_string());
    }
}

#[test]
fn map_ignores_a_broken_scene_unless_walkable_is_asked_for() {
    let path = river("map-bad-scene");
    let out = scratch("map-bad-scene-out");
    let output = run_ludion(&[
        "terrain",
        "map",
        path.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
        "--scene",
        "missing.yaml",
        "--layer",
        "height",
    ]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(out.join("height.png").is_file());
    assert!(!out.join("walkable.png").exists());
}

#[test]
fn map_walkable_draws_blue_only_for_the_class_that_cannot_wade() {
    let path = river("map-classes");
    let dir = path.parent().unwrap();
    let scene = dir.join("classes.yaml");
    let class = |name: &str, water: &str| {
        format!(
            "    - name: {name}\n      radius: 0.4\n      height: 1.8\n      max_step: 0.4\n      max_slope_deg: 45.0\n{water}"
        )
    };
    let text = std::fs::read_to_string(river_scene()).unwrap()
        + "nav:\n  classes:\n"
        + &class("dry", "      max_water_depth: 0.0\n")
        + &class("wader", "");
    std::fs::write(&scene, text).unwrap();
    let out = scratch("map-classes-out");
    let output = run_ludion(&[
        "terrain",
        "map",
        path.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
        "--scene",
        scene.to_str().unwrap(),
        "--layer",
        "walkable",
        "--stride",
        "1",
        "--json",
    ]);
    assert!(output.status.success(), "{}", stderr(&output));
    let report = json(&output);
    let classes: Vec<&str> = report["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["class"].as_str().unwrap())
        .collect();
    assert_eq!(classes, ["dry", "wader"]);
    // The ford is at terrain-local (0, 60); the terrain sits at the origin.
    let [width, height] = [0, 1].map(|i| report["files"][0]["size"][i].as_u64().unwrap() as u32);
    let spacing = ludion_terrain::parse(&std::fs::read_to_string(&path).unwrap())
        .unwrap()
        .spacing;
    let col = (width - 1) / 2;
    let iz = ((60.0 + spacing * (height - 1) as f32 / 2.0) / spacing) as u32;
    let row = (height - 1) - iz;
    let pixel = |class: &str| {
        let bytes = std::fs::read(out.join(format!("walkable-{class}.png"))).unwrap();
        let (w, _, rgba) = ludion_assets::decode_png(&bytes, class).unwrap();
        let at = ((row * w + col) * 4) as usize;
        [rgba[at], rgba[at + 1], rgba[at + 2]]
    };
    assert_eq!(pixel("dry"), [40, 90, 220]);
    assert_ne!(pixel("wader"), [40, 90, 220]);
}
