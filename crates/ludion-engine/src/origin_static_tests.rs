//! A kept static scene that only moves its translations when the render origin moves draws what a
//! fresh extraction does, whatever else happens in the same tick.

use std::path::Path;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use ludion_core::ids::EntityId;
use ludion_core::math::glam::Vec3;
use ludion_core::time::FrameIndex;
use ludion_ecs::{Parent, World};
use ludion_renderer::{FrameSize, RenderScene, Renderer};

use crate::Engine;
use crate::components::{Static, Transform};
use crate::extract_observer::{ExtractObserver, ExtractPhase, WalkCounts};
use crate::extract_origin_tests::{
    FAR, Host, VIEWPORT, block_yaml, content_root, differing, entity_named, normalise_statics, step,
};
use crate::static_scene::StaticScene;

/// The origins a world `FAR[world]` out is moved across: none, out, a further cell, and back.
fn origins(world: usize) -> [Vec3; 4] {
    let t = Vec3::from(FAR[world]);
    [Vec3::ZERO, t, t + Vec3::new(1024.0, 0.0, 0.0), Vec3::ZERO]
}

/// Statics of every placement kind around `t`: roots (plain, mirrored, hidden), a chain of rotated
/// parents, grids at the root and under a rotated parent, a mesh document and a voxel model with
/// wrap, and fade heights.
fn statics_world(t: [f32; 3]) -> Value {
    let p = |x: f32, y: f32, z: f32| json!([x + t[0], y + t[1], z + t[2]]);
    let of = |index: u32| json!({"index": index, "generation": 0});
    let entity = |name: &str, components: Value| json!({"name": name, "components": components});
    let grid = json!({
        "cell_size": 0.75,
        "legend": {"x": {"shape": "cube", "color": [0.2, 0.6, 0.9, 1.0]}},
        "rows": ["x x", " x "],
    });
    json!({
        "format": 1,
        "seed": 1,
        "entities": [
            entity("camera", json!({
                "Transform": {"translation": p(0.0, 5.0, 12.0), "rotation": [-20.0, 0.0, 0.0]},
                "Camera": {},
            })),
            entity("sun", json!({"DirectionalLight": {"direction": [0.4, -1.0, -0.3]}})),
            entity("rig", json!({
                "Transform": {"translation": p(1.5, 1.0, -1.0), "rotation": [10.0, 37.0, 4.0]},
                "Static": {},
            })),
            entity("arm", json!({
                "Parent": of(2),
                "Transform": {"translation": [1.0, 0.5, 0.25], "rotation": [0.0, 13.0, 29.0]},
                "Mesh": {"shape": "cube"},
                "Fade": {"fade": 0.5, "height_min": t[1] + 0.25},
                "Static": {},
            })),
            entity("hand", json!({
                "Parent": of(3),
                "Transform": {"translation": [0.75, 0.25, 0.5], "rotation": [23.0, 41.0, 0.0]},
                "Mesh": {"shape": "sphere", "wrap": 0.5},
                "Static": {},
            })),
            entity("finger", json!({
                "Parent": of(4),
                "Transform": {"translation": [0.5, 0.5, 0.0], "rotation": [0.0, 0.0, 33.0]},
                "Mesh": {"shape": "cube"},
                "Static": {},
            })),
            entity("block", json!({
                "Transform": {"translation": p(-2.0, 0.5, 0.5), "rotation": [0.0, 31.0, 0.0]},
                "Mesh": {"shape": "cube"},
                "Static": {},
            })),
            entity("hidden", json!({
                "Transform": {"translation": p(-4.0, 0.5, 0.0)},
                "Mesh": {"shape": "cube"},
                "Visibility": {"visible": false},
                "Static": {},
            })),
            entity("mirror", json!({
                "Transform": {"translation": p(3.0, 0.5, 1.0), "scale": [-1.0, 1.0, 1.0]},
                "Mesh": {"shape": "plane"},
                "Fade": {"fade": 0.75, "height_min": t[1] - 0.5},
                "Static": {},
            })),
            entity("tiles", json!({
                "Transform": {"translation": p(-1.0, 0.25, 3.0), "rotation": [0.0, 17.0, 0.0]},
                "MeshGrid": grid,
                "Static": {},
            })),
            entity("shelf", json!({
                "Parent": of(2),
                "Transform": {"translation": [0.0, 2.0, 0.0], "rotation": [15.0, 0.0, 0.0]},
                "MeshGrid": grid,
                "Static": {},
            })),
            entity("crystal", json!({
                "Transform": {"translation": p(2.0, 1.0, -3.0), "rotation": [0.0, 45.0, 0.0]},
                "Mesh": {"shape": {"asset": "meshes/crystal.mesh.yaml"}, "wrap": 0.25},
                "Static": {},
            })),
            entity("beacon", json!({
                "Transform": {"translation": p(-3.0, 0.0, -3.0)},
                "Mesh": {"shape": {"voxel": "voxels/beacon.voxel.yaml"}},
                "Static": {},
            })),
            entity("mover", json!({
                "Transform": {"translation": p(0.0, 3.0, 0.0)},
                "Mesh": {"shape": "cube"},
            })),
        ],
    })
}

