//! The persistent static scene on the CPU (`Plan/gpu-driven-culling.md` W3, an external game's request 0039):
//! extract keeps the placed instances of every `Static` entity between frames and invalidates them
//! through the ECS write journal. The one acceptance is that the kept scene equals the rebuilt one
//! (`Engine::set_static_scene(false)`) after every kind of edit, and none of it needs a GPU.

use ludion_components::{
    Animation, AnimationLayer, AnimationLayers, Fade, Mesh, MeshSource, Name, PrefabInstance,
    Static, Transform, Visibility,
};
use ludion_core::codes::code;
use ludion_core::diagnostics::DiagnosticCode;
use ludion_core::ids::EntityId;
use ludion_ecs::{Component, Parent, World};
use ludion_engine::extract_observer::{ExtractObserver, ExtractPhase, WalkCounts};
use ludion_engine::{Diagnostics, Engine};
use ludion_protocol::Command;
use ludion_protocol::command::{AssetReloadParams, ComponentSetParams};
use ludion_renderer::{BlendData, RenderScene};
use ludion_testkit::{ScratchDir, Scratched};

use std::sync::{Arc, Mutex};

use crate::culling_bench::gallery;

const HEAD: &str = "format: 1
seed: 1
entities:
  - name: cam
    components:
      Transform:
        translation:
          - 0.0
          - 3.0
          - 12.0
      Camera:
        projection:
          type: perspective
          fov_y_deg: 60.0
";

const CRYSTAL: &str = "meshes/crystal.mesh.yaml";

fn entity(name: &str, x: f32, shape: &str, extra: &str) -> String {
    format!(
        "  - name: {name}
    components:
      Transform:
        translation:
          - {x:?}
          - 0.0
          - 0.0
{extra}      Mesh:
        shape: {shape}
"
    )
}

fn marked(name: &str, x: f32, shape: &str) -> String {
    entity(name, x, shape, "      Static: {}\n")
}

fn dynamic(name: &str, x: f32, shape: &str) -> String {
    entity(name, x, shape, "")
}

fn engine_for(entities: &[String]) -> Engine {
    let mut engine = Engine::builder()
        .project_root(gallery())
        .build()
        .expect("boots");
    let text = format!("{HEAD}{}", entities.concat());
    engine.load_inline_scene(&text).expect("the scene loads");
    engine
}

fn named(engine: &Engine, wanted: &str) -> EntityId {
    let world = engine.world();
    world
        .entities()
        .find(|&e| {
            world
                .get::<Name>(e)
                .ok()
                .flatten()
                .is_some_and(|n| n.0 == wanted)
        })
        .unwrap_or_else(|| panic!("the scene has a `{wanted}`"))
}

fn extract(engine: &mut Engine) -> (RenderScene, BlendData) {
    engine.advance_live();
    engine.extract_present_scene().expect("extracts")
}

/// The scene the kept static scene produces now, asserted equal to the one a rebuild from scratch
/// produces. Switching the host switch re-arms the kept scene, so the cache under test is the one
/// every edit before this call fed; the rebuild after it keeps the next edit incremental.
fn on_equals_off(engine: &mut Engine) -> (RenderScene, BlendData) {
    let kept = extract(engine);
    engine.set_static_scene(false);
    let rebuilt = engine.extract_present_scene().expect("extracts").0;
    engine.set_static_scene(true);
    engine.extract_present_scene().expect("extracts");
    assert_eq!(kept.0, rebuilt, "the kept static scene equals a rebuild");
    kept
}

fn reported(engine: &Engine, code: DiagnosticCode) -> Vec<String> {
    engine
        .world()
        .resource::<Diagnostics>()
        .map(|d| d.reported(code).map(str::to_string).collect())
        .unwrap_or_default()
}

fn drawn_at(scene: &RenderScene, x: f32) -> bool {
    scene.meshes.iter().any(|m| m.model.w_axis.x == x)
}

fn leading_unkeyed(blend: &BlendData) -> usize {
    blend.meshes.iter().take_while(|k| k.is_none()).count()
}

fn set_x(engine: &mut Engine, id: EntityId, x: f32) {
    engine
        .world_mut()
        .get_mut::<Transform>(id)
        .expect("transform")
        .expect("transform")
        .translation[0] = x;
}

#[test]
fn statics_lead_the_mesh_lists_in_both_modes() {
    let mut engine = engine_for(&[
        dynamic("a", -6.0, "cube"),
        marked("b", -4.0, "sphere"),
        dynamic("c", -2.0, CRYSTAL_SHAPE),
        marked("d", 0.0, CRYSTAL_SHAPE),
        marked("e", 2.0, "cube"),
    ]);
    let (scene, blend) = on_equals_off(&mut engine);
    assert_eq!(scene.meshes.len(), 5);
    assert_eq!(
        leading_unkeyed(&blend),
        3,
        "the three statics lead, unkeyed"
    );
    let xs: Vec<f32> = scene.meshes.iter().map(|m| m.model.w_axis.x).collect();
    assert_eq!(xs, [-4.0, 0.0, 2.0, -6.0, -2.0]);
    assert_eq!(scene.mesh_assets.len(), 1);
}

const CRYSTAL_SHAPE: &str = "\n          asset: meshes/crystal.mesh.yaml";

#[test]
fn a_wire_edit_moves_a_static_the_next_frame() {
    let mut engine = engine_for(&[marked("wall", -2.0, "cube"), marked("post", 2.0, "cube")]);
    extract(&mut engine);
    let wall = named(&engine, "wall");
    engine
        .execute(Command::ComponentSet(ComponentSetParams {
            entity: wall,
            component: "Transform".into(),
            value: serde_json::json!({"translation": [5.0, 0.0, 0.0]}),
        }))
        .expect("the wire edit applies");
    let (scene, _) = on_equals_off(&mut engine);
    assert!(drawn_at(&scene, 5.0), "the wall moved");
    assert!(!drawn_at(&scene, -2.0), "and is not where it was");
}

#[test]
fn a_direct_write_to_any_component_of_a_static_re_places_it() {
    let mut engine = engine_for(&[marked("wall", -2.0, "cube")]);
    extract(&mut engine);
    let wall = named(&engine, "wall");
    engine
        .world_mut()
        .get_mut::<Mesh>(wall)
        .expect("mesh")
        .expect("mesh")
        .shape = MeshSource::Sphere;
    let (scene, _) = on_equals_off(&mut engine);
    assert_eq!(scene.meshes[0].shape, ludion_renderer::MeshShape::Sphere);
}

