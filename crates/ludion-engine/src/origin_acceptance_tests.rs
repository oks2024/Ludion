//! A scene far from the world origin looks like the same scene at zero, and a flight across an
//! origin cell shows no step.
//!
//! Set `LUDION_LARGE_WORLD_OUT` to a folder to keep the pictures.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use ludion_core::math::glam::Vec3;
use ludion_renderer::{
    AntiAliasing, BlendData, FrameSize, RenderScale, RenderScene, RenderedImage, blend,
};
use ludion_scene::Scene;
use ludion_testkit::golden::{DEFAULT_SSIM_THRESHOLD, compare_png_bytes};

use crate::components::Transform;
use crate::extract_origin_tests::{block_yaml, content_root, drive, entity_named, step};
use crate::origin_pattern_tests::terrain_files;
use crate::{Engine, QualitySetting};

/// Far along x and z, at the extent, and high up.
const DISTANCES: [[f32; 3]; 3] = [
    [10_240.0, 0.0, -10_240.0],
    [51_200.0, 0.0, 51_200.0],
    [0.0, 10_240.0, 0.0],
];

const SIZE: (u32, u32) = (960, 540);

/// What a scene adds to its document before it is moved.
#[derive(Clone, Copy, PartialEq)]
enum Extra {
    None,
    /// The camera becomes the child of a turned rig.
    ParentedCamera,
    /// A swung blade leaving a trail, beside the particles.
    Trail,
}

/// `(gallery scene, ticks before the picture, what is added)`. A cascaded sun is not among them: its
/// texel grids are anchored to the world, so a moved scene samples them at another phase, here as
/// after a move of a few metres. `origin_pattern_tests` compares it in one place under two origins,
/// and the flights below cross a cell under it.
const SCENES: [(&str, u32, Extra); 10] = [
    ("local-shadows", 0, Extra::ParentedCamera),
    ("sun-shadows", 0, Extra::None),
    ("decals", 0, Extra::None),
    ("ground-marker-clip", 2, Extra::None),
    ("fog-sprites", 0, Extra::None),
    ("terrain-valley", 0, Extra::None),
    ("skinned-ik-slope", 30, Extra::None),
    ("particles-lit", 0, Extra::Trail),
    ("probe-rooms", 0, Extra::None),
    ("gi-interior", 0, Extra::None),
];

/// The components that place an entity in the world, so a root without a `Transform` needs one.
const SPATIAL: [&str; 14] = [
    "Mesh",
    "Sprite",
    "Tilemap",
    "Camera",
    "PointLight",
    "SpotLight",
    "DirectionalLight",
    "ParticleEmitter",
    "Text",
    "Terrain",
    "ReflectionProbe",
    "Decal",
    "GroundMarker",
    "Collider",
];

fn component<'a>(scene: &'a mut Scene, entity: usize, name: &str) -> Option<&'a mut Value> {
    scene.entities[entity]
        .components
        .iter_mut()
        .find(|(n, _)| n == name)
        .map(|(_, value)| value)
}

fn triple(value: Option<&Value>) -> [f32; 3] {
    value.map_or([0.0; 3], |v| {
        std::array::from_fn(|i| v[i].as_f64().expect("a number") as f32)
    })
}

/// On the 1/256 m grid, where adding any of [`DISTANCES`] is exact: the near and the far scene
/// then place everything alike, and a difference is the renderer's, not f32's.
fn on_grid(value: f32) -> f32 {
    (value * 256.0).round() / 256.0
}

fn moved_triple(value: Option<&Value>, t: [f32; 3]) -> Value {
    let v = triple(value).map(on_grid);
    json!([v[0] + t[0], v[1] + t[1], v[2] + t[2]])
}

fn moved_number(value: Option<&Value>, t: f32) -> Value {
    json!(on_grid(value.map_or(0.0, |v| v.as_f64().expect("a number") as f32)) + t)
}

