//! The render origin as the engine chooses it: no test here sets one.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use ludion_core::ids::EntityId;
use ludion_core::math::glam::Vec3;
use ludion_protocol::Command;
use ludion_protocol::ResponseBody;
use ludion_protocol::command::{EngineRestoreParams, RenderBoundsParams, ViewPose};
use ludion_renderer::{ProbeWorld, RenderScene};

use crate::Engine;
use crate::components::Transform;
use crate::extract::GI_JOINTS;
use crate::extract_observer::{ExtractObserver, ExtractPhase, WalkCounts};
use crate::extract_origin_tests::{
    VIEWPORT, block_yaml, content_root, drive, entity_named, normalise_statics, step,
};
use crate::voxelizer::rasterization_count;

/// Where a camera walking out from the world origin has its origin on one axis.
fn walked_out(at: f32) -> f32 {
    match at {
        at if at <= 768.0 => 0.0,
        at if at <= 1792.0 => 1024.0,
        _ => 2048.0,
    }
}

fn entity(name: &str, components: Value) -> Value {
    json!({"name": name, "components": components})
}

fn camera(at: [f32; 3]) -> Value {
    entity(
        "camera",
        json!({"Transform": {"translation": at}, "Camera": {}}),
    )
}

fn cube(name: &str, at: [f32; 3]) -> Value {
    entity(
        name,
        json!({"Transform": {"translation": at}, "Mesh": {"shape": "cube"}}),
    )
}

fn document(entities: Vec<Value>) -> String {
    block_yaml(&json!({"format": 1, "seed": 1, "entities": entities}))
}

fn boot(root: &Path, source: &str) -> Engine {
    let mut engine = Engine::builder().project_root(root).build().expect("boots");
    engine.load_inline_scene(source).expect("the fixture loads");
    engine.set_render_size(VIEWPORT.0, VIEWPORT.1);
    engine
}

fn extract(engine: &mut Engine) -> RenderScene {
    engine
        .extract_render_scene(VIEWPORT.0, VIEWPORT.1)
        .expect("extracts")
}

/// Puts the camera at `at`.
fn place(engine: &mut Engine, at: [f32; 3]) {
    let id = entity_named(engine, "camera");
    engine
        .world_mut()
        .get_mut::<Transform>(id)
        .unwrap()
        .expect("it has a Transform")
        .translation = at;
}

/// The world position of a frame position, in `f64` so the sum rounds nothing away.
fn world(position: Vec3, origin: Vec3) -> [f64; 3] {
    std::array::from_fn(|i| f64::from(position[i]) + f64::from(origin[i]))
}

fn near(got: [f64; 3], expected: [f32; 3]) -> bool {
    (0..3).all(|i| (got[i] - f64::from(expected[i])).abs() < 1e-4)
}

fn translation(engine: &Engine, id: EntityId) -> [f32; 3] {
    engine
        .world()
        .get::<Transform>(id)
        .unwrap()
        .expect("it has a Transform")
        .translation
}

