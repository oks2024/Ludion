//! `Mesh.blend`: blended instances reach `RenderScene::blended`, never `meshes`; assemblies share one
//! group; a blended mesh casts no shadow; a `Viewmodel` mesh stays opaque with `L2360`; a `Static`
//! blended entity takes the dynamic path with `L1341`; a world without `blend` is unchanged. None of
//! it needs a GPU.

use std::path::Path;

use ludion_core::codes::code;
use ludion_core::diagnostics::DiagnosticCode;
use ludion_engine::{BlendDepth, Diagnostics, Engine, Mesh, MeshBlend};
use ludion_renderer::{BlendMode, RenderScene};

fn engine_for(text: &str) -> Engine {
    let mut engine = Engine::builder().build().expect("the game builds");
    engine.load_inline_scene(text).expect("the scene loads");
    engine
}

fn gallery_engine(text: &str) -> Engine {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/gallery");
    let mut engine = Engine::with_project_root(&root);
    engine.load_inline_scene(text).expect("the scene loads");
    engine
}

fn extract(engine: &mut Engine) -> RenderScene {
    engine.advance_live();
    engine.extract_present_scene().expect("extracts").0
}

fn reported(engine: &Engine, code: DiagnosticCode) -> usize {
    engine
        .world()
        .resource::<Diagnostics>()
        .map_or(0, |d| d.reported(code).count())
}

fn document(entities: &str) -> String {
    format!("format: 1\nseed: 3\nentities:\n{entities}")
}

fn cube(name: &str, extra: &str) -> String {
    format!(
        "  - name: {name}\n    components:\n      Transform: {{}}\n      Mesh:\n        shape: cube\n{extra}"
    )
}

#[test]
fn a_blended_mesh_is_in_the_side_list_and_not_in_meshes() {
    let mut engine = engine_for(&document(&format!(
        "{}{}{}",
        cube("solid", ""),
        cube("glass", "        blend: alpha\n"),
        cube("glow", "        blend: additive\n"),
    )));
    let scene = extract(&mut engine);
    assert_eq!(scene.meshes.len(), 1);
    assert_eq!(scene.blended.len(), 2);
    assert_eq!(scene.blended[0].mode, BlendMode::Alpha);
    assert_eq!(scene.blended[1].mode, BlendMode::Additive);
    assert_eq!(
        (scene.blended[0].group, scene.blended[1].group),
        (0, 1),
        "one group per entity, in extract order"
    );
}

#[test]
fn a_blended_mesh_never_casts_a_shadow() {
    let mut engine = engine_for(&document(&cube("glass", "        blend: alpha\n")));
    let scene = extract(&mut engine);
    assert_eq!(scene.blended.len(), 1);
    assert!(!scene.blended[0].instance.cast_shadows);
}

#[test]
fn every_part_of_a_blended_assembly_shares_a_group() {
    let text = document(
        "  - name: figure\n    components:\n      Transform: {}\n      Mesh:\n        shape:\n          assembly: voxels/figure.assembly.yaml\n        blend: alpha\n",
    ) + &cube("other", "        blend: alpha\n");
    let mut engine = gallery_engine(&text);
    let scene = extract(&mut engine);
    assert!(scene.meshes.is_empty(), "no part is opaque");
    assert!(scene.blended.len() > 2, "the assembly places several parts");
    let last = scene.blended.len() - 1;
    assert!(
        scene.blended[..last].iter().all(|b| b.group == 0),
        "the parts share group 0"
    );
    assert_eq!(scene.blended[last].group, 1);
}

#[test]
fn a_viewmodel_mesh_stays_opaque_and_warns_once() {
    let rig = "  - name: cam
    components:
      Transform: {}
      Camera: {}
      CameraRig:
        target:
          index: 1
          generation: 0
        rig:
          mode:
            first_person: {}
  - name: hero
    components:
      Transform: {}
  - name: gun
    presentation: true
    components:
      Parent:
        index: 0
        generation: 0
      Transform: {}
      Mesh:
        shape: cube
        blend: alpha
      Viewmodel: {}
";
    let mut engine = engine_for(&document(rig));
    let scene = extract(&mut engine);
    assert!(scene.blended.is_empty());
    assert!(scene.meshes.iter().any(|m| m.viewmodel));
    assert_eq!(reported(&engine, code::MESH_BLEND_ON_VIEWMODEL), 1);
    let _ = extract(&mut engine);
    assert_eq!(reported(&engine, code::MESH_BLEND_ON_VIEWMODEL), 1);
}