#[test]
fn removing_static_sends_the_entity_down_the_dynamic_path() {
    let mut engine = engine_for(&[
        marked("a", -2.0, "cube"),
        marked("b", 0.0, "cube"),
        dynamic("c", 2.0, "cube"),
    ]);
    extract(&mut engine);
    let a = named(&engine, "a");
    engine.world_mut().remove::<Static>(a).expect("removes");
    let (scene, blend) = on_equals_off(&mut engine);
    assert_eq!(scene.meshes.len(), 3);
    assert_eq!(leading_unkeyed(&blend), 1);
    // The dynamics follow in ascending entity order: a, then c.
    let xs: Vec<f32> = scene.meshes.iter().map(|m| m.model.w_axis.x).collect();
    assert_eq!(xs, [0.0, -2.0, 2.0]);
}

#[test]
fn despawning_a_static_evicts_it() {
    let mut engine = engine_for(&[marked("a", -2.0, "cube"), marked("b", 0.0, "cube")]);
    extract(&mut engine);
    let a = named(&engine, "a");
    engine.world_mut().despawn(a).expect("despawns");
    let (scene, _) = on_equals_off(&mut engine);
    assert_eq!(scene.meshes.len(), 1);
    assert!(!drawn_at(&scene, -2.0));
}

#[test]
fn a_static_follows_a_static_ancestor_and_falls_back_when_it_loses_static() {
    let mut engine = engine_for(&[marked("root", 1.0, "cube"), marked("leaf", 2.0, "sphere")]);
    let (root, leaf) = (named(&engine, "root"), named(&engine, "leaf"));
    engine
        .world_mut()
        .insert(leaf, Parent(root))
        .expect("parents");
    let (scene, blend) = on_equals_off(&mut engine);
    assert_eq!(leading_unkeyed(&blend), 2);
    assert!(
        drawn_at(&scene, 3.0),
        "the leaf sits at the root plus its local offset"
    );

    set_x(&mut engine, root, 4.0);
    let (scene, _) = on_equals_off(&mut engine);
    assert!(
        drawn_at(&scene, 6.0),
        "a moved ancestor moves its static child"
    );

    engine.world_mut().remove::<Static>(root).expect("removes");
    let (_, blend) = on_equals_off(&mut engine);
    assert_eq!(
        leading_unkeyed(&blend),
        0,
        "the child left the static path with its parent"
    );
    assert_eq!(reported(&engine, code::STATIC_PARENT_NOT_STATIC).len(), 1);
}

#[test]
fn reparenting_a_static_under_a_dynamic_entity_rejects_it() {
    let mut engine = engine_for(&[dynamic("root", 1.0, "cube"), marked("leaf", 2.0, "sphere")]);
    extract(&mut engine);
    let (root, leaf) = (named(&engine, "root"), named(&engine, "leaf"));
    engine
        .world_mut()
        .insert(leaf, Parent(root))
        .expect("parents");
    let (scene, blend) = on_equals_off(&mut engine);
    assert_eq!(leading_unkeyed(&blend), 0);
    assert!(drawn_at(&scene, 3.0));
    assert_eq!(reported(&engine, code::STATIC_PARENT_NOT_STATIC).len(), 1);
}

#[test]
fn a_static_under_a_viewmodel_is_held_by_no_one() {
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
  - name: gunroot
    components:
      Transform: {}
      Static: {}
      Viewmodel: {}
  - name: gun
    components:
      Parent:
        index: 2
        generation: 0
      Transform: {}
      Static: {}
      Mesh:
        shape: cube
";
    let mut engine = Engine::builder()
        .project_root(gallery())
        .build()
        .expect("boots");
    engine
        .load_inline_scene(&format!("format: 1\nseed: 1\nentities:\n{rig}"))
        .expect("the scene loads");
    let recorder = Recorder::default();
    engine.set_extract_observer(Some(Box::new(recorder.clone())));
    let mut kept = None;
    for _ in 0..3 {
        kept = Some(extract(&mut engine).0);
    }
    engine.set_static_scene(false);
    let rebuilt = extract(&mut engine).0;
    let kept = kept.expect("extracted");
    assert!(
        recorder
            .0
            .lock()
            .unwrap()
            .iter()
            .all(|c| c.statics_held == 0),
        "the child is never held"
    );
    // The gun root is itself L1341, so the child's own report is the one to look for.
    assert!(
        reported(&engine, code::STATIC_INELIGIBLE)
            .iter()
            .any(|key| key.ends_with("/gun/static")),
        "the child is reported for its Viewmodel ancestor"
    );
    assert_eq!(kept, rebuilt, "the kept static scene equals a rebuild");
    let gun = kept
        .meshes
        .iter()
        .find(|m| m.viewmodel)
        .expect("the gun draws as a viewmodel");
    assert!(!gun.cast_shadows && !gun.rain_occluder);
}

#[test]
fn an_ineligible_static_reports_l1341_and_draws_dynamically() {
    let sprite = "  - name: flag
    components:
      Transform: {}
      Static: {}
      Sprite: {}
";
    let skinned = marked(
        "walker",
        0.0,
        "\n          asset: meshes/lod/skin-mannequin.mesh.yaml",
    );
    let mut engine = engine_for(&[sprite.to_string(), skinned]);
    let (scene, blend) = on_equals_off(&mut engine);
    extract(&mut engine);
    assert_eq!(leading_unkeyed(&blend), 0);
    assert_eq!(scene.sprites.len(), 1);
    assert_eq!(scene.meshes.len(), 1);
    assert_eq!(reported(&engine, code::STATIC_INELIGIBLE).len(), 2);
}

#[test]
fn a_static_with_a_gi_volume_voxelizes_the_same_either_way() {
    let volume = "  - name: gi
    components:
      GiVolume:
        cell_size: 1.0
        probe_spacing: 4.0
";
    let mut engine = engine_for(&[
        volume.to_string(),
        marked("floor", 0.0, "cube"),
        dynamic("crate", 2.0, "cube"),
        marked("pillar", -2.0, "cube"),
    ]);
    let (scene, _) = on_equals_off(&mut engine);
    assert!(scene.voxel.is_some(), "the volume voxelizes");
    let pillar = named(&engine, "pillar");
    set_x(&mut engine, pillar, -3.0);
    on_equals_off(&mut engine);
}