#[test]
fn origin_follows_a_flying_camera_and_leaves_the_world_alone() {
    let root = content_root("on-flight");
    let entities = vec![
        camera([0.0; 3]),
        cube("home", [1.5, 0.25, -6.0]),
        cube("far", [2400.5, 1800.25, -6.0]),
        cube("between", [1000.5, 750.25, -9.0]),
        cube("mover", [0.5, 0.25, -10.0]),
        entity(
            "lamp",
            json!({"Transform": {"translation": [1200.5, 900.25, -5.0]}, "PointLight": {}}),
        ),
        entity(
            "still",
            json!({
                "Transform": {"translation": [2000.25, 1500.5, -8.0]},
                "Mesh": {"shape": "cube"},
                "Static": {},
            }),
        ),
    ];
    let source = document(entities);
    let (mut drawn, mut blind) = (boot(&root, &source), boot(&root, &source));
    let meshes = ["home", "far", "between", "mover", "still"];
    let mut origins = Vec::new();
    for tick in 1..=600 {
        // 300 m/s at 60 ticks a second.
        for engine in [&mut drawn, &mut blind] {
            drive(engine, "camera", [4.0, 3.0, 0.0], 0.0);
            drive(engine, "mover", [4.0, 3.0, 0.0], 0.0);
            step(engine);
        }
        let scene = extract(&mut drawn);
        let (x, y) = (4.0 * tick as f32, 3.0 * tick as f32);
        assert_eq!(
            scene.origin,
            Vec3::new(walked_out(x), walked_out(y), 0.0),
            "at tick {tick}"
        );
        if origins.last() != Some(&scene.origin) {
            origins.push(scene.origin);
        }
        let eye = translation(&drawn, entity_named(&drawn, "camera"));
        assert!(near(world(scene.camera.position, scene.origin), eye));
        let lamp = translation(&drawn, entity_named(&drawn, "lamp"));
        assert!(near(world(scene.lights[0].position, scene.origin), lamp));
        let got: Vec<[f64; 3]> = scene
            .meshes
            .iter()
            .map(|mesh| world(mesh.model.w_axis.truncate(), scene.origin))
            .collect();
        assert_eq!(got.len(), meshes.len());
        for name in meshes {
            let at = translation(&drawn, entity_named(&drawn, name));
            assert!(
                got.iter().any(|&got| near(got, at)),
                "{name} at tick {tick}: {at:?} in {got:?}"
            );
        }
    }
    // Three cells on x and on y.
    assert_eq!(origins.len(), 5, "{origins:?}");
    assert_eq!(drawn.world_hash().unwrap(), blind.world_hash().unwrap());
    let _ = std::fs::remove_dir_all(&root);
}

/// `scene` as it compares between engines.
fn comparable(mut scene: RenderScene) -> RenderScene {
    normalise_statics(&mut scene);
    if let Some(frozen) = scene.probe_world.take() {
        scene.probe_world = Some(ProbeWorld::new(frozen.scene().clone()));
    }
    scene
}

fn snapshot(engine: &mut Engine) -> Value {
    match engine.execute(Command::EngineSnapshot).unwrap().body {
        ResponseBody::Snapshot { snapshot } => Value::clone(&snapshot),
        other => panic!("expected a snapshot, got {other:?}"),
    }
}

fn restore(engine: &mut Engine, snapshot: Value) {
    engine
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .expect("restores");
}

/// A camera at 700 m keeps a zero origin it walked out with, and has none to keep in a new world.
#[test]
fn origin_of_a_replaced_world_is_chosen_afresh() {
    let root = content_root("on-replaced");
    let at = |x: f32| document(vec![camera([x, 1.0, 0.0]), cube("block", [x, 0.0, -6.0])]);
    std::fs::write(root.join("next.yaml"), at(700.0)).unwrap();
    let cell = Vec3::new(1024.0, 0.0, 0.0);
    let walk_to_700 = |engine: &mut Engine| {
        extract(engine);
        place(engine, [700.0, 1.0, 0.0]);
        assert_eq!(extract(engine).origin, Vec3::ZERO, "a walk keeps zero");
    };
    let zero = |x: f32| boot(&root, &at(x));

    let mut engine = zero(0.0);
    extract(&mut engine);
    place(&mut engine, [30_000.0, 1.0, 0.0]);
    assert_eq!(extract(&mut engine).origin.x, 29.0 * 1024.0, "a teleport");

    let mut engine = zero(0.0);
    walk_to_700(&mut engine);
    engine.load_inline_scene(&at(700.0)).expect("reloads");
    assert_eq!(extract(&mut engine).origin, cell, "a reload");

    let mut engine = zero(0.0);
    walk_to_700(&mut engine);
    engine
        .world_mut()
        .resource_mut::<crate::SceneSwitch>()
        .expect("installed")
        .request("next.yaml", "block", Vec::<EntityId>::new());
    engine.advance_live();
    assert_eq!(extract(&mut engine).origin, cell, "a scene switch");

    let mut engine = zero(0.0);
    walk_to_700(&mut engine);
    let saved = snapshot(&mut engine);
    restore(&mut engine, saved.clone());
    let mut fresh = zero(0.0);
    restore(&mut fresh, saved);
    let restored = extract(&mut engine);
    assert_eq!(restored.origin, cell, "a restore");
    assert!(comparable(restored) == comparable(extract(&mut fresh)));
    let _ = std::fs::remove_dir_all(&root);
}

