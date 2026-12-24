//! Integration tests for `ludion texture build | check | seeds | vendor`, driven against the built binary.
//! CPU only: no verb opens a device.
//!
//! The texgen crate pins the output bytes; these cover the CLI surface — the committed example is
//! up to date, `check` catches a touched, stray or missing file, the validators report in text and
//! `--json` and a rules file moves their bounds, and `vendor` copies without overwriting.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;

fn example() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/textures/tiles.texture.yaml")
}

fn scratch(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("texture-{name}"));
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

fn text(path: &Path) -> &str {
    path.to_str().unwrap()
}

/// Copies the example recipe into a fresh directory and builds it at 64 texels.
fn built(name: &str) -> (PathBuf, PathBuf) {
    let dir = scratch(name);
    let recipe = dir.join("tiles.texture.yaml");
    std::fs::copy(example(), &recipe).unwrap();
    let output = run_ludion(&["texture", "build", text(&recipe), "--size", "64"]);
    assert!(output.status.success(), "build failed: {}", stderr(&output));
    (recipe, dir.join("tiles"))
}

#[test]
fn the_committed_example_is_up_to_date() {
    let output = run_ludion(&["texture", "check", text(&example())]);
    assert!(output.status.success(), "{}", stderr(&output));
}

#[test]
fn a_fresh_build_checks_clean_and_each_kind_of_drift_is_l1286() {
    let (recipe, out) = built("drift");
    let check = |extra: &[&str]| {
        let mut args = vec!["texture", "check", text(&recipe)];
        args.extend_from_slice(extra);
        run_ludion(&args)
    };
    assert!(check(&[]).status.success());

    let height = out.join("height.png");
    let mut bytes = std::fs::read(&height).unwrap();
    let last = bytes.len() / 2;
    bytes[last] ^= 0xff;
    std::fs::write(&height, &bytes).unwrap();
    let output = check(&[]);
    assert!(!output.status.success());
    assert!(stderr(&output).contains("L1286") && stderr(&output).contains("height.png"));

    let (recipe, out) = built("stray");
    std::fs::write(out.join("extra.png"), b"x").unwrap();
    let output = run_ludion(&["texture", "check", text(&recipe)]);
    assert!(!output.status.success());
    assert!(stderr(&output).contains("L1286") && stderr(&output).contains("extra.png"));

    let (recipe, out) = built("never");
    std::fs::remove_file(out.join("generated.json")).unwrap();
    let output = run_ludion(&["texture", "check", text(&recipe)]);
    assert!(!output.status.success());
    assert!(stderr(&output).contains("L1286") && stderr(&output).contains("never built"));
}

#[test]
fn json_reports_steps_maps_and_validators() {
    let dir = scratch("json");
    let recipe = dir.join("tiles.texture.yaml");
    std::fs::copy(example(), &recipe).unwrap();
    let output = run_ludion(&["texture", "build", text(&recipe), "--size", "64", "--json"]);
    assert!(output.status.success());
    let report = json(&output);
    assert_eq!(report["ok"], true);
    assert_eq!(report["size"], 64);
    assert!(!report["steps"].as_array().unwrap().is_empty());
    assert!(report["maps"]["height"]["path"].is_string());
    assert_eq!(report["validators"].as_array().unwrap().len(), 9);
    assert!(report["written"].as_array().unwrap().len() >= 6);

    let output = run_ludion(&["texture", "check", text(&recipe), "--json"]);
    let report = json(&output);
    assert_eq!(report["ok"], true);
    assert_eq!(report["drift"].as_array().unwrap().len(), 0);
}

fn bench40() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/texture/bench40.texture.yaml")
}

#[test]
fn preview_without_render_writes_the_sheets() {
    let dir = scratch("preview");
    let recipe = dir.join("tiles.texture.yaml");
    std::fs::copy(example(), &recipe).unwrap();
    let output = run_ludion(&[
        "texture",
        "build",
        text(&recipe),
        "--size",
        "64",
        "--preview",
        "--no-render",
        "--json",
    ]);
    assert!(output.status.success(), "{}", stderr(&output));
    let report = json(&output);
    let feedback = &report["feedback"];
    let default_dir = dir.join(".ludion/texture/tiles");
    assert_eq!(
        feedback["dir"],
        default_dir.to_str().unwrap().replace('\\', "/")
    );
    assert!(feedback["preview"].is_null());
    assert_eq!(feedback["preview_skipped"], "--no-render");
    for file in [
        "maps.png",
        "steps.png",
        "tiling_base_color.png",
        "tiling_height.png",
    ] {
        assert!(default_dir.join(file).is_file(), "{file}");
    }
    assert!(feedback["tiling"]["height"].is_string());
    assert!(feedback["ms"]["sheets"].is_number());
    assert!(!default_dir.join("preview.png").exists());
    let output = run_ludion(&["texture", "check", text(&recipe)]);
    assert!(output.status.success(), "{}", stderr(&output));
}