#[test]
fn a_static_written_every_frame_reports_l1343_once() {
    let mut engine = engine_for(&[marked("spinner", 0.0, "cube"), marked("post", 2.0, "cube")]);
    extract(&mut engine);
    let spinner = named(&engine, "spinner");
    for frame in 0..40 {
        set_x(&mut engine, spinner, frame as f32);
        extract(&mut engine);
    }
    assert_eq!(reported(&engine, code::STATIC_REWRITTEN).len(), 1);
    assert!(
        drawn_at(&extract(&mut engine).0, 39.0),
        "the instance follows"
    );
}

#[test]
fn a_quiet_static_scene_reports_nothing_and_stays_put() {
    let mut engine = engine_for(&[marked("post", 2.0, "cube")]);
    for _ in 0..45 {
        extract(&mut engine);
    }
    assert!(reported(&engine, code::STATIC_REWRITTEN).is_empty());
    assert!(reported(&engine, code::STATIC_INELIGIBLE).is_empty());
}

#[test]
fn reloading_a_held_static_asset_re_places_it() {
    let root = ScratchDir::new("static-scene");
    std::fs::create_dir_all(root.join("meshes")).unwrap();
    let source = std::fs::read_to_string(gallery().join(CRYSTAL)).unwrap();
    let path = root.join("meshes/a.mesh.yaml");
    std::fs::write(&path, &source).unwrap();
    let mut engine = Engine::builder()
        .project_root(&*root)
        .build()
        .expect("boots");
    let text = format!(
        "{HEAD}{}",
        marked("gem", 0.0, "\n          asset: meshes/a.mesh.yaml")
    );
    engine.load_inline_scene(&text).expect("the scene loads");
    let (before, _) = on_equals_off(&mut engine);

    std::fs::write(&path, source.replace("1.1", "2.2")).unwrap();
    engine
        .execute(Command::AssetReload(AssetReloadParams {
            path: Some("meshes/a.mesh.yaml".into()),
        }))
        .expect("reloads");
    let (after, _) = on_equals_off(&mut engine);
    assert_ne!(
        before.mesh_assets[0], after.mesh_assets[0],
        "the new geometry is drawn"
    );
}

#[test]
fn a_scene_without_statics_extracts_the_same_either_way() {
    let mut engine = engine_for(&[dynamic("a", 0.0, "cube"), dynamic("b", 2.0, "sphere")]);
    let (scene, blend) = on_equals_off(&mut engine);
    assert_eq!(scene.meshes.len(), 2);
    assert_eq!(leading_unkeyed(&blend), 0);
}

#[test]
fn the_static_kit_room_extracts_the_same_kept_and_rebuilt() {
    let mut engine = Engine::builder()
        .project_root(gallery())
        .build()
        .expect("boots");
    let text = std::fs::read_to_string(gallery().join("staged/static-kit.yaml"))
        .expect("the committed static-kit scene");
    engine.load_inline_scene(&text).expect("the scene loads");
    let (scene, blend) = on_equals_off(&mut engine);
    let kept = leading_unkeyed(&blend);
    assert!(kept > 1_900, "the kit is held ({kept} instances)");
    assert!(kept < scene.meshes.len(), "the dynamics follow the kit");
    for _ in 0..3 {
        on_equals_off(&mut engine);
    }
    assert!(reported(&engine, code::STATIC_REWRITTEN).is_empty());
    assert!(reported(&engine, code::STATIC_INELIGIBLE).is_empty());
}

#[test]
fn a_static_group_root_is_silent_and_its_static_children_stay_static() {
    let group = "  - name: group
    components:
      Transform:
        translation:
          - 10.0
          - 0.0
          - 0.0
      Static: {}
";
    let mut engine = engine_for(&[group.to_string(), marked("leaf", 1.0, "cube")]);
    let (group, leaf) = (named(&engine, "group"), named(&engine, "leaf"));
    engine
        .world_mut()
        .insert(leaf, Parent(group))
        .expect("parents");
    let (scene, blend) = on_equals_off(&mut engine);
    assert_eq!(leading_unkeyed(&blend), 1, "the leaf is held");
    assert_eq!(scene.statics.count, 1);
    assert!(drawn_at(&scene, 11.0), "it follows the group's transform");
    assert!(reported(&engine, code::STATIC_INELIGIBLE).is_empty());
    assert!(reported(&engine, code::STATIC_PARENT_NOT_STATIC).is_empty());

    set_x(&mut engine, group, 20.0);
    let (scene, _) = on_equals_off(&mut engine);
    assert!(drawn_at(&scene, 21.0), "a moved group moves its children");
}

#[test]
fn the_static_range_describes_the_prefix_and_its_key_follows_the_content() {
    let mut engine = engine_for(&[
        marked("a", 0.0, "cube"),
        dynamic("crate", 1.0, "cube"),
        marked("b", 2.0, "sphere"),
    ]);
    let (first, _) = on_equals_off(&mut engine);
    assert_eq!(first.statics.count, 2);
    assert_ne!(first.statics.key, 0);
    for _ in 0..3 {
        let (quiet, _) = on_equals_off(&mut engine);
        assert_eq!(quiet.statics, first.statics, "a quiet frame keeps the key");
    }
    let a = named(&engine, "a");
    engine
        .execute(Command::ComponentSet(ComponentSetParams {
            entity: a,
            component: "Transform".into(),
            value: serde_json::json!({"translation": [7.0, 0.0, 0.0]}),
        }))
        .expect("the wire edit applies");
    let (moved, _) = on_equals_off(&mut engine);
    assert_eq!(moved.statics.count, 2);
    assert_ne!(moved.statics.key, first.statics.key, "a wire edit moves it");

    let crate_ = named(&engine, "crate");
    set_x(&mut engine, crate_, 9.0);
    let (after, _) = on_equals_off(&mut engine);
    assert_eq!(
        after.statics, moved.statics,
        "a dynamic's motion never moves it"
    );
}

#[test]
fn a_scene_without_statics_has_the_default_range() {
    let mut engine = engine_for(&[dynamic("a", 0.0, "cube")]);
    let (scene, _) = on_equals_off(&mut engine);
    assert_eq!(scene.statics, Default::default());
}