/// `scene` as it compares with a fresh one: its static range rebuilt, without what the engine adds
/// after the extract.
fn normalised(mut scene: RenderScene) -> RenderScene {
    normalise_statics(&mut scene);
    scene.debug_lines = Vec::new();
    scene.cull_camera = None;
    scene
}

#[derive(Clone, Default)]
struct Walk(Arc<Mutex<WalkCounts>>);

impl ExtractObserver for Walk {
    fn begin(&mut self, _: ExtractPhase) {}
    fn end(&mut self, _: ExtractPhase) {}
    fn walk(&mut self, counts: WalkCounts) {
        *self.0.lock().unwrap() = counts;
    }
}

fn engine(root: &Path, t: [f32; 3]) -> (Engine, Walk) {
    let mut engine = Engine::builder().project_root(root).build().expect("boots");
    engine
        .load_inline_scene(&block_yaml(&statics_world(t)))
        .expect("the fixture loads");
    let walk = Walk::default();
    engine.set_extract_observer(Some(Box::new(walk.clone())));
    (engine, walk)
}

fn extract(engine: &mut Engine, origin: Vec3) -> RenderScene {
    engine.set_render_origin(origin);
    engine
        .extract_render_scene(VIEWPORT.0, VIEWPORT.1)
        .expect("extracts")
}

/// A kept static scene beside fresh ones, over one engine's world.
struct Kept {
    scenes: StaticScene,
    host: Host,
    fresh: Host,
}

impl Kept {
    fn new(root: &Path) -> Kept {
        Kept {
            scenes: StaticScene::default(),
            host: Host::new(root),
            fresh: Host::new(root),
        }
    }

    /// The kept scene's frame around `origin`, checked against a fresh one.
    fn check(&mut self, engine: &mut Engine, origin: Vec3, what: &str) -> RenderScene {
        let feed = self.scenes.feed(engine.world_mut(), 1, FrameIndex::ZERO);
        let got = self
            .host
            .extract(engine, origin, Some((&mut self.scenes, feed)));
        let expected = self.fresh.extract(engine, origin, None);
        assert!(got.statics.count > 0, "{what}");
        let (got_n, expected_n) = (normalised(got.clone()), normalised(expected));
        assert!(
            got_n == expected_n,
            "{what} around {origin}: {:?}",
            differing(&got_n, &expected_n)
        );
        got
    }
}