/// Every root and every absolute world value of `scene`, moved by `t`.
fn translate(scene: &mut Scene, t: [f32; 3]) {
    for i in 0..scene.entities.len() {
        assert!(scene.entities[i].instance.is_none(), "a prefab instance");
        let has = |name: &str| scene.entities[i].components.iter().any(|(n, _)| n == name);
        let root = !has("Parent") && (has("Transform") || SPATIAL.iter().any(|s| has(s)));
        if root && !has("Transform") {
            scene.entities[i]
                .components
                .push(("Transform".to_string(), json!({})));
        }
        if root {
            let transform = component(scene, i, "Transform").expect("present");
            transform["translation"] = moved_triple(transform.get("translation"), t);
        }
        if let Some(ik) = component(scene, i, "IkTargets") {
            for target in ik["targets"].as_object_mut().expect("targets").values_mut() {
                if target.get("point").is_some() {
                    target["point"] = moved_triple(target.get("point"), t);
                }
            }
        }
        if let Some(post) = component(scene, i, "PostProcess")
            && post.get("fog_density").is_some()
        {
            post["fog_height"] = moved_number(post.get("fog_height"), t[1]);
        }
        if let Some(environment) = component(scene, i, "Environment")
            && let Some(clouds) = environment.get_mut("clouds")
        {
            clouds["altitude"] = moved_number(clouds.get("altitude"), t[1]);
        }
        if let Some(emitter) = component(scene, i, "ParticleEmitter")
            && emitter.get("floor").is_some()
        {
            emitter["floor"] = moved_number(emitter.get("floor"), t[1]);
        }
        if let Some(fade) = component(scene, i, "Fade")
            && fade.get("height_min").is_some()
        {
            fade["height_min"] = moved_number(fade.get("height_min"), t[1]);
        }
    }
}

fn scene_entity(name: &str, components: Vec<(&str, Value)>) -> ludion_scene::SceneEntity {
    ludion_scene::SceneEntity {
        name: Some(name.to_string()),
        components: components
            .into_iter()
            .map(|(n, v)| (n.to_string(), v))
            .collect(),
        ..Default::default()
    }
}

fn entity_ref(index: usize) -> Value {
    json!({"index": index, "generation": 0})
}

fn add(scene: &mut Scene, extra: Extra) {
    let next = scene.entities.len();
    match extra {
        Extra::None => {}
        Extra::ParentedCamera => {
            let camera = (0..next)
                .find(|&i| component(scene, i, "Camera").is_some())
                .expect("a camera");
            let transform = component(scene, camera, "Transform").expect("placed");
            let at = triple(transform.get("translation"));
            transform["translation"] = json!([0.0, 0.25, 0.0]);
            scene.entities.push(scene_entity(
                "rig",
                vec![(
                    "Transform",
                    json!({"translation": [at[0], at[1] - 0.25, at[2]], "rotation": [0.0, 6.0, 0.0]}),
                )],
            ));
            scene.entities[camera]
                .components
                .push(("Parent".to_string(), entity_ref(next)));
        }
        Extra::Trail => {
            scene.entities.push(scene_entity(
                "pivot",
                vec![("Transform", json!({"translation": [0.0, 1.0, 1.0]}))],
            ));
            scene.entities.push(scene_entity(
                "sword",
                vec![
                    ("Parent", entity_ref(next)),
                    (
                        "Transform",
                        json!({"translation": [0.0, 0.0, -0.75], "scale": [0.125, 0.125, 0.5]}),
                    ),
                    ("Mesh", json!({"shape": "cube"})),
                    (
                        "Trail",
                        json!({
                            "tip": entity_ref(next + 2), "base": entity_ref(next + 3),
                            "life": 1.0, "color": [4.0, 1.5, 0.25, 1.0],
                        }),
                    ),
                ],
            ));
            for (name, z) in [("tip", -2.0), ("base", -0.5)] {
                scene.entities.push(scene_entity(
                    name,
                    vec![
                        ("Parent", entity_ref(next + 1)),
                        ("Transform", json!({"translation": [0.0, 0.0, z]})),
                    ],
                ));
            }
            // On the base socket. The history holds world-space f32 points (about 1 mm apart at
            // 10 km), and on the tip's path that rounding flips a few HDR pixels on the ribbon's
            // head edge, enough to fail that tile against the near frame.
            scene.entities.push(scene_entity(
                "ribbon",
                vec![(
                    "Trail",
                    json!({
                        "tip": entity_ref(next + 3), "width": 0.25, "end_width": 0.0,
                        "life": 1.0, "color": [0.25, 1.5, 4.0, 1.0],
                        "end_color": [0.25, 0.25, 1.0, 0.0],
                    }),
                )],
            ));
        }
    }
}