/// `engine` with a renderer, or `None` on a machine with no GPU adapter.
fn with_gpu(mut engine: Engine) -> Option<Engine> {
    match engine.renderer() {
        Ok(_) => Some(engine),
        Err(d) if ludion_core::require_gpu::is_no_adapter(std::slice::from_ref(&d)) => {
            eprintln!("SKIPPED origin on: no GPU adapter");
            None
        }
        Err(d) => panic!("{d:?}"),
    }
}

fn image(engine: &mut Engine) -> Vec<u8> {
    engine
        .render_image(VIEWPORT.0, VIEWPORT.1, false)
        .expect("renders")
        .rgba
}

#[test]
fn needs_gpu_origin_of_the_main_view_is_shared_with_a_view_10_km_out() {
    let root = content_root("on-view");
    let main = vec![camera([0.0, 1.0, 6.0]), cube("block", [0.0, 1.0, 0.0])];
    let mut far = main.clone();
    far.push(cube("outpost", [10_000.0, 0.0, -5.0]));
    far.push(entity(
        "radar",
        json!({
            "Transform": {"translation": [10_000.0, 20.0, -5.0], "rotation": [-90.0, 0.0, 0.0]},
            "Camera": {},
            "RenderView": {"name": "radar", "size": [64, 64]},
        }),
    ));
    let Some(mut alone) = with_gpu(boot(&root, &document(main))) else {
        return;
    };
    let Some(mut watched) = with_gpu(boot(&root, &document(far))) else {
        return;
    };
    // The scene camera of a world with a view is the one that has no `RenderView`.
    let scene = extract(&mut watched);
    assert_eq!(scene.origin, Vec3::ZERO);
    assert_eq!(scene.views.len(), 1, "the view is extracted");
    assert!(image(&mut watched) == image(&mut alone));
    let _ = std::fs::remove_dir_all(&root);
}

fn bounds(engine: &mut Engine) -> String {
    let params = RenderBoundsParams::default();
    format!("{:?}", engine.render_bounds(&params).expect("bounds"))
}