#[test]
fn preview_flags_need_preview_and_out_overrides_the_folder() {
    let (recipe, _) = built("preview-flags");
    assert!(
        !run_ludion(&["texture", "build", text(&recipe), "--no-render"])
            .status
            .success()
    );
    let out = recipe.parent().unwrap().join("elsewhere");
    let output = run_ludion(&[
        "texture",
        "build",
        text(&recipe),
        "--size",
        "64",
        "--preview",
        "--no-render",
        "--preview-out",
        text(&out),
    ]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(out.join("maps.png").is_file());
}

#[test]
fn the_forty_step_fixture_builds_with_feedback() {
    let dir = scratch("bench40");
    let recipe = dir.join("bench40.texture.yaml");
    std::fs::copy(bench40(), &recipe).unwrap();
    let output = run_ludion(&[
        "texture",
        "build",
        text(&recipe),
        "--size",
        "64",
        "--preview",
        "--no-render",
        "--json",
    ]);
    assert!(output.status.success(), "{}", stderr(&output));
    let report = json(&output);
    assert!(report["steps"].as_array().unwrap().len() >= 35);
    assert!(dir.join(".ludion/texture/bench40/steps.png").is_file());
}

#[test]
fn needs_gpu_preview_renders_the_three_shapes() {
    let dir = scratch("preview-render");
    let recipe = dir.join("tiles.texture.yaml");
    std::fs::copy(example(), &recipe).unwrap();
    let output = run_ludion(&[
        "texture",
        "build",
        text(&recipe),
        "--size",
        "64",
        "--preview",
        "--json",
    ]);
    assert!(output.status.success(), "{}", stderr(&output));
    let report = json(&output);
    if report["feedback"]["preview_skipped"].is_string()
        && ludion_core::require_gpu::skip_no_adapter(true)
    {
        return;
    }
    let preview = dir.join(".ludion/texture/tiles/preview.png");
    let (w, h, rgba) = ludion_assets::decode_png(
        &std::fs::read(&preview).expect("preview.png"),
        "preview.png",
    )
    .unwrap();
    assert!(w > 0 && h > 0);
    let first = &rgba[..4];
    assert!(rgba.chunks(4).any(|p| p != first), "preview.png is uniform");
    // The sky is a vertical gradient, so each row is measured against its own left edge.
    let row = w as usize * 4;
    let differs = |p: &[u8], sky: &[u8]| p.iter().zip(sky).any(|(a, b)| a.abs_diff(*b) > 12);
    let covered = rgba
        .chunks(row)
        .map(|r| r.chunks(4).filter(|p| differs(p, &r[..4])).count())
        .sum::<usize>() as f64
        / (w * h) as f64;
    assert!(covered >= 0.3, "the shapes cover {covered:.2} of the frame");
}

#[test]
fn rules_move_bounds_and_levels_and_unknown_names_are_l1289() {
    let (recipe, _) = built("rules");
    let dir = recipe.parent().unwrap();
    let strict = dir.join("strict.toml");
    std::fs::write(&strict, "seam_height = { max = 0.0, level = \"error\" }\n").unwrap();
    let output = run_ludion(&["texture", "check", text(&recipe), "--rules", text(&strict)]);
    assert!(!output.status.success());
    assert!(stderr(&output).contains("L1288"), "{}", stderr(&output));

    let relaxed = dir.join("relaxed.toml");
    std::fs::write(
        &relaxed,
        "seam_height = { max = 0.0, level = \"error\" }\n\
         [textures.\"tiles.texture.yaml\"]\n\
         seam_height = { max = 100.0 }\n",
    )
    .unwrap();
    let output = run_ludion(&["texture", "check", text(&recipe), "--rules", text(&relaxed)]);
    assert!(output.status.success(), "{}", stderr(&output));

    let warn = dir.join("warn.toml");
    std::fs::write(&warn, "seam_height = { max = 0.0 }\n").unwrap();
    let output = run_ludion(&["texture", "check", text(&recipe), "--rules", text(&warn)]);
    assert!(output.status.success());
    assert!(stderr(&output).contains("L1287"));

    let unknown = dir.join("unknown.toml");
    std::fs::write(&unknown, "seam_heigth = { max = 1.0 }\n").unwrap();
    let output = run_ludion(&["texture", "check", text(&recipe), "--rules", text(&unknown)]);
    assert!(!output.status.success());
    assert!(stderr(&output).contains("L1289") && stderr(&output).contains("seam_height"));
}

#[test]
fn vendor_writes_the_embedded_recipe_and_refuses_a_second_run() {
    let dir = scratch("vendor");
    let dest = dir.join("cobbles.texture.yaml");
    let output = run_ludion(&["texture", "vendor", "std:cobbles", text(&dest)]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(
        std::fs::read_to_string(&dest).unwrap(),
        ludion_texgen::stdlib::get("cobbles").unwrap()
    );
    std::fs::write(&dest, "mine\n").unwrap();
    let again = run_ludion(&["texture", "vendor", "cobbles", text(&dest)]);
    assert!(!again.status.success());
    assert!(
        stderr(&again).contains("already exists"),
        "{}",
        stderr(&again)
    );
    assert_eq!(std::fs::read_to_string(&dest).unwrap(), "mine\n");

    let output = run_ludion(&["texture", "vendor", "std:cobles", text(&dir.join("x.yaml"))]);
    assert!(!output.status.success());
    assert!(stderr(&output).contains("L1285") && stderr(&output).contains("std:cobbles"));
}

#[test]
fn check_scene_points_a_texture_recipe_at_texture_check() {
    let output = run_ludion(&["check-scene", text(&example()), "--json"]);
    assert!(!output.status.success());
    let report = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(report.contains("L0031"), "{report}");
    assert!(report.contains("ludion texture check"), "{report}");
}

#[test]
fn seeds_report_is_deterministic_and_build_seed_takes_the_same_path() {
    let recipe = example();
    let args = [
        "texture",
        "seeds",
        recipe.to_str().unwrap(),
        "--seeds",
        "0..4",
        "--size",
        "64",
        "--json",
    ];
    let (first, second) = (run_ludion(&args), run_ludion(&args));
    assert!(first.status.success(), "{}", stderr(&first));
    assert_eq!(first.stdout, second.stdout);
    let report = json(&first);
    let entries = report["seeds"].as_array().unwrap();
    let order: Vec<u64> = entries
        .iter()
        .map(|e| e["seed"].as_u64().unwrap())
        .collect();
    assert_eq!(order, [0, 1, 2, 3]);
    assert_eq!(report["recipe_seed"], 5);
    let first_clean = entries
        .iter()
        .find(|e| e["clean"] == true)
        .map(|e| e["seed"].clone());
    assert_eq!(report["first_clean"], first_clean.unwrap_or(Value::Null));

    let out = scratch("seed-build");
    let build = run_ludion(&[
        "texture",
        "build",
        example().to_str().unwrap(),
        "--seed",
        "2",
        "--size",
        "64",
        "--out",
        out.to_str().unwrap(),
        "--json",
    ]);
    let built = json(&build);
    assert_eq!(built["seed"], 2);
    assert_eq!(built["validators"], entries[2]["validators"]);
}

#[test]
fn seed_override_refuses_the_committed_folder() {
    let dir = scratch("seed-committed");
    let recipe = dir.join("t.texture.yaml");
    std::fs::copy(example(), &recipe).unwrap();
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    let committed = dir.join("t");
    for out in [
        committed.clone(),
        dir.join("sub").join("..").join("t"),
        dir.join("missing").join("..").join("t"),
    ] {
        let output = run_ludion(&[
            "texture",
            "build",
            recipe.to_str().unwrap(),
            "--seed",
            "2",
            "--size",
            "64",
            "--out",
            out.to_str().unwrap(),
        ]);
        assert!(!output.status.success(), "{}", out.display());
        let text = stderr(&output);
        assert!(
            text.contains("committed set") && text.contains("--out"),
            "{text}"
        );
    }
    assert!(!committed.exists(), "nothing may be written");
}

#[test]
fn seed_override_needs_out_and_bad_seed_lists_name_the_forms() {
    let recipe = example();
    let recipe = recipe.to_str().unwrap();
    let no_out = run_ludion(&["texture", "build", recipe, "--seed", "1"]);
    assert!(!no_out.status.success());
    assert!(stderr(&no_out).contains("--out"), "{}", stderr(&no_out));
    for bad in ["5..5", "a,b", "1,1"] {
        let output = run_ludion(&["texture", "seeds", recipe, "--seeds", bad]);
        assert!(!output.status.success(), "{bad}");
        assert!(
            stderr(&output).contains("A..B"),
            "{bad}: {}",
            stderr(&output)
        );
    }
}

#[test]
fn seeds_with_no_clean_seed_warn_l1287_and_exit_zero() {
    let dir = scratch("seeds-rules");
    let rules = dir.join("rules.toml");
    std::fs::write(&rules, "seam_height = { max = 0.0 }\n").unwrap();
    let output = run_ludion(&[
        "texture",
        "seeds",
        example().to_str().unwrap(),
        "--seeds",
        "0..3",
        "--size",
        "64",
        "--rules",
        rules.to_str().unwrap(),
        "--json",
    ]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stderr(&output).contains("L1287"), "{}", stderr(&output));
    let report = json(&output);
    assert_eq!(report["first_clean"], Value::Null);
    assert!(
        report["seeds"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["clean"] == false)
    );
}

// --- what `build` may write over ----------------------------------------------------------------

const MAPS: [&str; 5] = [
    "base_color.png",
    "metallic_roughness.png",
    "normal.png",
    "occlusion.png",
    "height.png",
];

/// A two-valued recipe small enough to rebuild many times; `level` tells two recipes apart.
fn flat_recipe(level: &str, emissive: bool) -> String {
    let glow = if emissive { "  emissive: tone\n" } else { "" };
    format!(
        "format: 1\nkind: texture\nsteps:\n  tone:\n    op: constant\n    value: {level}\n\
         outputs:\n  base_color: tone\n  roughness: tone\n  height: tone\n{glow}"
    )
}

/// Every file under `dir` with its bytes.
fn snapshot(dir: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    let mut files = std::collections::BTreeMap::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files.extend(snapshot(&path));
        } else {
            let bytes = std::fs::read(&path).unwrap_or_default();
            files.insert(path, bytes);
        }
    }
    files
}

