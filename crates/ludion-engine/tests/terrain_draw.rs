//! The `Terrain` component through the extract: the drawn surface is the collided one, a broken
//! recipe fails the frame at the scene's reference, a refused far ring degrades, and a `hierarchy`
//! decal holding the terrain receives on it.

use std::path::{Path, PathBuf};

use ludion_assets::AssetRoot;
use ludion_core::codes::code;
use ludion_engine::{Diagnostics, Engine};
use ludion_physics::{PhysicsWorld, QueryFilter, Terrain};
use ludion_renderer::{DecalReceivers, TERRAIN_RECEIVER};

const SOURCE: &str = "ground.terrain.yaml";
/// A 32 m square of noise with a hill.
const DOCUMENT: &str = "format: 1
kind: terrain
size:
  - 129
  - 129
spacing: 0.25
seed: 11
heights:
  - op: noise
    type: smooth
    scale: 9.0
    height: 2.0
  - op: stamp
    at:
      - 4.0
      - -3.0
    radius: 5.0
    height: 4.0
";
const SCENE: &str = "format: 1
physics:
  space: free
entities:
  - name: empty
    components: {}
  - name: ground
    components:
      Transform:
        translation:
          - 7.0
          - 3.0
          - -5.0
      Terrain:
        source: ground.terrain.yaml
";

fn fresh_dir(name: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("ludion-terrain-draw-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn engine(dir: &Path, document: &str) -> Engine {
    std::fs::write(dir.join(SOURCE), document).unwrap();
    let mut engine = Engine::builder()
        .project_root(dir.to_path_buf())
        .build()
        .expect("boots");
    engine.load_inline_scene(SCENE).expect("loads");
    engine
}

#[test]
fn drawn_height_matches_the_physics_ray() {
    let dir = fresh_dir("ray");
    let mut engine = engine(&dir, DOCUMENT);
    engine.advance_live();
    let scene = ludion_engine::extract(engine.world(), (320, 180), AssetRoot::content(&dir))
        .expect("extracts");
    let terrain = scene.terrain.expect("the terrain draws");
    let physics = engine.world().resource::<PhysicsWorld>().unwrap();
    let filter = QueryFilter::new().only_fixed();
    for k in 0..50 {
        // Inside the edge walls.
        let along = |step: f32| (0.5 + k as f32 * step).fract() * 31.0 - 15.5;
        let (x, z) = (7.0 + along(0.618_034), -5.0 + along(0.754_878));
        let hits = physics
            .ray_cast([x, 100.0, z], [0.0, -1.0, 0.0], 200.0, &filter)
            .unwrap();
        let hit = hits.first().expect("a vertical ray hits the ground").point[1];
        let drawn = terrain.surface_height(x, z).expect("on the ground");
        assert!(
            (drawn - hit).abs() <= 1e-4 * hit.abs().max(1.0),
            "at ({x}, {z}) drawn {drawn}, collided {hit}"
        );
    }
}

#[test]
fn a_broken_recipe_fails_the_extract_with_a_pointer() {
    let dir = fresh_dir("broken");
    let engine = engine(&dir, "format: 1\nkind: terrain\n");
    let errors = ludion_engine::extract(engine.world(), (320, 180), AssetRoot::content(&dir))
        .expect_err("the frame fails");
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, code::TERRAIN_UNAVAILABLE);
    assert_eq!(
        errors[0].path.as_deref(),
        Some("/entities/1/components/Terrain/source")
    );
    assert!(
        errors[0]
            .message
            .starts_with("terrain `ground.terrain.yaml`: ")
    );
}

#[test]
fn a_refused_far_ring_draws_the_ground_and_reports() {
    let dir = fresh_dir("far");
    // 2 km of ring at the walkable 0.25 m is past what one patch tree covers.
    let document = format!("{DOCUMENT}far:\n  width: 2000.0\n  spacing: 16.0\n");
    let rebuilt = document.replace("seed: 11", "seed: 12");
    std::fs::write(dir.join("other.terrain.yaml"), rebuilt).unwrap();
    let mut engine = engine(&dir, &document);
    let (scene, _) = engine.extract_present_scene().expect("the frame draws");
    let terrain = scene.terrain.expect("the ground draws");
    assert!(terrain.far().is_none());
    let diagnostics = engine.world().resource::<Diagnostics>().expect("reported");
    let keys: Vec<&str> = diagnostics.reported(code::TERRAIN_UNAVAILABLE).collect();
    assert_eq!(keys.len(), 1, "{keys:?}");
    assert!(keys[0].contains("/ground/terrain/"), "{keys:?}");
    assert!(keys[0].ends_with("/far"), "{keys:?}");

    // A second bake of the same fault, loaded by the next physics write.
    let ground = engine.world().entities().nth(1).unwrap();
    let terrain = engine.world_mut().get_mut::<Terrain>(ground).unwrap();
    terrain.expect("a terrain").source = "other.terrain.yaml".to_string();
    engine.advance_live();
    let (scene, _) = engine.extract_present_scene().expect("the frame draws");
    assert!(scene.terrain.is_some());
    let diagnostics = engine.world().resource::<Diagnostics>().expect("reported");
    let keys: Vec<&str> = diagnostics.reported(code::TERRAIN_UNAVAILABLE).collect();
    assert_eq!(keys.len(), 2, "{keys:?}");
}