#[test]
fn origin_bounds_asked_in_the_tick_of_a_move_agree_and_change_nothing() {
    let root = content_root("on-bounds");
    let source = document(vec![
        camera([0.0, 1.0, 6.0]),
        cube("block", [900.3, 1.7, -3.1]),
    ]);
    let (mut asked, mut never) = (boot(&root, &source), boot(&root, &source));
    for engine in [&mut asked, &mut never] {
        extract(engine);
        place(engine, [900.0, 1.0, 6.0]);
        step(engine);
    }
    let before = bounds(&mut asked);
    let got = extract(&mut asked);
    assert_eq!(got.origin, Vec3::new(1024.0, 0.0, 0.0));
    assert!(comparable(got) == comparable(extract(&mut never)));
    assert_eq!(bounds(&mut asked), before, "what the frame drew");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn origin_follows_the_free_camera_of_the_stream_and_returns() {
    let root = content_root("on-free");
    let source = document(vec![camera([0.0, 1.0, 6.0]), cube("block", [0.0; 3])]);
    let mut engine = boot(&root, &source);
    let stream = |engine: &mut Engine| engine.extract_present_scene().expect("extracts").0.origin;
    assert_eq!(stream(&mut engine), Vec3::ZERO);
    engine.set_view_override(Some(ViewPose {
        translation: [20_000.0, 50.0, -20_000.0],
        rotation: [0.0; 3],
        fov_y_deg: None,
    }));
    assert_eq!(stream(&mut engine), Vec3::new(20_480.0, 0.0, -20_480.0));
    engine.set_view_override(None);
    assert_eq!(stream(&mut engine), Vec3::ZERO);
    let _ = std::fs::remove_dir_all(&root);
}

/// A scene file 10 km out with a probe, a cube and the camera.
fn far_scene_file(root: &Path) -> PathBuf {
    let path = root.join("far.yaml");
    std::fs::write(
        &path,
        document(vec![
            camera([10_240.0, 1.5, -10_234.0]),
            cube("block", [10_240.5, 0.5, -10_240.0]),
            entity(
                "probe",
                json!({
                    "Transform": {"translation": [10_237.25, 1.0, -10_240.0]},
                    "ReflectionProbe": {},
                }),
            ),
        ]),
    )
    .unwrap();
    path
}

#[test]
fn origin_is_not_in_the_numbers_bounds_reports_10_km_out() {
    let root = content_root("on-numbers");
    let path = far_scene_file(&root);
    let mut engine = boot(&root, &std::fs::read_to_string(&path).unwrap());
    assert_eq!(
        extract(&mut engine).origin,
        Vec3::new(10_240.0, 0.0, -10_240.0)
    );
    let block = entity_named(&engine, "block");
    let (_, entities) = engine
        .render_bounds(&RenderBoundsParams::default())
        .expect("bounds");
    let got = entities.iter().find(|e| e.entity == block).expect("listed");
    assert_eq!(got.world_aabb.min, [10_240.0, 0.0, -10_240.5]);
    assert_eq!(got.world_aabb.max, [10_241.0, 1.0, -10_239.5]);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn needs_gpu_origin_is_not_in_the_numbers_a_probe_dump_reports_10_km_out() {
    let root = content_root("on-dump");
    let path = far_scene_file(&root);
    let registry = crate::components::builtin_registry();
    let dumped = crate::render_probe_dump(
        &registry,
        &path,
        ludion_renderer::FrameSize::native(64, 64),
        &crate::QualitySetting::full(),
        &[],
    );
    match dumped {
        Ok(outcome) => assert_eq!(outcome.probes[0].position, [10_237.25, 1.0, -10_240.0]),
        Err(d) if ludion_core::require_gpu::is_no_adapter(&d) => {
            eprintln!("SKIPPED origin on: no GPU adapter");
        }
        Err(d) => panic!("{d:?}"),
    }
    let _ = std::fs::remove_dir_all(&root);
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

#[test]
fn origin_stays_put_and_moves_nothing_on_a_quiet_frame_far_out() {
    let root = content_root("on-quiet");
    let source = document(vec![
        camera([50_000.0, 1.0, 6.0]),
        entity(
            "block",
            json!({
                "Transform": {"translation": [50_000.0, 1.0, 0.0]},
                "Mesh": {"shape": "cube"},
                "Static": {},
            }),
        ),
    ]);
    let mut engine = boot(&root, &source);
    let walk = Walk::default();
    engine.set_extract_observer(Some(Box::new(walk.clone())));
    let first = extract(&mut engine);
    step(&mut engine);
    let quiet = extract(&mut engine);
    assert_eq!(quiet.origin, first.origin);
    assert_eq!(quiet.statics, first.statics);
    assert_eq!(
        quiet.meshes.as_slices().0.as_ptr(),
        first.meshes.as_slices().0.as_ptr(),
        "a quiet frame wrote the static list again"
    );
    let counts = *walk.0.lock().unwrap();
    assert_eq!(counts.statics_reclassified, 0);
    assert_eq!(counts.static_instances_flattened, 0);
    assert_eq!(counts.static_instances_copied, 0);
    let _ = std::fs::remove_dir_all(&root);
}

/// A still figure reaching with an IK arm, a metre cube in that hand, in a GI volume.
fn holding(at: f32, reaching: bool) -> String {
    let p = |x: f32, y: f32, z: f32| json!([x + at, y, z - at]);
    let mut figure = json!({
        "Transform": {"translation": p(0.0, 1.0, 0.0), "scale": [0.125, 0.125, 0.125]},
        "Mesh": {"shape": {"assembly": "voxels/humanoid-grounded.assembly.yaml"}},
    });
    if reaching {
        figure["IkTargets"] = json!({"targets": {
            "hand_r": {"point": p(1.3, 1.7, 0.9), "weight": 1.0},
        }});
    }
    let slab = |name: &str, position: Value, scale: [f32; 3]| {
        entity(
            name,
            json!({
                "Transform": {"translation": position, "scale": scale},
                "Mesh": {"shape": "cube"},
                "Static": {},
            }),
        )
    };
    document(vec![
        entity(
            "camera",
            json!({
                "Transform": {"translation": p(0.3, 3.1, 8.7), "rotation": [-16.0, 0.0, 0.0]},
                "Camera": {},
            }),
        ),
        entity(
            "gi",
            json!({"GiVolume": {"cell_size": 0.5, "probe_spacing": 2.0, "bounce": 0.5}}),
        ),
        entity(
            "sun",
            json!({"DirectionalLight": {"direction": [0.4, -1.0, -0.3]}}),
        ),
        slab("floor", p(0.1, -0.5, 0.2), [12.0, 1.0, 12.0]),
        slab("wall", p(-5.3, 1.6, 0.4), [0.5, 3.2, 10.0]),
        entity("figure", figure),
        entity(
            "item",
            json!({
                "Parent": {"index": 5, "generation": 0},
                "Transform": {"translation": [0.0, -6.0, 0.0], "scale": [8.0, 8.0, 8.0]},
                "ParentJoint": {"joint": "lower-arm-r"},
                "Mesh": {"shape": "cube"},
            }),
        ),
    ])
}

/// GI reads the arm solved around the world origin whatever the frame's is: no move voxelises or
/// bakes.
#[test]
fn needs_gpu_origin_moves_past_a_still_ik_held_item_without_a_rebake() {
    let root = content_root("on-held");
    for (at, reaching) in [(0.0, true), (0.0, false), (10_000.3, true)] {
        let Some(mut engine) = with_gpu(boot(&root, &holding(at, reaching))) else {
            return;
        };
        if reaching {
            let posed = extract(&mut engine).voxel.expect("a grid").hash;
            let rest = extract(&mut boot(&root, &holding(at, false)));
            assert_ne!(posed, rest.voxel.expect("a grid").hash, "IK poses the item");
        }
        image(&mut engine);
        let mut origins = vec![extract(&mut engine).origin];
        for flown in [600.3, 900.7, 2000.1, 900.7, 0.3] {
            let rasterized = rasterization_count();
            place(&mut engine, [at + flown, 3.1, 8.7 - at]);
            step(&mut engine);
            let scene = extract(&mut engine);
            let voxelised = rasterization_count() - rasterized;
            origins.push(scene.origin);
            let baked = engine
                .renderer()
                .expect("a renderer")
                .read_gi_probes(&scene)
                .expect("reads")
                .expect("the scene has GI")
                .bake_cached;
            let case = format!("at {at} + {flown}, origin {}, IK {reaching}", scene.origin);
            assert!(baked, "rebaked {case}");
            assert_eq!(voxelised, 0, "voxelisations {case}");
            image(&mut engine);
        }
        origins.dedup();
        assert!(origins.len() >= 4, "{origins:?}");
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// A figure reaching with an IK arm, a metre cube in that hand, in a 24 m GI volume of 0.25 m cells.
pub(crate) fn reaching_item_scene() -> String {
    let slab = |name: &str, at: [f32; 3], scale: [f32; 3]| {
        entity(
            name,
            json!({
                "Transform": {"translation": at, "scale": scale},
                "Mesh": {"shape": "cube"},
                "Static": {},
            }),
        )
    };
    document(vec![
        entity(
            "camera",
            json!({"Transform": {"translation": [0.3, 3.1, 8.7], "rotation": [-16.0, 0.0, 0.0]}, "Camera": {}}),
        ),
        entity(
            "gi",
            json!({"GiVolume": {"cell_size": 0.25, "probe_spacing": 1.0, "bounce": 0.5}}),
        ),
        entity(
            "sun",
            json!({"DirectionalLight": {"direction": [0.4, -1.0, -0.3]}}),
        ),
        slab("floor", [0.1, -0.5, 0.2], [24.0, 1.0, 24.0]),
        slab("wall", [-11.3, 2.6, 0.4], [0.5, 5.2, 20.0]),
        entity(
            "figure",
            json!({
                "Transform": {"translation": [0.0, 1.0, 0.0], "scale": [0.125, 0.125, 0.125]},
                "Mesh": {"shape": {"assembly": "voxels/humanoid-grounded.assembly.yaml"}},
                "IkTargets": {"targets": {"hand_r": {"point": [1.3, 1.7, 0.9], "weight": 1.0}}},
            }),
        ),
        entity(
            "item",
            json!({
                "Parent": {"index": 5, "generation": 0},
                "Transform": {"translation": [0.0, -6.0, 0.0], "scale": [8.0, 8.0, 8.0]},
                "ParentJoint": {"joint": "lower-arm-r"},
                "Mesh": {"shape": "cube"},
            }),
        ),
    ])
}

#[test]
fn needs_gpu_origin_moves_far_past_an_ik_held_item_voxelise_nothing() {
    let root = content_root("on-held-far");
    let Some(mut engine) = with_gpu(boot(&root, &reaching_item_scene())) else {
        return;
    };
    let item = entity_named(&engine, "item");
    let joint = || {
        GI_JOINTS.with_borrow(|joints| {
            let (_, posed) = joints.iter().find(|(id, _)| *id == item).expect("posed");
            posed.cols.map(|col| col.map(f32::to_bits))
        })
    };
    image(&mut engine);
    let at_zero = joint();
    for (eye, origin) in [
        ([900.3, 3.1, 8.7], [1024.0, 0.0, 0.0]),
        ([0.3, 3.1, 8.7], [0.0, 0.0, 0.0]),
        ([900.3, 3.1, 8.7], [1024.0, 0.0, 0.0]),
        ([10_240.3, 3.1, 8.7], [10_240.0, 0.0, 0.0]),
        ([11_264.3, 3.1, 8.7], [11_264.0, 0.0, 0.0]),
        ([10_240.3, 3.1, 8.7], [10_240.0, 0.0, 0.0]),
        ([10_240.3, 900.7, 8.7], [10_240.0, 1024.0, 0.0]),
    ] {
        let rasterized = rasterization_count();
        place(&mut engine, eye);
        step(&mut engine);
        let scene = extract(&mut engine);
        assert_eq!(scene.origin, Vec3::from(origin), "camera at {eye:?}");
        let voxelised = rasterization_count() - rasterized;
        assert_eq!(voxelised, 0, "voxelisations at origin {}", scene.origin);
        assert_eq!(joint(), at_zero, "the GI joint at origin {}", scene.origin);
        let baked = engine
            .renderer()
            .expect("a renderer")
            .read_gi_probes(&scene)
            .expect("reads")
            .expect("the scene has GI")
            .bake_cached;
        assert!(baked, "rebaked at origin {}", scene.origin);
        image(&mut engine);
    }
    let _ = std::fs::remove_dir_all(&root);
}