#[test]
fn the_static_kit_range_covers_the_kit_and_stays_put() {
    let mut engine = Engine::builder()
        .project_root(gallery())
        .build()
        .expect("boots");
    let text = std::fs::read_to_string(gallery().join("staged/static-kit.yaml"))
        .expect("the committed static-kit scene");
    engine.load_inline_scene(&text).expect("the scene loads");
    let (scene, blend) = on_equals_off(&mut engine);
    assert_eq!(scene.statics.count, leading_unkeyed(&blend));
    let key = scene.statics.key;
    for _ in 0..3 {
        assert_eq!(on_equals_off(&mut engine).0.statics.key, key);
    }
}

#[test]
fn the_gi_grid_is_kept_on_quiet_frames_and_rebuilt_when_a_static_moves() {
    let volume = "  - name: gi
    components:
      GiVolume:
        cell_size: 1.0
        probe_spacing: 4.0
";
    let mut engine = engine_for(&[
        volume.to_string(),
        marked("floor", 0.0, "cube"),
        dynamic("crate", 2.0, "cube"),
        marked("pillar", -2.0, "cube"),
    ]);
    let (first, _) = extract(&mut engine);
    let (second, _) = extract(&mut engine);
    let (grid, again) = (first.voxel.expect("voxel"), second.voxel.expect("voxel"));
    assert!(
        std::sync::Arc::ptr_eq(&grid, &again),
        "a quiet frame keeps the grid"
    );

    let pillar = named(&engine, "pillar");
    set_x(&mut engine, pillar, -3.0);
    let (moved, _) = extract(&mut engine);
    let moved = moved.voxel.expect("voxel");
    assert_ne!(moved.hash, grid.hash, "a moved static rebuilds the grid");
    on_equals_off(&mut engine);
}

/// **The static-kit room renders the same through the persistent static buffers.** With the range and
/// without it the room's pixels are equal, 20 repeats on one renderer agree, and a moved static
/// renders as the zeroed scene does on a fresh renderer.
#[test]
fn needs_gpu_the_static_kit_renders_the_same_through_the_static_buffers() {
    use ludion_renderer::{FrameSize, Renderer};

    let renderer = match Renderer::new() {
        Ok(renderer) => renderer,
        Err(d) if ludion_core::require_gpu::is_no_adapter(std::slice::from_ref(&d)) => {
            eprintln!("SKIPPED the_static_kit_renders_the_same: no GPU adapter");
            return;
        }
        Err(d) => panic!("renderer init failed: {d:?}"),
    };
    let size = FrameSize::native(640, 360);
    let zeroed = |scene: &RenderScene| {
        let mut plain = scene.clone();
        plain.statics = Default::default();
        plain.meshes.make_owned();
        plain
    };
    let mut engine = Engine::builder()
        .project_root(gallery())
        .build()
        .expect("boots");
    let text = std::fs::read_to_string(gallery().join("staged/static-kit.yaml"))
        .expect("the committed static-kit scene");
    engine.load_inline_scene(&text).expect("the scene loads");
    let (scene, _) = extract(&mut engine);
    assert!(scene.statics.count > 1_900, "the kit is the static prefix");

    let plain = renderer.render(&zeroed(&scene), size).expect("plain").rgba;
    let with_statics = renderer.render(&scene, size).expect("statics").rgba;
    assert_eq!(with_statics, plain, "the static buffers changed the room");
    for run in 1..20 {
        let again = renderer.render(&scene, size).expect("repeat").rgba;
        assert_eq!(again, with_statics, "repeat {run} differs");
    }

    let wall = named(&engine, "kit-wall-00-00");
    let x = engine
        .world()
        .get::<Transform>(wall)
        .expect("transform")
        .expect("transform")
        .translation[0];
    set_x(&mut engine, wall, x + 0.7);
    let (moved, _) = extract(&mut engine);
    assert_ne!(moved.statics.key, scene.statics.key, "the move re-keys");
    let patched = renderer.render(&moved, size).expect("patched").rgba;
    let fresh = Renderer::new().expect("a second renderer");
    let expected = fresh.render(&zeroed(&moved), size).expect("fresh").rgba;
    assert_eq!(
        patched, expected,
        "the patched static renders as a fresh one"
    );
    assert_ne!(patched, with_statics, "the moved wall shows");
}

/// The mannequin, a socket on its `lower_arm_l` joint and the socket's own child, all `Static`.
fn socket_scene() -> String {
    format!(
        "{HEAD}  - name: skin
    components:
      Static: {{}}
      Mesh:
        shape:
          assembly: characters/mannequin.assembly.yaml
      Animation:
        clip: run
  - name: socket
    components:
      Static: {{}}
      Mesh:
        shape: cube
      Parent:
        index: 1
        generation: 0
      ParentJoint:
        joint: lower_arm_l
  - name: grandchild
    components:
      Static: {{}}
      Mesh:
        shape: cube
      Transform:
        translation:
          - 0.0
          - 1.0
          - 0.0
      Parent:
        index: 2
        generation: 0
"
    )
}

#[test]
fn a_static_under_a_socket_takes_the_dynamic_path() {
    let mut engine = Engine::builder()
        .project_root(gallery())
        .build()
        .expect("boots");
    engine
        .load_inline_scene(&socket_scene())
        .expect("the scene loads");
    for _ in 0..5 {
        let (scene, _) = on_equals_off(&mut engine);
        assert_eq!(scene.statics.count, 0, "nothing in the chain is held");
        assert!(!scene.meshes.is_empty());
    }
    let keys = reported(&engine, code::STATIC_INELIGIBLE);
    assert!(
        keys.iter().any(|k| k.contains("/grandchild/")),
        "the posed grandchild is reported: {keys:?}"
    );
}

fn hinge_project(name: &str) -> ScratchDir {
    let dir = ScratchDir::new(&format!("static-hinge-{name}"));
    let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/import-node-clips/expected");
    for file in [
        "model.prefab.yaml",
        "clips/open.anim.yaml",
        "clips/snap.anim.yaml",
        "meshes/base.mesh.yaml",
        "meshes/lid.mesh.yaml",
        "meshes/latch.mesh.yaml",
    ] {
        let to = dir.join("hinge").join(file);
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::copy(source.join(file), to).unwrap();
    }
    dir
}

fn hinge_engine(name: &str, base_overrides: &str) -> Scratched<Engine> {
    let text = format!(
        "{HEAD}  - name: door
    prefab: hinge/model.prefab.yaml
    overrides:
      base:
{base_overrides}      lid:
        Static: {{}}
      latch:
        Static: {{}}
"
    );
    let dir = hinge_project(name);
    let mut engine = Engine::builder()
        .project_root(&*dir)
        .build()
        .expect("boots");
    engine.load_inline_scene(&text).expect("the scene loads");
    dir.holding(engine)
}