fn build_at(recipe: &Path, size: &str) -> Output {
    run_ludion(&["texture", "build", text(recipe), "--size", size])
}

fn assert_builds(recipe: &Path) {
    let output = build_at(recipe, "16");
    assert!(output.status.success(), "{}", stderr(&output));
    let check = run_ludion(&["texture", "check", text(recipe)]);
    assert!(check.status.success(), "{}", stderr(&check));
}

/// The build fails with `code`, names `file`, and every byte under `dir` is as before.
fn assert_refused(dir: &Path, recipe: &Path, code: &str, file: &str) {
    let before = snapshot(dir);
    let output = build_at(recipe, "16");
    let message = stderr(&output);
    assert!(!output.status.success(), "built: {message}");
    assert!(
        message.contains(code) && message.contains(file),
        "{message}"
    );
    assert_eq!(snapshot(dir), before, "something was written");
}

/// A scratch folder holding `t.texture.yaml`, with its default output folder not yet made.
fn flat(name: &str, emissive: bool) -> (PathBuf, PathBuf, PathBuf) {
    let dir = scratch(name);
    let recipe = dir.join("t.texture.yaml");
    std::fs::write(&recipe, flat_recipe("0.5", emissive)).unwrap();
    let out = dir.join("t");
    (dir, recipe, out)
}