#[test]
fn a_rejected_terrain_draws_no_ground() {
    let dir = fresh_dir("rejected");
    std::fs::write(dir.join(SOURCE), DOCUMENT).unwrap();
    let scene = SCENE.replace(
        "      Terrain:\n",
        "        rotation:\n          - 0.0\n          - 45.0\n          - 0.0\n      Terrain:\n",
    );
    let mut engine = Engine::builder().project_root(dir).build().expect("boots");
    engine.load_inline_scene(&scene).expect("loads");
    engine.advance_live();
    let diagnostics = engine.world().resource::<Diagnostics>().expect("reported");
    assert_eq!(diagnostics.reported(code::TERRAIN_ENTITY).count(), 1);
    let (scene, _) = engine.extract_present_scene().expect("the frame draws");
    assert!(scene.terrain.is_none());
}

#[test]
fn the_ground_casts_what_visibility_says() {
    let dir = fresh_dir("shadows");
    std::fs::write(dir.join(SOURCE), DOCUMENT).unwrap();
    let casts = |scene: &str| {
        let mut engine = Engine::builder()
            .project_root(dir.clone())
            .build()
            .expect("boots");
        engine.load_inline_scene(scene).expect("loads");
        let scene = ludion_engine::extract(engine.world(), (320, 180), AssetRoot::content(&dir))
            .expect("extracts");
        scene.terrain.expect("the ground draws").cast_shadows()
    };
    let shadowless = "      Visibility:\n        cast_shadows: false\n";
    assert!(casts(SCENE));
    assert!(!casts(&format!("{SCENE}{shadowless}")));
    // The flag of a `Parent` covers the ground under it.
    let parented = SCENE
        .replace(
            "components: {}\n",
            &format!("components:\n{shadowless}      Transform: {{}}\n"),
        )
        .replace(
            "      Terrain:\n",
            "      Parent:\n        index: 0\n        generation: 0\n      Terrain:\n",
        );
    assert!(!casts(&parented));
}

#[test]
fn a_hierarchy_decal_on_the_terrain_lists_the_ground() {
    let dir = fresh_dir("decal");
    std::fs::write(dir.join(SOURCE), DOCUMENT).unwrap();
    let scene = format!(
        "{SCENE}  - name: mark
    components:
      Parent:
        index: 1
        generation: 0
      Transform: {{}}
      Decal:
        receivers: hierarchy
  - name: elsewhere
    components:
      Transform: {{}}
      Decal:
        receivers: hierarchy
"
    );
    let mut engine = Engine::builder()
        .project_root(dir.clone())
        .build()
        .expect("boots");
    engine.load_inline_scene(&scene).expect("loads");
    let scene = ludion_engine::extract(engine.world(), (320, 180), AssetRoot::content(&dir))
        .expect("extracts");
    let mut lists: Vec<&DecalReceivers> = scene.decals.iter().map(|d| &d.receivers).collect();
    lists.sort_by_key(
        |receivers| matches!(receivers, DecalReceivers::Only(list) if list.is_empty()),
    );
    assert_eq!(
        lists,
        [
            &DecalReceivers::Only(vec![TERRAIN_RECEIVER]),
            &DecalReceivers::Only(Vec::new()),
        ]
    );
}

/// `SCENE` over two documents, re-pointed to the second at runtime and not yet ticked.
fn repointed(name: &str, scene: &str) -> (Engine, PathBuf) {
    let dir = fresh_dir(name);
    std::fs::write(dir.join(SOURCE), DOCUMENT).unwrap();
    let other = DOCUMENT.replace("seed: 11", "seed: 12");
    std::fs::write(dir.join("other.terrain.yaml"), other).unwrap();
    let mut engine = Engine::builder()
        .project_root(dir.clone())
        .build()
        .expect("boots");
    engine.load_inline_scene(scene).expect("loads");
    engine.advance_live();
    let (scene, _) = engine.extract_present_scene().expect("the frame draws");
    assert!(scene.terrain.is_some());
    let ground = engine.world().entities().nth(1).unwrap();
    let terrain = engine.world_mut().get_mut::<Terrain>(ground).unwrap();
    terrain.expect("a terrain").source = "other.terrain.yaml".to_string();
    (engine, dir)
}

fn unloaded_reports(engine: &Engine) -> Vec<String> {
    engine
        .world()
        .resource::<Diagnostics>()
        .map(|diagnostics| diagnostics.reported(code::TERRAIN_NOT_LOADED))
        .into_iter()
        .flatten()
        .map(str::to_string)
        .collect()
}

#[test]
fn a_terrain_the_sim_never_loaded_reports_l1851() {
    let (mut engine, _) = repointed("unloaded", &SCENE.replace("physics:\n  space: free\n", ""));
    let (scene, _) = engine.extract_present_scene().expect("the frame draws");
    assert!(scene.terrain.is_none());
    assert_eq!(unloaded_reports(&engine), Vec::<String>::new());
    engine.advance_live();
    let (scene, _) = engine.extract_present_scene().expect("the frame draws");
    assert!(scene.terrain.is_none());
    let keys = unloaded_reports(&engine);
    assert_eq!(keys.len(), 1, "{keys:?}");
    assert!(
        keys[0].ends_with("/ground/terrain-unloaded/other.terrain.yaml"),
        "{keys:?}"
    );
}

#[test]
fn a_physics_scene_never_reports_l1851() {
    let (mut engine, _) = repointed("loads", SCENE);
    let (scene, _) = engine.extract_present_scene().expect("the frame draws");
    assert!(scene.terrain.is_none());
    engine.advance_live();
    let (scene, _) = engine.extract_present_scene().expect("the frame draws");
    assert!(scene.terrain.is_some(), "the physics write loaded it");
    assert_eq!(unloaded_reports(&engine), Vec::<String>::new());
}