fn part(engine: &Engine, wanted: &str) -> EntityId {
    let world = engine.world();
    world
        .entities()
        .find(|&e| {
            world
                .get::<PrefabInstance>(e)
                .ok()
                .flatten()
                .is_some_and(|i| i.part == wanted)
        })
        .unwrap_or_else(|| panic!("the instance has a `{wanted}`"))
}

#[test]
fn an_animated_prefab_part_takes_the_dynamic_path() {
    let mut engine = hinge_engine(
        "animated",
        "        Static: {}\n        Animation:\n          clip: open\n",
    );
    for _ in 0..5 {
        let (scene, _) = on_equals_off(&mut engine);
        assert_eq!(scene.statics.count, 0, "the posed parts are not held");
    }
    assert!(!reported(&engine, code::STATIC_INELIGIBLE).is_empty());
}

#[test]
fn animating_a_held_prefab_part_at_runtime_releases_it() {
    let mut engine = hinge_engine("runtime", "        Static: {}\n");
    let (scene, _) = on_equals_off(&mut engine);
    assert_eq!(scene.statics.count, 3, "the still instance is held");
    let base = part(&engine, "base");
    engine
        .world_mut()
        .insert(
            base,
            Animation {
                clip: "open".into(),
                ..Animation::default()
            },
        )
        .expect("animates");
    for _ in 0..5 {
        let (scene, _) = on_equals_off(&mut engine);
        assert_eq!(scene.statics.count, 0, "the animated instance is released");
    }
    assert!(!reported(&engine, code::STATIC_INELIGIBLE).is_empty());
}

#[test]
fn a_layered_prefab_part_takes_the_dynamic_path() {
    let mut engine = hinge_engine(
        "layered",
        "        Static: {}\n        AnimationLayers:\n          layers:\n            - name: arm\n              \
         clip: open\n              weight: 1.0\n",
    );
    for _ in 0..5 {
        let (scene, _) = on_equals_off(&mut engine);
        assert_eq!(scene.statics.count, 0, "the posed parts are not held");
    }
    assert!(!reported(&engine, code::STATIC_INELIGIBLE).is_empty());
}

#[test]
fn layering_a_held_prefab_part_at_runtime_releases_it() {
    let mut engine = hinge_engine("runtime-layers", "        Static: {}\n");
    let (scene, _) = on_equals_off(&mut engine);
    assert_eq!(scene.statics.count, 3, "the still instance is held");
    let base = part(&engine, "base");
    engine
        .world_mut()
        .insert(
            base,
            AnimationLayers {
                layers: vec![AnimationLayer {
                    name: "arm".into(),
                    clip: "open".into(),
                    weight: 1.0,
                    ..AnimationLayer::default()
                }],
            },
        )
        .expect("layers");
    for _ in 0..5 {
        let (scene, _) = on_equals_off(&mut engine);
        assert_eq!(scene.statics.count, 0, "the layered instance is released");
    }
    assert!(!reported(&engine, code::STATIC_INELIGIBLE).is_empty());
}

#[test]
fn l1343_counts_sim_frames_not_extracts() {
    let mut engine = engine_for(&[marked("spinner", 0.0, "cube")]);
    let spinner = named(&engine, "spinner");
    extract(&mut engine);
    let mut frames = Vec::new();
    for frame in 0..30 {
        engine.advance_live();
        frames.push(engine.frame());
        set_x(&mut engine, spinner, frame as f32);
        for _ in 0..3 {
            engine.extract_present_scene().expect("extracts");
        }
    }
    assert!(
        frames.windows(2).all(|w| w[0] < w[1]),
        "a frame per advance"
    );
    assert_eq!(reported(&engine, code::STATIC_REWRITTEN).len(), 1);

    let mut engine = engine_for(&[marked("blinker", 0.0, "cube")]);
    let blinker = named(&engine, "blinker");
    extract(&mut engine);
    for frame in 0..60 {
        engine.advance_live();
        if frame % 2 == 0 {
            set_x(&mut engine, blinker, frame as f32);
        }
        engine.extract_present_scene().expect("extracts");
    }
    assert!(reported(&engine, code::STATIC_REWRITTEN).is_empty());
}

#[test]
fn turning_the_static_scene_off_disarms_the_journal() {
    let mut engine = engine_for(&[marked("post", 2.0, "cube"), marked("pillar", 4.0, "cube")]);
    extract(&mut engine);
    assert!(engine.world().is_watched::<Static>());
    engine.set_static_scene(false);
    assert!(!engine.world().is_watched::<Static>());
    let pillar = named(&engine, "pillar");
    set_x(&mut engine, pillar, -3.0);
    engine.extract_present_scene().expect("extracts");
    assert!(
        !engine.world().is_watched::<Static>(),
        "off stays unwatched"
    );
    engine.set_static_scene(true);
    extract(&mut engine);
    assert!(engine.world().is_watched::<Static>());
    set_x(&mut engine, pillar, 5.0);
    let (scene, _) = on_equals_off(&mut engine);
    assert!(drawn_at(&scene, 5.0));
}

/// Records every extract's walk counters.
#[derive(Clone, Default)]
struct Recorder(Arc<Mutex<Vec<WalkCounts>>>);

impl ExtractObserver for Recorder {
    fn begin(&mut self, _: ExtractPhase) {}
    fn end(&mut self, _: ExtractPhase) {}
    fn walk(&mut self, counts: WalkCounts) {
        self.0.lock().unwrap().push(counts);
    }
}

/// The walk counters of a quiet extract: three dynamic cubes and `statics` held cubes, the first
/// extract being the full feed.
fn walk_counts(statics: usize, components: &str) -> WalkCounts {
    let mut entities: Vec<String> = (0..3)
        .map(|i| dynamic(&format!("d{i}"), -10.0 - 2.0 * i as f32, "cube"))
        .collect();
    let marked_with = format!("      Static: {{}}\n{components}");
    entities.extend(
        (0..statics).map(|i| entity(&format!("s{i}"), 2.0 * i as f32, "cube", &marked_with)),
    );
    let mut engine = engine_for(&entities);
    extract(&mut engine);
    extract(&mut engine);
    let recorder = Recorder::default();
    engine.set_extract_observer(Some(Box::new(recorder.clone())));
    extract(&mut engine);
    let rows = recorder.0.lock().unwrap().clone();
    assert_eq!(rows.len(), 1, "one walk row per extract");
    rows[0]
}