#[test]
fn hand_made_maps_are_not_built_over() {
    let (dir, recipe, out) = flat("hand-made", false);
    std::fs::create_dir_all(&out).unwrap();
    std::fs::write(out.join("normal.png"), "mine").unwrap();
    assert_refused(&dir, &recipe, "L0030", "normal.png");

    let (dir, recipe, out) = flat("hand-made-emissive", false);
    std::fs::create_dir_all(&out).unwrap();
    std::fs::write(out.join("emissive.png"), "mine").unwrap();
    assert_refused(&dir, &recipe, "L0030", "emissive.png");

    // Beside a set of our own that never had one.
    let (dir, recipe, out) = flat("emissive-beside", false);
    assert_builds(&recipe);
    std::fs::write(out.join("emissive.png"), "mine").unwrap();
    assert_refused(&dir, &recipe, "L0030", "emissive.png");
    std::fs::write(&recipe, flat_recipe("0.5", true)).unwrap();
    assert_refused(&dir, &recipe, "L0030", "emissive.png");
}

#[test]
fn another_recipes_folder_is_refused() {
    let (dir, recipe, _) = flat("other-recipe", false);
    assert_builds(&recipe);
    let other = dir.join("u.texture.yaml");
    std::fs::write(&other, flat_recipe("0.25", false)).unwrap();
    let before = snapshot(&dir);
    let output = run_ludion(&[
        "texture",
        "build",
        text(&other),
        "--size",
        "16",
        "--out",
        text(&dir.join("t")),
    ]);
    let message = stderr(&output);
    assert!(!output.status.success(), "built: {message}");
    assert!(
        message.contains("L0030") && message.contains("generated.json"),
        "{message}"
    );
    assert_eq!(snapshot(&dir), before);

    // A sidecar that names no recipe says nothing about whose maps these are.
    std::fs::write(dir.join("t/generated.json"), "{}\n").unwrap();
    assert_refused(&dir, &recipe, "L0030", "generated.json");
}