fn boot(root: &Path) -> Option<Engine> {
    let mut engine = Engine::builder()
        .components(crate::trail::register)
        .project_root(root)
        .build()
        .expect("boots");
    match engine.renderer() {
        Ok(_) => Some(engine),
        Err(d) if ludion_core::require_gpu::is_no_adapter(std::slice::from_ref(&d)) => {
            eprintln!("SKIPPED large world: no GPU adapter");
            None
        }
        Err(d) => panic!("{d:?}"),
    }
}

struct Shot {
    png: Vec<u8>,
    rgba: Vec<u8>,
    /// Zero also where the path drawn through does not say.
    origin: Vec3,
}

/// The gallery scene `name` moved by `t`, drawn with the origin the engine chooses, or with `held`.
fn shot(
    root: &Path,
    (name, ticks, extra): (&str, u32, Extra),
    t: [f32; 3],
    held: Option<Vec3>,
) -> Option<Shot> {
    let mut engine = boot(root)?;
    let source = std::fs::read_to_string(root.join(format!("{name}.yaml"))).expect("the scene");
    let mut scene = ludion_scene::parse(&source).expect("parses");
    add(&mut scene, extra);
    translate(&mut scene, t);
    let source = ludion_scene::emit(&scene, engine.registry());
    engine
        .load_inline_scene(&source)
        .unwrap_or_else(|d| panic!("{name}: {d:?}"));
    engine.set_render_size(SIZE.0, SIZE.1);
    if let Some(origin) = held {
        engine.set_render_origin(origin);
    }
    for _ in 0..ticks {
        step(&mut engine);
    }
    if extra == Extra::Trail {
        for _ in 0..12 {
            drive(&mut engine, "pivot", [0.0; 3], 8.0);
            step(&mut engine);
        }
    }
    let drawn = engine
        .extract_render_scene(SIZE.0, SIZE.1)
        .expect("extracts");
    assert!(extra != Extra::Trail || !drawn.trails.is_empty(), "a trail");
    let image = engine.render_image(SIZE.0, SIZE.1, false).expect("renders");
    Some(Shot {
        png: image.encode_png().expect("encodes"),
        rgba: image.rgba,
        origin: drawn.origin,
    })
}

/// Saves `png` when pictures are asked for.
fn keep(name: &str, png: &[u8]) {
    if let Ok(dir) = std::env::var("LUDION_LARGE_WORLD_OUT") {
        std::fs::write(PathBuf::from(dir).join(format!("{name}.png")), png).expect("writes");
    }
}

/// Prints how `moved` differs from `still` and says whether it passes the golden gate.
fn same(label: &str, still: &Shot, moved: &Shot) -> bool {
    let report =
        compare_png_bytes(&still.png, &moved.png, DEFAULT_SSIM_THRESHOLD).expect("two PNGs");
    let largest = still
        .rgba
        .iter()
        .zip(&moved.rgba)
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap_or(0);
    let off = still
        .rgba
        .chunks_exact(4)
        .zip(moved.rgba.chunks_exact(4))
        .filter(|(a, b)| a != b)
        .count();
    println!(
        "{label}: SSIM {:.6}, largest difference {largest}, {off} pixels differ, gate {}",
        report.ssim.expect("one size"),
        if report.pass { "passes" } else { "FAILS" },
    );
    if !report.pass {
        println!("  {}", report.summary);
    }
    report.pass
}