#[test]
fn a_static_blended_mesh_reports_l1341_and_draws_blended() {
    let mut engine = engine_for(&document(&cube(
        "glass",
        "        blend: alpha\n      Static: {}\n",
    )));
    let scene = extract(&mut engine);
    assert_eq!(scene.blended.len(), 1);
    assert!(scene.meshes.is_empty());
    assert_eq!(reported(&engine, code::STATIC_INELIGIBLE), 1);
}

const TRIANGLE: &str = "format: 1\nkind: mesh\npositions:\n  - 0.0\n  - 0.0\n  - 0.0\n  - 1.0\n  - 0.0\n  - 0.0\n  - 0.0\n  - 1.0\n  - 0.0\nindices:\n  - 0\n  - 1\n  - 2\n";

/// A scratch project holding an opaque and a blend document of one triangle.
fn glass_project(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("ludion-blend-doc-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("meshes")).unwrap();
    std::fs::write(dir.join("meshes/opaque.mesh.yaml"), TRIANGLE).unwrap();
    std::fs::write(
        dir.join("meshes/glass.mesh.yaml"),
        format!("{TRIANGLE}alpha_mode: blend\n"),
    )
    .unwrap();
    dir
}

fn asset(name: &str, rel: &str, extra: &str) -> String {
    format!(
        "  - name: {name}\n    components:\n      Transform: {{}}\n      Mesh:\n        shape:\n          asset: meshes/{rel}.mesh.yaml\n{extra}"
    )
}

fn project_engine(dir: &Path, text: &str) -> Engine {
    let mut engine = Engine::with_project_root(dir);
    engine.load_inline_scene(text).expect("the scene loads");
    engine
}

#[test]
fn a_blend_document_draws_blended_without_a_mesh_blend() {
    let dir = glass_project("alpha");
    let mut engine = project_engine(
        &dir,
        &document(&format!(
            "{}{}",
            asset("solid", "opaque", ""),
            asset("glass", "glass", "")
        )),
    );
    let scene = extract(&mut engine);
    assert_eq!(scene.meshes.len(), 1, "the opaque document is the control");
    assert_eq!(scene.blended.len(), 1);
    assert_eq!(scene.blended[0].mode, BlendMode::Alpha);
    assert!(!scene.blended[0].instance.cast_shadows);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn mesh_blend_overrides_the_document() {
    let dir = glass_project("additive");
    let mut engine = project_engine(
        &dir,
        &document(&asset("glow", "glass", "        blend: additive\n")),
    );
    let scene = extract(&mut engine);
    assert!(scene.meshes.is_empty());
    assert_eq!(scene.blended.len(), 1);
    assert_eq!(scene.blended[0].mode, BlendMode::Additive);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_viewmodel_with_a_blend_document_stays_opaque_and_warns_once() {
    let dir = glass_project("viewmodel");
    let rig = "  - name: cam
    components:
      Transform: {}
      Camera: {}
      CameraRig:
        target:
          index: 1
          generation: 0
        rig:
          mode:
            first_person: {}
  - name: hero
    components:
      Transform: {}
  - name: gun
    presentation: true
    components:
      Parent:
        index: 0
        generation: 0
      Transform: {}
      Mesh:
        shape:
          asset: meshes/glass.mesh.yaml
      Viewmodel: {}
";
    let mut engine = project_engine(&dir, &document(rig));
    let scene = extract(&mut engine);
    assert!(scene.blended.is_empty());
    assert!(scene.meshes.iter().any(|m| m.viewmodel));
    assert_eq!(reported(&engine, code::MESH_BLEND_ON_VIEWMODEL), 1);
    let _ = extract(&mut engine);
    assert_eq!(reported(&engine, code::MESH_BLEND_ON_VIEWMODEL), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_static_entity_with_a_blend_document_reports_l1341_and_draws_blended() {
    let dir = glass_project("static");
    let mut engine = project_engine(
        &dir,
        &document(&asset("glass", "glass", "      Static: {}\n")),
    );
    let scene = extract(&mut engine);
    assert_eq!(scene.blended.len(), 1);
    assert!(scene.meshes.is_empty());
    assert_eq!(reported(&engine, code::STATIC_INELIGIBLE), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_lod_chain_that_disagrees_on_alpha_mode_is_the_level_mismatch() {
    let dir = glass_project("lods");
    std::fs::write(
        dir.join("meshes/chain.mesh.yaml"),
        format!("{TRIANGLE}alpha_mode: blend\nlods:\n  - mesh: opaque.mesh.yaml\n    screen_size: 0.25\n"),
    )
    .unwrap();
    let mut engine = project_engine(&dir, &document(&asset("chain", "chain", "")));
    let error = engine
        .extract_present_scene()
        .expect_err("the level disagrees with the base");
    assert!(
        error.code == code::MESH_LOD_LEVEL_MISMATCH && error.message.contains("alpha_mode"),
        "{error:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_world_without_blend_has_an_empty_side_list() {
    let mut engine = engine_for(&document(&cube("a", "")));
    let scene = extract(&mut engine);
    assert_eq!(scene.meshes.len(), 1);
    assert!(scene.blended.is_empty());
}

#[test]
fn the_canonical_form_omits_an_absent_blend_and_round_trips_a_set_one() {
    let plain = serde_json::to_value(Mesh::default()).unwrap();
    assert!(plain.get("blend").is_none());
    let glass = Mesh {
        blend: Some(MeshBlend::Additive),
        ..Mesh::default()
    };
    let value = serde_json::to_value(&glass).unwrap();
    assert_eq!(value["blend"], "additive");
    let back: Mesh = serde_json::from_value(value).unwrap();
    assert_eq!(back.blend, Some(MeshBlend::Additive));
}

#[test]
fn lit_false_reaches_the_blended_mesh_and_lit_defaults_true() {
    let mut engine = engine_for(&document(&format!(
        "{}{}",
        cube("hologram", "        blend: additive\n        lit: false\n"),
        cube("glass", "        blend: alpha\n"),
    )));
    let scene = extract(&mut engine);
    assert_eq!(scene.blended.len(), 2);
    assert!(!scene.blended[0].lit);
    assert!(scene.blended[1].lit);
    assert_eq!(reported(&engine, code::MESH_LIT_ON_OPAQUE), 0);
}

#[test]
fn lit_false_without_blend_warns_once_and_draws_opaque() {
    let mut engine = engine_for(&document(&cube("solid", "        lit: false\n")));
    let scene = extract(&mut engine);
    assert_eq!(scene.meshes.len(), 1);
    assert!(scene.blended.is_empty());
    assert_eq!(reported(&engine, code::MESH_LIT_ON_OPAQUE), 1);
    let _ = extract(&mut engine);
    assert_eq!(reported(&engine, code::MESH_LIT_ON_OPAQUE), 1);
}

#[test]
fn an_absent_lit_round_trips_with_no_lit_key() {
    let plain = serde_json::to_value(Mesh::default()).unwrap();
    assert!(plain.get("lit").is_none());
    let unlit = Mesh {
        lit: false,
        ..Mesh::default()
    };
    let value = serde_json::to_value(&unlit).unwrap();
    assert_eq!(value["lit"], false);
    let back: Mesh = serde_json::from_value(value).unwrap();
    assert!(!back.lit);
    let absent: Mesh = serde_json::from_value(serde_json::json!({ "shape": "cube" })).unwrap();
    assert!(absent.lit);
}

#[test]
fn blend_depth_nearest_reaches_every_part_of_a_blended_assembly() {
    let text = document(
        "  - name: figure\n    components:\n      Transform: {}\n      Mesh:\n        shape:\n          assembly: voxels/figure.assembly.yaml\n        blend: alpha\n        blend_depth: nearest\n",
    ) + &cube("plain", "        blend: alpha\n");
    let mut engine = gallery_engine(&text);
    let scene = extract(&mut engine);
    let last = scene.blended.len() - 1;
    assert!(scene.blended.len() > 2, "the assembly places several parts");
    assert!(
        scene.blended[..last].iter().all(|b| b.nearest),
        "every part of the figure is nearest"
    );
    assert!(!scene.blended[last].nearest, "the default stays none");
    assert_eq!(reported(&engine, code::MESH_BLEND_DEPTH_ON_OPAQUE), 0);
}

#[test]
fn blend_depth_nearest_without_blend_warns_once_and_draws_opaque() {
    let mut engine = engine_for(&document(&cube("solid", "        blend_depth: nearest\n")));
    let scene = extract(&mut engine);
    assert_eq!(scene.meshes.len(), 1);
    assert!(scene.blended.is_empty());
    assert_eq!(reported(&engine, code::MESH_BLEND_DEPTH_ON_OPAQUE), 1);
    let _ = extract(&mut engine);
    assert_eq!(reported(&engine, code::MESH_BLEND_DEPTH_ON_OPAQUE), 1);
}

#[test]
fn an_absent_blend_depth_round_trips_with_no_key() {
    let plain = serde_json::to_value(Mesh::default()).unwrap();
    assert!(plain.get("blend_depth").is_none());
    let ghost = Mesh {
        blend: Some(MeshBlend::Alpha),
        blend_depth: BlendDepth::Nearest,
        ..Mesh::default()
    };
    let value = serde_json::to_value(&ghost).unwrap();
    assert_eq!(value["blend_depth"], "nearest");
    let back: Mesh = serde_json::from_value(value).unwrap();
    assert_eq!(back.blend_depth, BlendDepth::Nearest);
    // An explicit `none` parses, and saves without the key.
    let explicit: Mesh =
        serde_json::from_value(serde_json::json!({ "shape": "cube", "blend_depth": "none" }))
            .unwrap();
    assert_eq!(explicit.blend_depth, BlendDepth::None);
    assert!(
        serde_json::to_value(&explicit)
            .unwrap()
            .get("blend_depth")
            .is_none()
    );
}

/// 300 meshes of every source the mesh loop routes (voxel assembly parts, primitives, blended,
/// hidden, a `lit: false` and a `blend_depth: nearest` opaque one), one per entity in turn.
fn mixed_meshes(extra: &str) -> String {
    let mut entities = String::new();
    for i in 0..300 {
        let mesh = match i % 6 {
            0 => "        shape:\n          assembly: voxels/figure.assembly.yaml\n",
            1 => "        shape: cube\n",
            2 => "        shape: cube\n        blend: alpha\n",
            3 => "        shape: cube\n      Visibility:\n        visible: false\n",
            4 => "        shape: cube\n        lit: false\n",
            _ => "        shape: cube\n        blend_depth: nearest\n",
        };
        entities.push_str(&format!(
            "  - name: m{i}\n    components:\n      Transform:\n        translation:\n          - {x}.0\n          - 0.0\n          - {z}.0\n      Mesh:\n{mesh}",
            x = i % 20,
            z = i / 20,
        ));
    }
    document(&(entities + extra))
}

/// The mesh build extracts the same scene, blend data and diagnostics at 1, 2 and 8 threads.
#[test]
fn a_mixed_mesh_extract_is_thread_count_invariant() {
    let runs = [1, 2, 8].map(|n| {
        ludion_core::par::with_threads(n, || {
            let mut engine = gallery_engine(&mixed_meshes(""));
            engine.advance_live();
            let extracted = engine.extract_present_scene().expect("extracts");
            let codes = [code::MESH_LIT_ON_OPAQUE, code::MESH_BLEND_DEPTH_ON_OPAQUE].map(|c| {
                engine
                    .world()
                    .resource::<Diagnostics>()
                    .map_or_else(Vec::new, |d| d.reported(c).map(str::to_string).collect())
            });
            (extracted, codes)
        })
    });
    assert_eq!(runs[0].0.0.blended.len(), 50, "one per `blend: alpha` cube");
    assert!(
        runs[0].0.0.meshes.len() > 150,
        "assembly parts and opaque cubes"
    );
    assert_eq!(runs[0].1[0].len(), 50, "one L2361 per lit: false entity");
    assert!(runs[0] == runs[1], "1 vs 2 threads");
    assert!(runs[0] == runs[2], "1 vs 8 threads");
}

/// Load errors keep their order and pointers at any thread count.
#[test]
fn mixed_mesh_load_errors_are_thread_count_invariant() {
    let missing = asset("missing", "missing", "") + &asset("missing2", "absent", "");
    let runs = [1, 2, 8].map(|n| {
        ludion_core::par::with_threads(n, || {
            let engine = gallery_engine(&mixed_meshes(&missing));
            ludion_engine::extract(
                engine.world(),
                (320, 180),
                ludion_assets::AssetRoot::content(engine.project_root()),
            )
            .expect_err("two meshes are missing")
        })
    });
    assert_eq!(runs[0].len(), 2, "{:?}", runs[0]);
    assert_eq!(runs[0], runs[1], "1 vs 2 threads");
    assert_eq!(runs[0], runs[2], "1 vs 8 threads");
}