#[test]
fn a_recipe_is_never_built_onto_a_file_it_reads() {
    let (dir, recipe, out) = flat("reads-target", false);
    assert_builds(&recipe);
    std::fs::write(
        &recipe,
        "format: 1\nkind: texture\nsteps:\n  src:\n    op: image\n    path: t/height.png\n\
         outputs:\n  base_color: src\n  roughness: src\n  height: src\n",
    )
    .unwrap();
    assert_refused(&dir, &recipe, "L1038", "height.png");

    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::write(
        dir.join("sub/s.texture.yaml"),
        "format: 1\nkind: texture\nsteps:\n  src:\n    op: image\n    path: ../t/height.png\n\
         outputs:\n  base_color: src\n  roughness: src\n  height: src\n",
    )
    .unwrap();
    std::fs::write(
        &recipe,
        "format: 1\nkind: texture\nsteps:\n  src:\n    op: recipe\n    path: sub/s.texture.yaml\n    \
         output: src\noutputs:\n  base_color: src\n  roughness: src\n  height: src\n",
    )
    .unwrap();
    assert_refused(&dir, &recipe, "L1038", "height.png");

    // `emissive.png` counts even when this recipe makes none.
    std::fs::copy(out.join("height.png"), out.join("emissive.png")).unwrap();
    std::fs::write(
        &recipe,
        "format: 1\nkind: texture\nsteps:\n  src:\n    op: image\n    path: t/emissive.png\n\
         outputs:\n  base_color: src\n  roughness: src\n  height: src\n",
    )
    .unwrap();
    assert_refused(&dir, &recipe, "L1038", "emissive.png");
}

#[test]
fn our_own_set_rebuilds() {
    let (_, recipe, out) = flat("rebuild", true);
    assert_builds(&recipe);
    assert_builds(&recipe);
    std::fs::write(out.join("normal.png"), "painted over").unwrap();
    assert_builds(&recipe);
    std::fs::write(&recipe, flat_recipe("0.25", true)).unwrap();
    assert_builds(&recipe);
    let output = build_at(&recipe, "32");
    assert!(output.status.success(), "{}", stderr(&output));

    std::fs::write(&recipe, flat_recipe("0.25", false)).unwrap();
    assert_builds(&recipe);
    assert!(
        !out.join("emissive.png").exists(),
        "the stale emissive stays"
    );
}

#[test]
fn an_interrupted_build_is_finished_by_the_next() {
    // Killed after the sidecar: it lists maps that are old or missing.
    let (_, recipe, out) = flat("killed-after-sidecar", true);
    assert_builds(&recipe);
    for name in MAPS {
        std::fs::remove_file(out.join(name)).unwrap();
    }
    assert_builds(&recipe);

    // Killed after the stale emissive went: the old sidecar still lists it.
    let (_, recipe, out) = flat("killed-after-removal", true);
    assert_builds(&recipe);
    std::fs::remove_file(out.join("emissive.png")).unwrap();
    std::fs::write(&recipe, flat_recipe("0.5", false)).unwrap();
    assert_builds(&recipe);

    // No sidecar, and only maps holding the bytes this build writes.
    let (_, recipe, out) = flat("no-sidecar", false);
    assert_builds(&recipe);
    std::fs::remove_file(out.join("generated.json")).unwrap();
    std::fs::remove_file(out.join("normal.png")).unwrap();
    assert_builds(&recipe);
}