#[test]
fn a_quiet_frame_re_places_no_static() {
    for n in [0usize, 1000] {
        let counts = walk_counts(n, "");
        assert_eq!(
            counts.statics_reclassified, 0,
            "{n} statics: none re-placed"
        );
        assert_eq!(
            counts.static_instances_flattened, 0,
            "{n} statics: no re-flatten"
        );
        assert_eq!(counts.statics_held as usize, n, "{n} statics held");
        assert_eq!(counts.static_instances_copied, 0, "{n} statics copied");
    }
}

/// Two quiet frames over held statics, three dynamic cubes and a first-person gun: the static
/// prefix is the one `Arc` the static scene holds, in the scene, in the blend keys and through the
/// renderer's `blend` (which also composes the viewmodel).
#[test]
fn a_quiet_frame_shares_the_static_prefix_through_extract_and_blend() {
    const STATICS: usize = 40;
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
    components:
      Transform: {}
      Viewmodel: {}
      Mesh:
        shape: cube
";
    let mut entities = vec![rig.to_string()];
    entities.extend((0..3).map(|i| dynamic(&format!("d{i}"), -10.0 - 2.0 * i as f32, "cube")));
    entities.extend((0..STATICS).map(|i| marked(&format!("s{i}"), 2.0 * i as f32, "cube")));
    let mut engine = Engine::builder()
        .project_root(gallery())
        .build()
        .expect("boots");
    engine
        .load_inline_scene(&format!(
            "format: 1
seed: 1
entities:
{}",
            entities.concat()
        ))
        .expect("the scene loads");
    extract(&mut engine);
    extract(&mut engine);
    let recorder = Recorder::default();
    engine.set_extract_observer(Some(Box::new(recorder.clone())));
    let first = extract(&mut engine);
    let second = extract(&mut engine);
    let rows = recorder.0.lock().unwrap().clone();
    assert_eq!(rows.len(), 2);
    for (row, (scene, blend)) in rows.iter().zip([&first, &second]) {
        assert_eq!(
            row.static_instances_copied, 0,
            "no static copied into the frame"
        );
        assert_eq!(scene.statics.count, STATICS);
        assert_eq!(
            scene.meshes.as_slices().0.len(),
            STATICS,
            "the prefix is shared"
        );
        assert_eq!(
            blend.meshes.as_slices().0.len(),
            STATICS,
            "so are its blend keys"
        );
        assert!(blend.meshes.as_slices().0.iter().all(Option::is_none));
        assert!(scene.viewmodel.is_some(), "the gun is composed");
    }
    let shared = |scene: &RenderScene| scene.meshes.as_slices().0.as_ptr();
    assert_eq!(
        shared(&first.0),
        shared(&second.0),
        "the same Arc on both frames"
    );
    assert_eq!(
        first.1.meshes.as_slices().0.as_ptr(),
        second.1.meshes.as_slices().0.as_ptr(),
        "the same key Arc on both frames"
    );
    let blended = ludion_renderer::blend(&second.0, &first.1, &second.0, &second.1, 0.5);
    assert_eq!(
        shared(&blended),
        shared(&second.0),
        "blend and the viewmodel compose never copy the prefix"
    );
}

#[test]
fn extract_walks_do_not_grow_with_unchanged_statics() {
    let none = walk_counts(0, "").entities_walked;
    for components in ["", "      Visibility:\n        cast_shadows: false\n"] {
        let many = walk_counts(1000, components).entities_walked;
        assert_eq!(
            many, none,
            "entities_walked with 1000 unchanged statics ({many}) vs with none ({none}), \
             carrying {components:?}"
        );
    }
}

const TILEMAP: &str = "      Tilemap:
        legend:
          \"#\": {}
        rows:
          - \"#\"
";

#[test]
fn a_held_static_tilemap_draws() {
    let mut engine = engine_for(&[entity(
        "floor",
        0.0,
        "cube",
        &format!("      Static: {{}}\n{TILEMAP}"),
    )]);
    let (scene, _) = on_equals_off(&mut engine);
    assert_eq!(scene.statics.count, 1, "the tilemap's cube is held");
    assert_eq!(scene.sprites.len(), 1, "the tilemap's tile draws");
}

#[test]
fn a_held_static_hidden_later_disappears() {
    let mut engine = engine_for(&[marked("wall", 0.0, "cube")]);
    let (scene, _) = on_equals_off(&mut engine);
    assert_eq!(scene.statics.count, 1, "the wall is held");
    assert!(drawn_at(&scene, 0.0), "drawn while visible");
    let wall = named(&engine, "wall");
    engine
        .execute(Command::ComponentSet(ComponentSetParams {
            entity: wall,
            component: "Visibility".into(),
            value: serde_json::json!({"visible": false}),
        }))
        .expect("the wire edit applies");
    let (scene, _) = on_equals_off(&mut engine);
    assert!(!drawn_at(&scene, 0.0), "hidden after the edit");
}

/// Every component placement visits outside the kept scene's mesh columns draws the same on a
/// held static. A component newly placed by `place_with` joins this list; the unit test
/// `every_non_mesh_carrier_is_disqualified_or_covered` (`src/static_scene.rs`) fails until it does.
#[test]
fn every_placeable_component_draws_the_same_on_a_held_static() {
    // The count of held statics: a disqualified component makes its entity loose.
    let components = [
        ("Sprite", "      Sprite:\n        billboard: true\n", 0),
        ("Tilemap", TILEMAP, 1),
        (
            "PointLight",
            "      PointLight:\n        intensity: 6.0\n        range: 8.0\n",
            0,
        ),
        (
            "SpotLight",
            "      SpotLight:\n        intensity: 8.0\n        range: 8.0\n        direction:\n          - 0.0\n          - -1.0\n          - 0.0\n",
            0,
        ),
        ("Text", "      Text:\n        text: hello\n", 0),
    ];
    for (name, yaml, held) in components {
        let mut engine = engine_for(&[entity(
            "held",
            0.0,
            "cube",
            &format!("      Static: {{}}\n{yaml}"),
        )]);
        let kept = extract(&mut engine);
        engine.set_static_scene(false);
        let rebuilt = engine.extract_present_scene().expect("extracts").0;
        engine.set_static_scene(true);
        assert_eq!(kept.0, rebuilt, "{name}: a held static draws the same");
        assert_eq!(kept.0.statics.count, held, "{name}: held statics");
    }
}

