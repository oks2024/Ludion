//! `ludion dump-graph` and `ludion render` on the example terrain scene.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// A copy of the example, so the bake cache lands outside the checkout.
fn scratch(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("render-terrain-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/terrain");
    for file in ["valley.yaml", "valley.terrain.yaml"] {
        std::fs::copy(example.join(file), dir.join(file)).unwrap();
    }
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

fn render(scene: &Path, out: &Path) -> Output {
    run_ludion(&[
        "render",
        "--scene",
        scene.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
        "--width",
        "320",
        "--height",
        "180",
    ])
}

fn centre_pixel(png: &Path) -> [u8; 4] {
    let bytes = std::fs::read(png).expect("the PNG was written");
    let (width, height, rgba) = ludion_assets::decode_png(&bytes, "the render").expect("decodes");
    let at = ((height / 2 * width + width / 2) * 4) as usize;
    rgba[at..at + 4].try_into().unwrap()
}

#[test]
fn dump_graph_shows_the_terrain_counters() {
    let scene = scratch("graph").join("valley.yaml");
    let output = run_ludion(&["dump-graph", "--scene", scene.to_str().unwrap()]);
    assert!(output.status.success(), "{}", stderr(&output));
    let graph: serde_json::Value = serde_json::from_slice(&output.stdout).expect("JSON");
    let pass = graph["passes"]
        .as_array()
        .expect("passes")
        .iter()
        .find(|pass| pass["name"] == "scene")
        .expect("a scene pass");
    let counters = pass["counters"].as_object().expect("counters");
    let patches: u64 = counters
        .iter()
        .filter(|(name, _)| name.starts_with("terrain_patches_l"))
        .map(|(_, count)| count.as_u64().expect("a count"))
        .sum();
    assert!(patches > 0, "{counters:?}");
    assert!(
        counters["terrain_triangles"]
            .as_u64()
            .is_some_and(|n| n > 0),
        "{counters:?}"
    );
}

#[test]
fn needs_gpu_render_draws_the_terrain() {
    let dir = scratch("render");
    let scene = dir.join("valley.yaml");
    let [first, second, without] = ["first.png", "second.png", "without.png"].map(|f| dir.join(f));
    let output = render(&scene, &first);
    if !output.status.success() {
        if ludion_core::require_gpu::skip_no_adapter(stderr(&output).contains("error[L2003]")) {
            eprintln!("SKIPPED render_draws_the_terrain: no GPU adapter");
            return;
        }
        panic!("render failed: {}", stderr(&output));
    }
    let output = render(&scene, &second);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(
        std::fs::read(&first).unwrap(),
        std::fs::read(&second).unwrap(),
        "two renders of one scene"
    );

    let text = std::fs::read_to_string(&scene).unwrap();
    let cut = text.find("  - name: valley\n").expect("the terrain entity");
    let bare = dir.join("bare.yaml");
    std::fs::write(&bare, &text[..cut]).unwrap();
    let output = render(&bare, &without);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_ne!(centre_pixel(&first), centre_pixel(&without));
}