#[test]
fn a_conflicted_sidecar_still_names_its_recipe() {
    let (dir, recipe, out) = flat("conflicted", false);
    assert_builds(&recipe);
    let conflicted = "{\n  \"recipe\": \"../t.texture.yaml\",\n<<<<<<< ours\n  \"size\": 16,\n\
                      =======\n  \"size\": 32,\n>>>>>>> theirs\n}\n";
    std::fs::write(out.join("generated.json"), conflicted).unwrap();
    std::fs::write(out.join("normal.png"), "the other side").unwrap();
    assert_builds(&recipe);

    // It lists no `emissive.png`, so the one standing there is not ours to remove.
    std::fs::write(out.join("generated.json"), conflicted).unwrap();
    std::fs::write(out.join("emissive.png"), "mine").unwrap();
    assert_refused(&dir, &recipe, "L0030", "emissive.png");
}

#[test]
fn what_cannot_be_read_at_a_target_is_refused() {
    let (dir, recipe, out) = flat("folder-sidecar", false);
    std::fs::create_dir_all(out.join("generated.json")).unwrap();
    assert_refused(&dir, &recipe, "L1038", "generated.json");

    let (dir, recipe, out) = flat("folder-map", false);
    assert_builds(&recipe);
    std::fs::remove_file(out.join("height.png")).unwrap();
    std::fs::create_dir_all(out.join("height.png")).unwrap();
    std::fs::write(out.join("normal.png"), "old").unwrap();
    assert_refused(&dir, &recipe, "L1038", "height.png");
}

#[cfg(unix)]
#[test]
fn a_link_at_a_target_is_not_written_through() {
    let (dir, recipe, out) = flat("link-out", false);
    std::fs::create_dir_all(&out).unwrap();
    std::fs::write(dir.join("elsewhere.png"), "theirs").unwrap();
    std::os::unix::fs::symlink(dir.join("elsewhere.png"), out.join("normal.png")).unwrap();
    assert_refused(&dir, &recipe, "L0030", "normal.png");

    std::fs::remove_file(out.join("normal.png")).unwrap();
    std::os::unix::fs::symlink(dir.join("gone"), out.join("normal.png")).unwrap();
    assert_refused(&dir, &recipe, "L1038", "normal.png");
}

// --- what a preview may write over --------------------------------------------------------------

fn preview_at(recipe: &Path, dir: &Path, extra: &[&str]) -> Output {
    let mut args = vec![
        "texture",
        "build",
        text(recipe),
        "--size",
        "16",
        "--preview",
        "--preview-out",
        text(dir),
    ];
    args.extend_from_slice(extra);
    run_ludion(&args)
}