#[test]
fn a_held_static_keeps_its_own_components() {
    let entities = [
        entity(
            "hidden",
            0.0,
            "cube",
            "      Static: {}\n      Visibility:\n        visible: false\n",
        ),
        entity(
            "shadowed",
            3.0,
            "cube",
            "      Static: {}\n      DropShadow: {}\n",
        ),
    ];
    let mut engine = engine_for(&entities);
    let (scene, _) = on_equals_off(&mut engine);
    assert!(!drawn_at(&scene, 0.0), "a hidden held static draws nothing");
    assert!(drawn_at(&scene, 3.0), "the other static draws");
    assert_eq!(
        scene.drop_shadows.len(),
        1,
        "a held static still casts its drop shadow"
    );
}

fn insert<T: Component>(engine: &mut Engine, id: EntityId, component: T) {
    engine.world_mut().insert(id, component).expect("inserts");
}

/// A `Static` cube at `x`, in the range `spawn` picks.
fn spawn_static(world: &mut World, spawn: fn(&mut World) -> EntityId, x: f32) -> EntityId {
    let id = spawn(world);
    let transform = Transform {
        translation: [x, 0.0, 0.0],
        ..Transform::default()
    };
    world.insert(id, transform).expect("inserts");
    let mesh = Mesh {
        shape: MeshSource::Cube,
        ..Mesh::default()
    };
    world.insert(id, mesh).expect("inserts");
    world.insert(id, Static::default()).expect("inserts");
    id
}

fn at_x(scene: &RenderScene, x: f32) -> &ludion_renderer::MeshInstance {
    scene
        .meshes
        .iter()
        .find(|m| m.model.w_axis.x == x)
        .unwrap_or_else(|| panic!("an instance at {x}"))
}

const NO_SHADOW: Visibility = Visibility {
    visible: true,
    cast_shadows: false,
};

fn faded(fade: f32) -> Fade {
    Fade {
        fade,
        ..Fade::default()
    }
}

#[test]
fn a_shadow_write_on_a_held_static_applies_the_next_frame() {
    let mut engine = engine_for(&[marked("wall", 0.0, "cube")]);
    let wall = named(&engine, "wall");
    let plant = spawn_static(engine.world_mut(), World::spawn_presentation, 4.0);
    on_equals_off(&mut engine);
    for (id, x) in [(wall, 0.0), (plant, 4.0)] {
        insert(&mut engine, id, NO_SHADOW);
        let (scene, _) = on_equals_off(&mut engine);
        assert!(!at_x(&scene, x).cast_shadows, "{x}: casts no shadow");
        assert_eq!(scene.statics.count, 2, "{x}: still held");
        engine
            .world_mut()
            .remove::<Visibility>(id)
            .expect("removes");
        let (scene, _) = on_equals_off(&mut engine);
        assert!(at_x(&scene, x).cast_shadows, "{x}: casts again");
    }
}

#[test]
fn a_fade_write_on_a_held_static_or_its_parent_applies_the_next_frame() {
    let mut engine = engine_for(&[marked("root", 0.0, "cube"), marked("base", 4.0, "cube")]);
    let (root, base) = (named(&engine, "root"), named(&engine, "base"));
    let child = spawn_static(engine.world_mut(), World::spawn, 2.0);
    insert(&mut engine, child, Parent(base));
    let (scene, _) = on_equals_off(&mut engine);
    assert_eq!(scene.statics.count, 3);
    assert_eq!(at_x(&scene, 6.0).fade, 1.0);

    insert(&mut engine, root, faded(0.25));
    let (scene, _) = on_equals_off(&mut engine);
    assert_eq!(at_x(&scene, 0.0).fade, 0.25);

    insert(&mut engine, base, faded(0.5));
    let (scene, _) = on_equals_off(&mut engine);
    assert_eq!(at_x(&scene, 6.0).fade, 0.5, "inherited from the parent");
    assert_eq!(scene.statics.count, 3);
}

#[test]
fn a_static_parents_visibility_write_hides_and_shows_its_held_child() {
    for spawn in [World::spawn, World::spawn_presentation] {
        let mut engine = engine_for(&[]);
        let parent = spawn_static(engine.world_mut(), spawn, 4.0);
        let child = spawn_static(engine.world_mut(), spawn, 2.0);
        insert(&mut engine, child, Parent(parent));
        let (scene, _) = on_equals_off(&mut engine);
        assert_eq!(scene.statics.count, 2);
        let hidden = Visibility {
            visible: false,
            ..Visibility::default()
        };
        insert(&mut engine, parent, hidden);
        let (scene, _) = on_equals_off(&mut engine);
        assert!(!drawn_at(&scene, 6.0), "the child is hidden");
        assert!(scene.meshes.is_empty());
        insert(&mut engine, parent, Visibility::default());
        let (scene, _) = on_equals_off(&mut engine);
        assert!(drawn_at(&scene, 6.0), "and comes back");
    }
}

/// One quad of `half` size as a `kind: mesh` document; `lod` names its one coarser level.
fn quad(half: f32, lod: Option<&str>) -> String {
    let mut doc = String::from("format: 1\nkind: mesh\nname: quad\npositions:\n");
    for [x, z] in [[-half, half], [half, half], [-half, -half], [half, -half]] {
        doc.push_str(&format!("  - {x:?}\n  - 0.0\n  - {z:?}\n"));
    }
    doc.push_str("normals:\n");
    doc.push_str(&"  - 0.0\n  - 1.0\n  - 0.0\n".repeat(4));
    doc.push_str("uvs:\n");
    doc.push_str(&"  - 0.0\n  - 0.0\n".repeat(4));
    if let Some(mesh) = lod {
        doc.push_str(&format!("lods:\n  - mesh: {mesh}\n    screen_size: 0.3\n"));
    }
    doc.push_str("indices:\n  - 0\n  - 1\n  - 3\n  - 0\n  - 3\n  - 2\n");
    doc
}