#[test]
fn needs_gpu_large_world_far_scenes_draw_like_near_ones() {
    let root = content_root("large-far");
    let mut failed = Vec::new();
    for scene in SCENES {
        let Some(still) = shot(&root, scene, [0.0; 3], None) else {
            return;
        };
        assert_eq!(still.origin, Vec3::ZERO, "{}", scene.0);
        keep(&format!("{}-near", scene.0), &still.png);
        for (i, t) in DISTANCES.into_iter().enumerate() {
            let moved = shot(&root, scene, t, None).expect("a renderer");
            assert_ne!(moved.origin, Vec3::ZERO, "{} at {t:?}", scene.0);
            keep(&format!("{}-{i}", scene.0), &moved.png);
            if !same(&format!("{} at {t:?}", scene.0), &still, &moved) {
                failed.push(format!("{} at {t:?}", scene.0));
            }
        }
    }
    assert!(failed.is_empty(), "far differs from near: {failed:?}");
    let _ = std::fs::remove_dir_all(&root);
}

/// The control of the test above: without the render origin the same comparison fails.
#[test]
fn needs_gpu_large_world_far_scene_differs_without_an_origin() {
    let root = content_root("large-control");
    let scene = ("decals", 0, Extra::None);
    let Some(still) = shot(&root, scene, [0.0; 3], None) else {
        return;
    };
    let moved = shot(&root, scene, DISTANCES[1], Some(Vec3::ZERO)).expect("a renderer");
    keep("control", &moved.png);
    assert!(
        !same("decals, origin held at zero", &still, &moved),
        "the comparison cannot fail"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// The gallery scene `name` moved by `t`, written beside the original.
fn moved_file(root: &Path, name: &str, t: [f32; 3]) -> (PathBuf, Scene) {
    let source = std::fs::read_to_string(root.join(format!("{name}.yaml"))).expect("the scene");
    let mut scene = ludion_scene::parse(&source).expect("parses");
    translate(&mut scene, t);
    let file = root.join(format!("moved-{name}.yaml"));
    std::fs::write(
        &file,
        ludion_scene::emit(&scene, &crate::builtin_registry()),
    )
    .expect("writes");
    (file, scene)
}

fn shot_of(image: &RenderedImage) -> Shot {
    Shot {
        png: image.encode_png().expect("encodes"),
        rgba: image.rgba.clone(),
        origin: Vec3::ZERO,
    }
}

/// What `ludion render` draws of the gallery scene `name` moved by `t`; `None` without a GPU.
fn headless(root: &Path, name: &str, t: [f32; 3]) -> Option<Shot> {
    let (file, _) = moved_file(root, name, t);
    let size = FrameSize::native(SIZE.0, SIZE.1);
    let image = match crate::render_scene(&file, size, false) {
        Ok(outcome) => outcome.image,
        Err(d) if ludion_core::require_gpu::is_no_adapter(&d) => {
            eprintln!("SKIPPED large world: no GPU adapter");
            return None;
        }
        Err(d) => panic!("{name}: {d:?}"),
    };
    Some(shot_of(&image))
}

/// The headless renderer of a scene file, which builds no engine, places around an origin too.
#[test]
fn needs_gpu_large_world_headless_render_draws_far_like_near() {
    let root = content_root("large-headless");
    let mut failed = Vec::new();
    for name in [
        "decals",
        "local-shadows",
        "fog-sprites",
        "probe-rooms",
        "gi-interior",
    ] {
        let Some(still) = headless(&root, name, [0.0; 3]) else {
            return;
        };
        let moved = headless(&root, name, DISTANCES[1]).expect("a renderer");
        keep(&format!("headless-{name}-near"), &still.png);
        keep(&format!("headless-{name}-far"), &moved.png);
        if !same(&format!("headless {name} at 50 km"), &still, &moved) {
            failed.push(name);
        }
    }
    assert!(failed.is_empty(), "far differs from near: {failed:?}");
    let _ = std::fs::remove_dir_all(&root);
}

/// The two contact sheets, `ludion render --sweep` and `--steps`, extract on their own.
#[test]
fn needs_gpu_large_world_headless_sheets_draw_far_like_near() {
    let root = content_root("large-sheets");
    let sheets = |t: [f32; 3]| {
        let (file, mut scene) = moved_file(&root, "decals", t);
        let post = (0..scene.entities.len())
            .find(|&i| component(&mut scene, i, "PostProcess").is_some())
            .expect("a PostProcess");
        let pointer = format!("/entities/{post}/components/PostProcess/ssr");
        let scale = RenderScale::NATIVE;
        let sweep =
            crate::render_sweep_sheet(&file, &[], &pointer, &[json!(1.0)], SIZE.0, SIZE.1, scale);
        let strip = crate::render_frame_strip(&file, &[], &[2], SIZE.0, SIZE.1, scale);
        match (sweep, strip) {
            (Ok(sweep), Ok(strip)) => Some([shot_of(&sweep.image), shot_of(&strip.image)]),
            (Err(d), _) | (_, Err(d)) if ludion_core::require_gpu::is_no_adapter(&d) => {
                eprintln!("SKIPPED large world: no GPU adapter");
                None
            }
            (sweep, strip) => panic!("{:?} {:?}", sweep.err(), strip.err()),
        }
    };
    let Some(still) = sheets([0.0; 3]) else {
        return;
    };
    let moved = sheets(DISTANCES[1]).expect("a renderer");
    let sweep = same("sweep sheet at 50 km", &still[0], &moved[0]);
    let strip = same("frame strip at 50 km", &still[1], &moved[1]);
    assert!(sweep && strip, "a sheet differs far from the origin");
    let _ = std::fs::remove_dir_all(&root);
}

/// A `RenderView` has its own camera, extracted with the frame and relative to the same origin.
#[test]
fn needs_gpu_large_world_headless_views_draw_far_like_near() {
    let root = content_root("large-views");
    let mut failed = Vec::new();
    for name in ["render-view-radar", "render-view-portrait"] {
        let views = |t: [f32; 3]| {
            let (file, _) = moved_file(&root, name, t);
            let size = FrameSize::native(SIZE.0, SIZE.1);
            let registry = crate::builtin_registry();
            let quality = QualitySetting::full();
            let aa = AntiAliasing::Off;
            match crate::render_scene_views(&registry, &file, size, &quality, &[], 0, None, aa) {
                Ok(out) => Some(
                    std::iter::once(("frame".to_string(), shot_of(&out.frame)))
                        .chain(
                            out.views
                                .iter()
                                .map(|(n, image)| (n.clone(), shot_of(image))),
                        )
                        .collect::<Vec<_>>(),
                ),
                Err(d) if ludion_core::require_gpu::is_no_adapter(&d) => {
                    eprintln!("SKIPPED large world: no GPU adapter");
                    None
                }
                Err(d) => panic!("{name}: {d:?}"),
            }
        };
        let Some(still) = views([0.0; 3]) else {
            return;
        };
        let moved = views(DISTANCES[1]).expect("a renderer");
        assert!(still.len() > 1, "{name} renders a view");
        for ((label, near), (_, far)) in still.iter().zip(&moved) {
            if !same(&format!("{name} {label} at 50 km"), near, far) {
                failed.push(format!("{name} {label}"));
            }
        }
    }
    assert!(failed.is_empty(), "far differs from near: {failed:?}");
    let _ = std::fs::remove_dir_all(&root);
}

/// Metres a tick at 300 m/s.
const SPEED: f32 = 5.0;
const TICKS: usize = 60;
const FLIGHT_SIZE: (u32, u32) = (480, 270);
const ALPHAS: [f32; 2] = [0.25, 0.75];

/// Fixed scenery along a flight from `from` in the direction `along`: a wall ahead of the camera,
/// and every 12 m a polished ledge with a box on it, decals, lamps, over terrain, under clouds, in
/// rain and fog.
fn corridor(from: Vec3, along: Vec3) -> Value {
    let entity = |name: String, components: Value| json!({"name": name, "components": components});
    let at = |s: f32, x: f32, y: f32, z: f32| {
        let p = from + along * s + Vec3::new(x, y, z);
        json!([p.x, p.y, p.z])
    };
    // Narrow enough across the path that sky and cloud show past it.
    let length = 420.0;
    let wall: [f32; 3] = std::array::from_fn(|i| (along[i].abs() * length).max(36.0));
    let mut entities = vec![
        entity(
            "camera".into(),
            json!({"Transform": {"translation": at(0.0, 0.0, 0.0, 0.0), "rotation": [-12.0, 0.0, 0.0]}, "Camera": {}}),
        ),
        entity(
            "sky".into(),
            json!({"Environment": {"clouds": {
                "cover": 0.55, "scale": 140.0, "softness": 1.0, "altitude": from.y + 500.0,
            }}}),
        ),
        entity(
            "sun".into(),
            json!({
                "Transform": {"translation": at(0.0, 0.0, 0.0, 0.0)},
                "DirectionalLight": {"direction": [0.35, -0.7, -0.5], "shadow_distance": 120.0, "cascades": 2, "shadow_far": 300.0},
            }),
        ),
        entity(
            "post".into(),
            json!({"PostProcess": {
                "ssr": 1.0, "fog_density": 0.004, "fog_height": from.y, "fog_height_falloff": 0.02,
            }}),
        ),
        json!({"name": "weather", "presentation": true, "components": {"Rain": {
            "density": 0.3, "splashes": 1.0, "ripples": 1.0, "wetness": 0.6,
            "color": [0.85, 0.9, 1.0, 0.8],
        }}}),
        entity(
            "wall".into(),
            json!({
                "Transform": {"translation": at(150.0, 0.0, -14.0, -48.0), "scale": [wall[0], wall[1], 1.0]},
                "Mesh": {"shape": "cube", "color": [0.42, 0.4, 0.38, 1.0]},
            }),
        ),
        entity(
            "ground".into(),
            json!({
                // Under the camera where the origin moves.
                "Transform": {"translation": at(150.0, 0.0, -24.0, -30.0)},
                "Terrain": {"source": "terrain/pattern.terrain.yaml"},
            }),
        ),
    ];
    for k in -4..30_i32 {
        let s = k as f32 * 12.0;
        let shade = 0.25 + 0.1 * (k.rem_euclid(5) as f32);
        entities.push(entity(
            format!("ledge-{k}"),
            json!({
                "Transform": {"translation": at(s, 0.0, -8.0, -24.0), "scale": [9.0, 0.5, 14.0]},
                "Mesh": {"shape": "cube", "color": [0.2, 0.22, 0.26, 1.0], "roughness": 0.08, "metallic": 0.8},
            }),
        ));
        entities.push(entity(
            format!("box-{k}"),
            json!({
                "Transform": {"translation": at(s, -2.0, -5.75, -26.0), "rotation": [0.0, 30.0, 0.0], "scale": [3.0, 4.0, 3.0]},
                "Mesh": {"shape": "cube", "color": [shade, 0.35, 0.6 - shade * 0.5, 1.0]},
            }),
        ));
        entities.push(entity(
            format!("decal-{k}"),
            json!({
                "Transform": {"translation": at(s, 2.0, -7.75, -20.0), "scale": [4.0, 1.0, 4.0]},
                "Decal": {"color": [0.9, 0.2, 0.1, 0.9]},
            }),
        ));
        if k.rem_euclid(3) == 0 {
            entities.push(entity(
                format!("lamp-{k}"),
                json!({
                    "Transform": {"translation": at(s, 3.0, -2.0, -22.0)},
                    "PointLight": {"intensity": 30.0, "range": 20.0, "color": [1.0, 0.7, 0.35], "cast_shadows": true},
                }),
            ));
        }
    }
    json!({"format": 1, "seed": 1, "entities": entities})
}

type Tick = (RenderScene, BlendData);

fn fly(engine: &mut Engine, to: Vec3) -> Tick {
    let camera = entity_named(engine, "camera");
    engine
        .world_mut()
        .get_mut::<Transform>(camera)
        .unwrap()
        .expect("placed")
        .translation = to.to_array();
    step(engine);
    engine.extract_present_scene().expect("extracts")
}

fn draw(engine: &mut Engine, scene: &RenderScene) -> RenderedImage {
    engine
        .renderer()
        .expect("a renderer")
        .render(scene, FrameSize::native(FLIGHT_SIZE.0, FLIGHT_SIZE.1))
        .expect("renders")
}

/// The frames of one flight, two a tick, each with the origin it was drawn around.
/// `held` keeps the origin still.
fn flight(root: &Path, along: Vec3, held: Option<Vec3>) -> Option<Vec<(RenderedImage, Vec3)>> {
    // Half the flight lies before the cell border at 768, or both borders for two axes.
    let start = along.map(|a| {
        if a == 0.0 {
            0.0
        } else {
            (768.0 - a * SPEED * (TICKS as f32 / 2.0)).floor()
        }
    });
    let mut engine = boot(root)?;
    engine
        .load_inline_scene(&block_yaml(&corridor(start, along)))
        .expect("the corridor loads");
    engine.set_render_size(FLIGHT_SIZE.0, FLIGHT_SIZE.1);
    if let Some(origin) = held {
        engine.set_render_origin(origin);
    }
    // A first frame near the world origin, so the camera then keeps the zero origin to the border.
    let near = start.min(Vec3::splat(400.0));
    let _ = fly(&mut engine, near);
    let ticks: Vec<Tick> = (0..TICKS)
        .map(|i| fly(&mut engine, start + along * (SPEED * i as f32)))
        .collect();
    let mut frames = Vec::new();
    for pair in ticks.windows(2) {
        for alpha in ALPHAS {
            let scene = blend(&pair[0].0, &pair[0].1, &pair[1].0, &pair[1].1, alpha);
            frames.push((draw(&mut engine, &scene), scene.origin));
        }
    }
    Some(frames)
}

/// The mean and the 99.9th percentile of the largest channel difference of each pixel.
fn change(a: &RenderedImage, b: &RenderedImage) -> (f64, u8) {
    let mut counts = [0_usize; 256];
    for (a, b) in a.rgba.chunks_exact(4).zip(b.rgba.chunks_exact(4)) {
        let worst = (0..3).map(|i| a[i].abs_diff(b[i])).max().unwrap_or(0);
        counts[usize::from(worst)] += 1;
    }
    let pixels: usize = counts.iter().sum();
    let mean = counts
        .iter()
        .enumerate()
        .map(|(level, n)| level * n)
        .sum::<usize>() as f64
        / pixels as f64;
    let mut seen = 0;
    let p999 = counts
        .iter()
        .position(|n| {
            seen += n;
            seen as f64 >= pixels as f64 * 0.999
        })
        .unwrap_or(255);
    (mean, p999 as u8)
}

/// Five frames around the move, top to bottom.
fn strip(frames: &[(RenderedImage, Vec3)], at: usize) -> RenderedImage {
    let chosen = &frames[at - 2..at + 3];
    RenderedImage {
        width: FLIGHT_SIZE.0,
        height: FLIGHT_SIZE.1 * 5,
        rgba: chosen.iter().flat_map(|(f, _)| f.rgba.clone()).collect(),
    }
}

fn flight_has_no_step(tag: &str, along: Vec3) {
    let root = content_root(tag);
    terrain_files(&root);
    let Some(frames) = flight(&root, along, None) else {
        return;
    };
    // The twin draws the same instants around an origin that never moves; this near the world
    // origin zero is exact enough to be the reference.
    let twin = flight(&root, along, Some(Vec3::ZERO)).expect("a renderer");

    let moves: Vec<usize> = (1..frames.len())
        .filter(|&i| frames[i].1 != frames[i - 1].1)
        .collect();
    assert_eq!(moves.len(), 1, "one move: {moves:?}");
    let at = moves[0];
    let moved_axes = (frames[at].1 - frames[at - 1].1)
        .to_array()
        .iter()
        .filter(|v| **v != 0.0)
        .count();
    assert_eq!(
        moved_axes,
        along.to_array().iter().filter(|v| **v != 0.0).count()
    );

    let changes: Vec<(f64, u8)> = frames
        .windows(2)
        .map(|w| change(&w[0].0, &w[1].0))
        .collect();
    let (mean, p999) = changes[at - 1];
    let others = changes.iter().enumerate().filter(|(i, _)| *i != at - 1);
    let other_mean = others.clone().map(|(_, c)| c.0).fold(0.0, f64::max);
    let other_p999 = others.map(|(_, c)| c.1).max().unwrap_or(0);

    let against: Vec<(f64, u8)> = frames
        .iter()
        .zip(&twin)
        .map(|(a, b)| change(&a.0, &b.0))
        .collect();
    let worst = |frames: &[(f64, u8)]| {
        let mean = frames.iter().map(|c| c.0).fold(0.0, f64::max);
        (mean, frames.iter().map(|c| c.1).max().unwrap_or(0))
    };
    let median_p999 = |frames: &[(f64, u8)]| {
        let mut levels: Vec<u8> = frames.iter().map(|c| c.1).collect();
        levels.sort_unstable();
        levels[levels.len() / 2]
    };
    let (before, after) = against.split_at(at);
    println!(
        "{tag}: origin {} -> {} at frame {at} of {}; change at the move mean {mean:.4} p99.9 {p999}, \
         largest elsewhere mean {other_mean:.4} p99.9 {other_p999}; against a held origin (mean, \
         p99.9): worst {:?} before the move and {:?} after, median frame p99.9 {} after",
        frames[at - 1].1,
        frames[at].1,
        frames.len(),
        worst(before),
        worst(after),
        median_p999(after),
    );
    if std::env::var_os("LUDION_LARGE_WORLD_OUT").is_some() {
        keep(tag, &strip(&frames, at).encode_png().expect("encodes"));
    }
    assert!(mean <= other_mean * 1.1, "the move shows in the mean");
    assert!(
        f64::from(p999) <= f64::from(other_p999) * 1.1,
        "the move shows in the percentile"
    );
    // Both flights round alike before the move; after it, only the origin differs. A frame or two
    // may differ where the held origin, up to a kilometre from the camera, rounds worse. The change
    // between frames cannot show a pattern that jumps, since at this speed all of it moves anyway.
    assert_eq!(worst(before), (0.0, 0), "the twin is not a twin");
    assert!(
        median_p999(after) <= HELD_P999,
        "after the move the picture is not that of a held origin"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// How far the median frame after a move may be from the same instant around a held origin: the
/// 99.9th percentile of the pixels' differences, in levels.
const HELD_P999: u8 = 8;

#[test]
fn needs_gpu_large_world_flight_along_x_shows_no_step() {
    flight_has_no_step("large-flight-x", Vec3::X);
}

#[test]
fn needs_gpu_large_world_flight_along_y_shows_no_step() {
    flight_has_no_step("large-flight-y", Vec3::Y);
}

#[test]
fn needs_gpu_large_world_flight_along_two_axes_shows_no_step() {
    flight_has_no_step("large-flight-xy", Vec3::new(1.0, 1.0, 0.0).normalize());
}