fn assert_previews(recipe: &Path, dir: &Path) {
    let output = preview_at(recipe, dir, &["--no-render"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(dir.join("maps.png").is_file());
}

/// The preview fails with `code`, names `file`, and neither it nor the map set wrote a byte.
fn assert_preview_refused(
    root: &Path,
    recipe: &Path,
    dir: &Path,
    extra: &[&str],
    code: &str,
    file: &str,
) {
    let before = snapshot(root);
    let output = preview_at(recipe, dir, extra);
    let message = stderr(&output);
    assert!(!output.status.success(), "built: {message}");
    assert!(
        message.contains(code) && message.contains(file),
        "{message}"
    );
    assert_eq!(snapshot(root), before, "something was written");
}

fn hand_file(path: &Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, "mine").unwrap();
}

#[test]
fn a_preview_is_not_written_onto_a_file_the_recipe_reads() {
    let (root, recipe, _) = flat("preview-input", false);
    assert_builds(&recipe);
    let art = root.join("art");
    std::fs::create_dir_all(&art).unwrap();
    std::fs::copy(root.join("t/height.png"), art.join("maps.png")).unwrap();
    std::fs::remove_dir_all(root.join("t")).unwrap();
    std::fs::write(
        &recipe,
        "format: 1\nkind: texture\nsteps:\n  src:\n    op: image\n    path: art/maps.png\n\
         outputs:\n  base_color: src\n  roughness: src\n  height: src\n",
    )
    .unwrap();
    assert_preview_refused(&root, &recipe, &art, &["--no-render"], "L1038", "maps.png");
}

#[test]
fn a_preview_does_not_replace_hand_made_files() {
    let (root, recipe, _) = flat("preview-hand-sheet", false);
    let art = root.join("art");
    hand_file(&art.join("maps.png"));
    assert_preview_refused(&root, &recipe, &art, &["--no-render"], "L0030", "maps.png");

    let (root, recipe, _) = flat("preview-hand-map", false);
    let art = root.join("art");
    hand_file(&art.join("normal.png"));
    assert_preview_refused(&root, &recipe, &art, &[], "L0030", "normal.png");

    // Beside a preview of our own, a file it never listed.
    let (root, recipe, _) = flat("preview-hand-beside", false);
    let art = root.join("art");
    assert_previews(&recipe, &art);
    hand_file(&art.join("preview.png"));
    assert_preview_refused(&root, &recipe, &art, &[], "L0030", "preview.png");
}

#[test]
fn another_recipes_map_set_is_not_a_preview_folder() {
    let (root, recipe, _) = flat("preview-other-set", false);
    assert_builds(&recipe);
    let other = root.join("u.texture.yaml");
    std::fs::write(&other, flat_recipe("0.25", false)).unwrap();
    let set = root.join("t");
    assert_preview_refused(&root, &other, &set, &[], "L0030", "generated.json");
    assert_preview_refused(
        &root,
        &other,
        &set,
        &["--no-render"],
        "L0030",
        "generated.json",
    );
}

#[test]
fn a_preview_folder_is_reused_by_any_recipe() {
    let (root, recipe, _) = flat("preview-reuse", false);
    let art = root.join("art");
    assert_previews(&recipe, &art);
    assert_previews(&recipe, &art);
    let other = root.join("u.texture.yaml");
    std::fs::write(&other, flat_recipe("0.25", true)).unwrap();
    assert_previews(&other, &art);
    assert_previews(&recipe, &art);

    // Killed after the marker: it lists files that are missing.
    for name in ["maps.png", "steps.png", "tiling_height.png"] {
        std::fs::remove_file(art.join(name)).unwrap();
    }
    assert_previews(&recipe, &art);
}

#[test]
fn needs_gpu_a_rendered_preview_runs_twice_into_one_folder() {
    let (root, recipe, _) = flat("preview-rendered", true);
    let art = root.join("art");
    for _ in 0..2 {
        let output = preview_at(&recipe, &art, &[]);
        assert!(output.status.success(), "{}", stderr(&output));
    }
    let output = preview_at(&recipe, &art, &["--no-render"]);
    assert!(output.status.success(), "{}", stderr(&output));
}

#[test]
fn needs_gpu_the_output_folder_can_hold_the_preview() {
    let (root, recipe, out) = flat("preview-in-out", false);
    let spelled = root.join(".").join("x").join("..").join("t");
    for extra in [&["--no-render"][..], &["--no-render"], &[]] {
        let output = preview_at(&recipe, &spelled, extra);
        assert!(output.status.success(), "{}", stderr(&output));
    }
    assert!(out.join("maps.png").is_file() && out.join("generated.json").is_file());
    assert!(!root.join("x").exists());

    let (root, recipe, out) = flat("preview-in-out-hand", false);
    hand_file(&out.join("maps.png"));
    let spelled = root.join("x").join("..").join("t");
    assert_preview_refused(
        &root,
        &recipe,
        &spelled,
        &["--no-render"],
        "L0030",
        "maps.png",
    );
}

#[test]
fn a_missing_folder_followed_by_dots_hides_nothing() {
    let (root, recipe, _) = flat("preview-dots", false);
    hand_file(&root.join("art/maps.png"));
    let spelled = root.join("x").join("..").join("art");
    assert_preview_refused(
        &root,
        &recipe,
        &spelled,
        &["--no-render"],
        "L0030",
        "maps.png",
    );

    let (root, recipe, out) = flat("out-dots", false);
    hand_file(&out.join("normal.png"));
    let spelled = root.join("x").join("..").join("t");
    let before = snapshot(&root);
    let output = run_ludion(&[
        "texture",
        "build",
        text(&recipe),
        "--size",
        "16",
        "--out",
        text(&spelled),
    ]);
    assert!(!output.status.success() && stderr(&output).contains("L0030"));
    assert_eq!(snapshot(&root), before);
}

#[test]
fn needs_gpu_the_default_preview_folder_needs_no_marker() {
    let (root, recipe, _) = flat("preview-default", false);
    let default = root.join(".ludion/texture/t");
    hand_file(&default.join("maps.png"));
    hand_file(&default.join("normal.png"));
    let build = |extra: &[&str]| {
        let mut args = vec![
            "texture",
            "build",
            text(&recipe),
            "--size",
            "16",
            "--preview",
        ];
        args.extend_from_slice(extra);
        run_ludion(&args)
    };
    for extra in [&["--no-render"][..], &[]] {
        let output = build(extra);
        assert!(output.status.success(), "{}", stderr(&output));
    }
    // Named explicitly, it is still the tool's folder.
    assert_previews(&recipe, &default);
}

#[test]
fn a_broken_marker_or_an_unreadable_target_is_refused() {
    let (root, recipe, _) = flat("preview-conflicted", false);
    let art = root.join("art");
    assert_previews(&recipe, &art);
    std::fs::write(
        art.join(".ludion-preview.json"),
        "<<<<<<< ours\n{}\n=======\n>>>>>>> theirs\n",
    )
    .unwrap();
    assert_preview_refused(
        &root,
        &recipe,
        &art,
        &["--no-render"],
        "L0030",
        ".ludion-preview.json",
    );

    let (root, recipe, _) = flat("preview-folder-target", false);
    let art = root.join("art");
    std::fs::create_dir_all(art.join("steps.png")).unwrap();
    assert_preview_refused(&root, &recipe, &art, &["--no-render"], "L1038", "steps.png");

    let (root, recipe, _) = flat("preview-file-as-folder", false);
    let art = root.join("art");
    hand_file(&art);
    assert_preview_refused(&root, &recipe, &art, &["--no-render"], "L1038", "art");
}

fn listed(dir: &Path) -> Vec<String> {
    let list = std::fs::read(dir.join(".ludion-preview.json")).unwrap();
    serde_json::from_slice::<Value>(&list).unwrap()["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|name| name.as_str().unwrap().to_string())
        .collect()
}

#[test]
fn a_listed_file_that_is_gone_no_longer_claims_its_name() {
    let (root, recipe, _) = flat("preview-gone", false);
    let art = root.join("art");
    assert_previews(&recipe, &art);
    let mut files = listed(&art);
    assert!(!files.iter().any(|name| name == "preview.png"), "{files:?}");
    // As after a render whose picture was since deleted.
    files.push("preview.png".to_string());
    let list = serde_json::json!({
        "generated_by": "ludion texture build --preview",
        "files": files,
    });
    std::fs::write(art.join(".ludion-preview.json"), list.to_string()).unwrap();

    assert_previews(&recipe, &art);
    assert!(!listed(&art).iter().any(|name| name == "preview.png"));
    hand_file(&art.join("preview.png"));
    assert_preview_refused(&root, &recipe, &art, &[], "L0030", "preview.png");
}

#[test]
fn a_folder_without_a_list_is_refused_once_naming_what_is_in_the_way() {
    let (root, recipe, _) = flat("preview-old-folder", false);
    let art = root.join("art");
    for name in [
        "maps.png",
        "steps.png",
        "tiling_base_color.png",
        "tiling_height.png",
        "preview.yaml",
    ] {
        hand_file(&art.join(name));
    }
    let before = snapshot(&root);
    let output = preview_at(&recipe, &art, &[]);
    let message = stderr(&output);
    assert!(!output.status.success(), "{message}");
    assert_eq!(message.matches("L0030").count(), 1, "{message}");
    for part in [
        ludion_core::paths::slash(&art).as_str(),
        "maps.png",
        "steps.png",
        "tiling_base_color.png",
        "and 2 more",
        "no preview list",
        "older versions kept none",
        "--preview-out",
    ] {
        assert!(message.contains(part), "no `{part}`: {message}");
    }
    assert!(!message.contains("no preview made"), "{message}");
    assert_eq!(snapshot(&root), before);
}