#[test]
fn reloading_a_mesh_with_levels_re_places_a_static_that_carries_visibility() {
    let root = ScratchDir::new("static-scene-lods");
    let top = root.join("lod0.mesh.yaml");
    std::fs::write(&top, quad(0.5, Some("lod1.mesh.yaml"))).unwrap();
    std::fs::write(root.join("lod1.mesh.yaml"), quad(0.4, None)).unwrap();
    let mut engine = Engine::builder()
        .project_root(&*root)
        .build()
        .expect("boots");
    let extra = "      Static: {}\n      Visibility:\n        cast_shadows: false\n";
    let gem = entity("gem", 0.0, "\n          asset: lod0.mesh.yaml", extra);
    engine
        .load_inline_scene(&format!("{HEAD}{gem}"))
        .expect("the scene loads");
    let (before, _) = on_equals_off(&mut engine);
    assert_eq!(before.statics.count, 1);

    std::fs::write(&top, quad(0.9, Some("lod1.mesh.yaml"))).unwrap();
    engine
        .execute(Command::AssetReload(AssetReloadParams {
            path: Some("lod0.mesh.yaml".into()),
        }))
        .expect("reloads");
    let (after, _) = on_equals_off(&mut engine);
    assert_ne!(
        before.mesh_assets[0], after.mesh_assets[0],
        "the new geometry is drawn"
    );
    assert!(!after.meshes[0].cast_shadows);
}

#[test]
fn removing_and_adding_static_keeps_visibility_and_fade() {
    let mut engine = engine_for(&[marked("wall", 0.0, "cube")]);
    let wall = named(&engine, "wall");
    insert(&mut engine, wall, NO_SHADOW);
    insert(&mut engine, wall, faded(0.5));
    on_equals_off(&mut engine);
    for held in [0, 1] {
        if held == 0 {
            engine.world_mut().remove::<Static>(wall).expect("removes");
        } else {
            insert(&mut engine, wall, Static::default());
        }
        let (scene, _) = on_equals_off(&mut engine);
        assert_eq!(scene.statics.count, held);
        let instance = at_x(&scene, 0.0);
        assert!(!instance.cast_shadows);
        assert_eq!(instance.fade, 0.5);
    }
}

/// A `Static` cube that is its own prefab root.
fn spawn_plant(world: &mut World, spawn: fn(&mut World) -> EntityId, x: f32) -> EntityId {
    let id = spawn_static(world, spawn, x);
    let instance = PrefabInstance {
        source: "hinge/model.prefab.yaml".into(),
        part: "base".into(),
        root: id,
    };
    world.insert(id, instance).expect("inserts");
    id
}

/// Where the instances outside the static prefix stand.
fn dynamic_xs(scene: &RenderScene) -> Vec<f32> {
    scene
        .meshes
        .iter()
        .skip(scene.statics.count)
        .map(|m| m.model.w_axis.x)
        .collect()
}

#[test]
fn animating_one_of_many_prefab_roots_releases_that_one_only() {
    let dir = hinge_project("plants");
    for spawn in [World::spawn, World::spawn_presentation] {
        let mut engine = Engine::builder()
            .project_root(&*dir)
            .build()
            .expect("boots");
        engine.load_inline_scene(HEAD).expect("the scene loads");
        let plants: Vec<EntityId> = (0..20)
            .map(|i| spawn_plant(engine.world_mut(), spawn, 2.0 * i as f32))
            .collect();
        let (scene, _) = on_equals_off(&mut engine);
        assert_eq!(scene.statics.count, 20);

        let animation = Animation {
            clip: "open".into(),
            ..Animation::default()
        };
        insert(&mut engine, plants[7], animation);
        let (scene, _) = on_equals_off(&mut engine);
        assert_eq!(scene.statics.count, 19, "the animated root is released");
        assert_eq!(dynamic_xs(&scene), [14.0]);

        let layers = AnimationLayers {
            layers: vec![AnimationLayer {
                name: "arm".into(),
                clip: "open".into(),
                weight: 1.0,
                ..AnimationLayer::default()
            }],
        };
        insert(&mut engine, plants[12], layers);
        let (scene, _) = on_equals_off(&mut engine);
        assert_eq!(scene.statics.count, 18, "and the layered one");
        assert_eq!(dynamic_xs(&scene), [14.0, 24.0]);
        assert!(!reported(&engine, code::STATIC_INELIGIBLE).is_empty());
    }
}

#[test]
fn random_edits_to_still_roots_keep_kept_equal_to_rebuilt() {
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    let mut next = move |below: usize| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (state >> 33) as usize % below
    };
    let dir = hinge_project("random");
    let mut engine = Engine::builder()
        .project_root(&*dir)
        .build()
        .expect("boots");
    engine.load_inline_scene(HEAD).expect("the scene loads");
    let ranges: [fn(&mut World) -> EntityId; 2] = [World::spawn, World::spawn_presentation];
    let mut ids: Vec<(EntityId, usize)> = Vec::new();
    let mut x = 0.0;
    for range in [0, 1] {
        for i in 0..20 {
            x += 2.0;
            let world = engine.world_mut();
            let id = if i % 3 == 0 {
                spawn_plant(world, ranges[range], x)
            } else {
                spawn_static(world, ranges[range], x)
            };
            if i % 5 == 4 {
                let parent = ids.last().expect("spawned").0;
                insert(&mut engine, id, Parent(parent));
            }
            ids.push((id, range));
        }
        // Slot gaps.
        for at in [ids.len() - 17, ids.len() - 9] {
            let (gone, _) = ids.remove(at);
            let _ = engine.world_mut().despawn(gone);
        }
    }
    on_equals_off(&mut engine);
    for _ in 0..60 {
        for _ in 0..1 + next(4) {
            let (id, range) = ids[next(ids.len())];
            let world = engine.world_mut();
            if !world.is_alive(id) {
                continue;
            }
            match next(8) {
                0 => {
                    let visibility = Visibility {
                        visible: next(3) != 0,
                        cast_shadows: next(2) == 0,
                    };
                    world.insert(id, visibility).expect("inserts");
                }
                1 => drop(world.remove::<Visibility>(id)),
                2 => drop(world.insert(id, faded(next(5) as f32 / 4.0))),
                3 => drop(world.remove::<Fade>(id)),
                4 if world.has::<Static>(id) => drop(world.remove::<Static>(id)),
                4 => drop(world.insert(id, Static::default())),
                5 => {
                    let animation = Animation {
                        clip: "open".into(),
                        ..Animation::default()
                    };
                    world.insert(id, animation).expect("inserts");
                }
                6 => drop(world.remove::<Animation>(id)),
                _ => {
                    drop(world.despawn(id));
                    x += 2.0;
                    let fresh = spawn_static(world, ranges[range], x);
                    ids.push((fresh, range));
                }
            }
        }
        on_equals_off(&mut engine);
    }
}