#[test]
fn a_moved_kept_scene_equals_a_fresh_extraction() {
    let root = content_root("moved-statics");
    for (world, t) in FAR.into_iter().enumerate() {
        let (mut engine, _) = engine(&root, t);
        step(&mut engine);
        let mut kept = Kept::new(&root);
        let mut first: Option<RenderScene> = None;
        for origin in origins(world) {
            let scene = kept.check(&mut engine, origin, "a move");
            assert!(scene.statics.count >= 12);
            assert!(scene.mesh_assets.len() >= 2);
            let first = first.get_or_insert_with(|| scene.clone());
            // The same set moved, not rebuilt.
            assert_eq!(scene.statics.content, first.statics.content);
            if origin != first.origin {
                assert_ne!(scene.statics.key, first.statics.key);
            }
        }
        // The first scene, still held, was not written over.
        let first = first.expect("four frames");
        let again = Host::new(&root).extract(&engine, first.origin, None);
        assert_eq!(normalised(first).meshes, normalised(again).meshes);
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// A move reclassifies and flattens nothing and copies no static; a quiet frame after it keeps the
/// range, so the renderer stays quiet.
#[test]
fn a_move_keeps_the_static_set_and_a_quiet_frame_after_it_is_quiet() {
    let root = content_root("quiet-statics");
    let (mut engine, walk) = engine(&root, FAR[0]);
    step(&mut engine);
    let built = extract(&mut engine, Vec3::ZERO);
    let moved = extract(&mut engine, Vec3::from(FAR[0]));
    let counts = *walk.0.lock().unwrap();
    assert_eq!(counts.static_instances_flattened, 0);
    assert_eq!(counts.statics_reclassified, 0);
    assert_eq!(counts.static_instances_copied, 0);
    assert_eq!(moved.statics.content, built.statics.content);
    assert_ne!(moved.statics.key, built.statics.key);
    let quiet = extract(&mut engine, Vec3::from(FAR[0]));
    assert_eq!(quiet.statics, moved.statics);
    assert_eq!(
        quiet.meshes.as_slices().0.as_ptr(),
        moved.meshes.as_slices().0.as_ptr(),
        "a quiet frame wrote the static list again"
    );
    let counts = *walk.0.lock().unwrap();
    assert_eq!(counts.static_instances_flattened, 0);
    assert_eq!(counts.static_instances_copied, 0);
    let _ = std::fs::remove_dir_all(&root);
}

/// One change to the world, made between two ticks.
type Change = (&'static str, fn(&mut World, &Named));

struct Named {
    block: EntityId,
    finger: EntityId,
    rig: EntityId,
    mirror: EntityId,
}

fn shift(world: &mut World, id: EntityId, by: f32) {
    let transform = world
        .get_mut::<Transform>(id)
        .expect("alive")
        .expect("it has a Transform");
    transform.translation[0] += by;
    transform.rotation[1] += 11.0;
}

#[test]
fn a_move_in_the_tick_of_a_change_equals_a_fresh_extraction() {
    let changes: [Change; 5] = [
        ("a static moved", |world, named| {
            shift(world, named.block, 0.5);
            shift(world, named.rig, 0.25);
        }),
        ("a static spawned", |world, named| {
            let id = world.spawn();
            let mut transform = *world.get::<Transform>(named.block).unwrap().unwrap();
            transform.translation[2] += 1.5;
            let mesh = world
                .get::<crate::components::Mesh>(named.block)
                .unwrap()
                .unwrap()
                .clone();
            world.insert(id, transform).unwrap();
            world.insert(id, mesh).unwrap();
            world.insert(id, Static {}).unwrap();
        }),
        ("a static despawned", |world, named| {
            world.despawn(named.mirror).unwrap();
        }),
        // A leaf: a group losing it would evict its descendants with a report.
        ("a static lost Static", |world, named| {
            world.remove::<Static>(named.finger).unwrap();
        }),
        ("a static reparented", |world, named| {
            world.insert(named.finger, Parent(named.rig)).unwrap();
        }),
    ];
    let root = content_root("changed-statics");
    for (what, change) in changes {
        let (mut engine, _) = engine(&root, FAR[0]);
        step(&mut engine);
        let named = Named {
            block: entity_named(&engine, "block"),
            finger: entity_named(&engine, "finger"),
            rig: entity_named(&engine, "rig"),
            mirror: entity_named(&engine, "mirror"),
        };
        let mut kept = Kept::new(&root);
        kept.check(&mut engine, Vec3::ZERO, what);
        change(engine.world_mut(), &named);
        step(&mut engine);
        kept.check(&mut engine, Vec3::from(FAR[0]), what);
        // And a move after the change, over the rebuilt set.
        kept.check(&mut engine, Vec3::ZERO, what);
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn moves_between_renders_and_around_the_static_switch_equal_a_fresh_extraction() {
    let root = content_root("switched-statics");
    let (mut engine, _) = engine(&root, FAR[1]);
    step(&mut engine);
    let t = Vec3::from(FAR[1]);
    let mut fresh = Host::new(&root);
    let mut check = |engine: &mut Engine, origin: Vec3, what: &str| {
        let got = normalised(extract(engine, origin));
        let expected = normalised(fresh.extract(engine, origin, None));
        assert!(got == expected, "{what}: {:?}", differing(&got, &expected));
    };
    check(&mut engine, Vec3::ZERO, "built");
    // Two moves with no extraction between them are one.
    engine.set_render_origin(t);
    check(&mut engine, t + Vec3::new(0.0, 1024.0, 0.0), "two moves");
    engine.set_static_scene(false);
    check(&mut engine, t, "a move with the switch off");
    engine.set_static_scene(true);
    check(&mut engine, t + Vec3::new(1024.0, 0.0, 0.0), "switched on");
    check(&mut engine, Vec3::ZERO, "a move after the switch");
    let _ = std::fs::remove_dir_all(&root);
}

/// The picture after a move, drawn by the renderer that drew the one before it, equals a fresh
/// engine's at that origin, drawn with no static buffers at all.
#[test]
fn needs_gpu_the_picture_after_a_move_equals_a_fresh_one() {
    let renderer = match Renderer::new() {
        Ok(renderer) => renderer,
        Err(d) if ludion_core::require_gpu::is_no_adapter(std::slice::from_ref(&d)) => {
            eprintln!("SKIPPED moved statics picture: no GPU adapter");
            return;
        }
        Err(d) => panic!("{d:?}"),
    };
    let root = content_root("moved-picture");
    let size = FrameSize::native(VIEWPORT.0, VIEWPORT.1);
    let draw = |renderer: &Renderer, scene: &RenderScene| {
        renderer.render(scene, size).expect("renders").rgba
    };
    let mut plain = Renderer::new().unwrap_or_else(|d| panic!("{d:?}"));
    let mut renderer = renderer;
    for culling in [true, false] {
        renderer.set_frustum_culling(culling);
        plain.set_frustum_culling(culling);
        for (world, t) in FAR.into_iter().enumerate() {
            let (mut moving, _) = engine(&root, t);
            step(&mut moving);
            for origin in origins(world) {
                let kept = extract(&mut moving, origin);
                let got = draw(&renderer, &kept);
                let (mut still, _) = engine(&root, t);
                step(&mut still);
                let mut scene = extract(&mut still, origin);
                scene.statics = Default::default();
                scene.meshes = scene.meshes.to_vec().into();
                let expected = draw(&plain, &scene);
                let off = got.iter().zip(&expected).filter(|(a, b)| a != b).count();
                assert_eq!(off, 0, "culling {culling}, around {origin}: bytes differ");
                assert!(kept.statics.count > 0);
            }
        }
    }
    let _ = std::fs::remove_dir_all(&root);
}
