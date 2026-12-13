//! Baked light does not notice the render origin: the keys of the GI bake, the voxelisation and the
//! probe store are the same around any origin, so a move bakes nothing again.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use ludion_assets::AssetRoot;
use ludion_core::math::glam::Vec3;
use ludion_core::time::{SimTime, TickRate};
use ludion_projectiles::ProjectileDesc;
use ludion_renderer::{FrameSize, RenderCamera, RenderScene, blend};

use crate::entity_list::EntityList;
use crate::extract_origin_tests::{FAR, VIEWPORT, block_yaml, content_root, drive, step};
use crate::hierarchy::WorldAffines;
use crate::voxelizer::rasterization_count;
use crate::{
    Engine, ProbeSource, ProjectileConfig, ProjectileVisual, ProjectileVisuals, Projectiles,
};

/// The origins every key and count is compared across, for a world `FAR[world]` out.
fn origins(world: usize) -> [Vec3; 4] {
    let t = Vec3::from(FAR[world]);
    [
        Vec3::ZERO,
        Vec3::new(1024.0, 0.0, 0.0),
        t,
        t + Vec3::new(0.0, 1024.0, 0.0),
    ]
}

/// Where the fixture world sits, 10 and 50 km out, on no grid.
const WORLDS: [[f32; 3]; 2] = [[9_123.7, 0.0, -9_123.7], [49_123.7, 0.0, -49_123.7]];

/// A lit room with a ground, moved to `at`: rotating parents, statics, dynamics, points, spots, a
/// terrain and two probes under a `GiVolume`.
fn world(at: [f32; 3]) -> Value {
    let p = |x: f32, y: f32, z: f32| json!([x + at[0], y + at[1], z + at[2]]);
    let of = |index: u32| json!({"index": index, "generation": 0});
    let entity = |name: &str, components: Value| json!({"name": name, "components": components});
    let cube = json!({"shape": "cube"});
    let fixed = |x: f32, y: f32, z: f32, scale: [f32; 3], color: [f32; 4]| {
        json!({
            "Transform": {"translation": p(x, y, z), "scale": scale},
            "Mesh": {"shape": "cube", "color": color},
            "Static": {},
        })
    };
    let white = [0.8, 0.8, 0.8, 1.0];
    json!({
        "format": 1,
        "seed": 1,
        "entities": [
            entity("camera", json!({
                "Transform": {"translation": p(0.3, 3.1, 8.7), "rotation": [-16.0, 0.0, 0.0]},
                "Camera": {},
            })),
            entity("gi", json!({"GiVolume": {
                "cell_size": 0.5, "probe_spacing": 2.0, "bounce": 0.5,
            }})),
            entity("sun", json!({
                "Transform": {"translation": p(4.1, 8.3, 4.7)},
                "DirectionalLight": {"direction": [0.4, -1.0, -0.3]},
            })),
            entity("floor", fixed(0.1, -0.5, 0.2, [12.0, 1.0, 12.0], white)),
            entity("wall", fixed(-5.3, 1.6, 0.4, [0.5, 3.2, 10.0], [0.9, 0.2, 0.1, 1.0])),
            entity("back", fixed(0.2, 1.7, -5.4, [10.0, 3.4, 0.5], white)),
            entity("rig", json!({"Transform": {
                "translation": p(1.3, 0.9, -1.1), "rotation": [10.0, 37.0, 4.0],
            }})),
            entity("arm", json!({
                "Parent": of(6),
                "Transform": {"translation": [1.1, 0.4, 0.3], "rotation": [0.0, 13.0, 29.0]},
                "Mesh": cube,
            })),
            entity("hand", json!({
                "Parent": of(7),
                "Transform": {"translation": [0.7, 0.3, 0.6], "rotation": [23.0, 41.0, 0.0]},
                "Mesh": cube,
                "SpotLight": {"intensity": 4.0, "range": 7.0, "direction": [0.0, -1.0, 0.1]},
            })),
            entity("tiles", json!({
                "Transform": {"translation": p(-2.3, 0.2, 2.1), "rotation": [0.0, 17.0, 0.0]},
                "MeshGrid": {
                    "cell_size": 0.7,
                    "legend": {"x": {"shape": "cube", "color": [0.2, 0.6, 0.9, 1.0]}},
                    "rows": ["x x", " x "],
                },
            })),
            entity("crate", json!({
                "Transform": {"translation": p(2.7, 0.6, 1.9), "rotation": [0.0, 31.0, 0.0]},
                "Mesh": cube,
            })),
            entity("mover", json!({
                "Transform": {"translation": p(-0.9, 1.3, -2.3)},
                "Mesh": cube,
                "GiDynamic": {},
            })),
            entity("lamp", json!({
                "Transform": {"translation": p(1.7, 2.6, 0.9)},
                "PointLight": {"intensity": 4.0, "range": 11.0, "color": [1.0, 0.7, 0.4]},
            })),
            entity("blink", json!({
                "Transform": {"translation": p(-2.9, 2.2, -1.7)},
                "PointLight": {"intensity": 2.0, "range": 6.0},
                "GiDynamic": {},
            })),
            entity("spot", json!({
                "Transform": {"translation": p(2.3, 3.0, -2.9)},
                "SpotLight": {"intensity": 3.0, "range": 9.0, "direction": [-0.2, -1.0, 0.3]},
            })),
            entity("probe", json!({
                "Transform": {"translation": p(0.7, 1.4, 0.3)},
                "ReflectionProbe": {},
            })),
            entity("probe-b", json!({
                "Transform": {"translation": p(-3.1, 1.1, -2.7)},
                "ReflectionProbe": {"shape": {"sphere": {"radius": 3.0}}},
            })),
            entity("ground", json!({
                "Transform": {"translation": p(0.0, -2.3, 0.0)},
                "Terrain": {"source": "terrain/origin.terrain.yaml"},
            })),
        ],
    })
}

/// The gallery copy of [`content_root`] plus the fixture's small terrain.
fn root(tag: &str) -> PathBuf {
    let root = content_root(tag);
    let terrain = json!({
        "format": 1,
        "kind": "terrain",
        "size": [17, 17],
        "spacing": 1.0,
        "seed": 5,
        "heights": [{"op": "noise", "type": "smooth", "scale": 6.0, "height": 1.0}],
    });
    std::fs::create_dir_all(root.join("terrain")).unwrap();
    std::fs::write(
        root.join("terrain/origin.terrain.yaml"),
        block_yaml(&terrain),
    )
    .unwrap();
    root
}

fn engine(root: &Path, document: &Value) -> Engine {
    let mut engine = Engine::builder().project_root(root).build().expect("boots");
    engine
        .load_inline_scene(&block_yaml(document))
        .expect("the fixture loads");
    engine.set_render_size(VIEWPORT.0, VIEWPORT.1);
    engine
}

/// Everything the three bakes are keyed by.
#[derive(Debug, PartialEq)]
struct Keys {
    voxel: u64,
    grid: u64,
    lights: [u64; 2],
    world: u64,
    probes: Vec<u64>,
}

fn keys(engine: &mut Engine, origin: Vec3) -> Keys {
    engine.set_render_origin(origin);
    let scene = engine
        .extract_render_scene(VIEWPORT.0, VIEWPORT.1)
        .expect("extracts");
    assert_eq!(scene.origin, origin);
    assert!(scene.terrain.is_some() && scene.probes.len() == 2);
    assert!(!scene.lights.is_empty() && !scene.spot_lights.is_empty());
    let (lights, world, probes) = ludion_renderer::bake_keys(&scene);
    Keys {
        voxel: engine
            .asset_cache()
            .voxelization_signature()
            .expect("voxelized"),
        grid: scene.voxel.as_ref().expect("a grid").hash,
        lights,
        world,
        probes,
    }
}

/// What a store holds for these worlds. `voxel`, `grid` and `lights` are the values from before the
/// engine knew of a render origin; `world` and `probes` come from a probe world frozen around the
/// origin its content gives, which for worlds this far out is not zero.
#[test]
fn the_keys_of_a_world_around_origin_zero_are_pinned() {
    let root = root("bake-pin");
    let pinned = [
        Keys {
            voxel: 0x7df1_71b0_aee3_a902,
            grid: 0x8922_a01d_1c09_3926,
            lights: [0x78ca_30e4_12d0_6cac; 2],
            world: 0x542a_b9ad_f502_5e57,
            probes: vec![0x3b5f_dd2e_5151_caef, 0x7f09_7667_7472_00fb],
        },
        Keys {
            voxel: 0xbe5b_740c_1e09_a9d0,
            grid: 0x454c_0445_5116_8a98,
            lights: [0x55d2_8592_164e_df2b; 2],
            world: 0x5b84_66c5_7b6c_c035,
            probes: vec![0x9695_0ec8_ae36_6a83, 0x2649_0066_240d_d40f],
        },
    ];
    for (at, pinned) in WORLDS.into_iter().zip(pinned) {
        let got = keys(&mut engine(&root, &world(at)), Vec3::ZERO);
        assert_eq!(got, pinned, "at {at:?}");
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn the_keys_are_the_same_around_every_origin() {
    let root = root("bake-keys");
    for (index, at) in WORLDS.into_iter().enumerate() {
        let fresh = |origin: Vec3| keys(&mut engine(&root, &world(at)), origin);
        let around_zero = fresh(Vec3::ZERO);
        let mut moved = engine(&root, &world(at));
        for origin in origins(index) {
            let case = format!("{at:?} around {origin:?}");
            assert_eq!(fresh(origin), around_zero, "a fresh engine: {case}");
            assert_eq!(keys(&mut moved, origin), around_zero, "a move: {case}");
        }
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// The two walks that give the voxelizer its meshes agree on the frame's own space.
#[test]
fn the_world_space_walk_places_what_placement_places() {
    let root = root("bake-walk");
    let engine = engine(&root, &world(WORLDS[1]));
    let world = engine.world();
    let ids = EntityList::of(world);
    let camera = RenderCamera::default_framing(VIEWPORT);
    let now = SimTime::from_ticks(0, TickRate::DEFAULT);
    let placed = crate::extract::place_uncached(
        world,
        &ids,
        &camera,
        AssetRoot::content(&root),
        now,
        Vec3::ZERO,
    );
    let mut table = WorldAffines::new();
    let walked = crate::extract::place_gi_meshes(world, &ids, &mut table, &[], None);
    let read = |m: &crate::extract::PlacedMesh<'_>| {
        let shading = (m.color, m.material, m.blend.is_some());
        (m.id, m.index, m.model, m.normal_matrix, shading)
    };
    // A `GiDynamic` mesh is one the voxelizer skips.
    let placed: Vec<_> = placed
        .meshes
        .iter()
        .filter(|m| !m.dynamic)
        .map(read)
        .collect();
    assert!(placed.len() >= 8);
    assert_eq!(walked.iter().map(read).collect::<Vec<_>>(), placed);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_frozen_probe_world_takes_its_origin_from_its_first_probe() {
    let root = root("bake-origin");
    let at = |position: [f32; 3]| {
        let document = json!({"format": 1, "seed": 1, "entities": [
            {"name": "probe", "components": {
                "Transform": {"translation": position}, "ReflectionProbe": {},
            }},
        ]});
        crate::extract::probe_world_origin(engine(&root, &document).world())
    };
    // Within 512 m, zero with no negative zero.
    let near = at([300.0, -400.0, 511.0]);
    assert_eq!(near.to_array().map(f32::to_bits), [0; 3]);
    assert_eq!(
        at([49_123.7, 5_000.0, -49_123.7]),
        Vec3::new(49_152.0, 5_120.0, -49_152.0)
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// [`world`] with a second camera that draws a radar layer, and a light only it sees.
fn layered(at: [f32; 3]) -> Value {
    let mut document = world(at);
    let p = |x: f32, y: f32, z: f32| json!([x + at[0], y + at[1], z + at[2]]);
    let entities = document["entities"].as_array_mut().expect("a list");
    entities[0]["components"]["Camera"] = json!({"layers": ["default"]});
    // Among the lights, so dropping it from the main frame shifts the ones behind it.
    entities.insert(
        12,
        json!({"name": "radar-light", "components": {
            "Transform": {"translation": p(0.5, 2.0, 0.5)},
            "PointLight": {"intensity": 2.0, "range": 5.0},
            "RenderLayers": {"layers": ["radar"]},
        }}),
    );
    entities.push(json!({"name": "radar", "components": {
        "Transform": {"translation": p(0.0, 20.0, 0.0), "rotation": [-90.0, 0.0, 0.0]},
        "Camera": {},
        "RenderView": {"name": "radar", "size": [64, 64], "layers": ["default", "radar"]},
    }}));
    document
}

#[test]
fn a_layer_filter_keeps_the_bake_positions_beside_their_lights() {
    let root = root("bake-layers");
    let mut engine = engine(&root, &layered(WORLDS[1]));
    engine.set_render_origin(Vec3::ZERO);
    let scene = engine
        .extract_render_scene(VIEWPORT.0, VIEWPORT.1)
        .expect("extracts");
    let full = &scene.layered.as_ref().expect("layered").scene;
    assert_eq!(full.lights.len(), scene.lights.len() + 1);
    for scene in [&scene, full] {
        let points: Vec<Vec3> = scene.lights.iter().map(|light| light.position).collect();
        let spots: Vec<Vec3> = scene
            .spot_lights
            .iter()
            .map(|light| light.position)
            .collect();
        assert_eq!(scene.gi_lights.points, points);
        assert_eq!(scene.gi_lights.spots, spots);
        let aims: Vec<Vec3> = scene
            .spot_lights
            .iter()
            .map(|spot| spot.direction)
            .collect();
        assert_eq!(scene.gi_lights.spot_directions, aims);
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// `engine` with a renderer, or `None` on a machine with no GPU adapter.
fn with_gpu(mut engine: Engine) -> Option<Engine> {
    match engine.renderer() {
        Ok(_) => Some(engine),
        Err(d) if ludion_core::require_gpu::is_no_adapter(std::slice::from_ref(&d)) => {
            eprintln!("SKIPPED origin bakes: no GPU adapter");
            None
        }
        Err(d) => panic!("{d:?}"),
    }
}

fn frame(engine: &mut Engine, origin: Vec3) -> Vec<u8> {
    engine.set_render_origin(origin);
    engine
        .render_image(VIEWPORT.0, VIEWPORT.1, false)
        .expect("renders")
        .rgba
}

fn extract(engine: &mut Engine, origin: Vec3) -> RenderScene {
    engine.set_render_origin(origin);
    engine
        .extract_render_scene(VIEWPORT.0, VIEWPORT.1)
        .expect("extracts")
}

/// Whether the renderer's GI bake already answers `scene`.
fn baked(engine: &mut Engine, scene: &RenderScene) -> bool {
    engine
        .renderer()
        .expect("a renderer")
        .read_gi_probes(scene)
        .expect("reads")
        .expect("the scene has GI")
        .bake_cached
}

/// The rasterizations and probe resolves so far.
fn work(engine: &mut Engine) -> (u32, u64) {
    let resolves = engine
        .renderer()
        .expect("a renderer")
        .probe_resolve()
        .resolve;
    (rasterization_count(), resolves)
}

#[test]
fn needs_gpu_a_move_bakes_nothing() {
    let root = root("bake-move");
    for (name, document) in [("plain", world(WORLDS[0])), ("layered", layered(WORLDS[0]))] {
        let Some(mut engine) = with_gpu(engine(&root, &document)) else {
            return;
        };
        frame(&mut engine, Vec3::ZERO);
        let done = work(&mut engine);
        for origin in origins(0).into_iter().chain([Vec3::ZERO]) {
            let scene = extract(&mut engine, origin);
            assert!(baked(&mut engine, &scene), "{name}: rebaked at {origin:?}");
            frame(&mut engine, origin);
            assert_eq!(work(&mut engine), done, "{name}: worked at {origin:?}");
            assert!(baked(&mut engine, &scene), "{name}: rebaked at {origin:?}");
        }
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// Between two ticks a moved origin shifts every light in the blended frame by a last bit or more;
/// the bake reads none of that.
#[test]
fn needs_gpu_a_blended_frame_across_a_move_bakes_nothing() {
    let root = root("bake-blend");
    let Some(mut engine) = with_gpu(engine(&root, &world(WORLDS[0]))) else {
        return;
    };
    let t = Vec3::from(FAR[0]);
    let prev = engine.extract_present_scene().expect("extracts");
    drive(&mut engine, "lamp", [0.25, 0.0, 0.0], 0.0);
    step(&mut engine);
    engine.set_render_origin(t);
    let next = engine.extract_present_scene().expect("extracts");
    assert!(!baked(&mut engine, &prev.0));
    // A moved unmarked light still rebakes, once.
    assert!(!baked(&mut engine, &next.0));
    // The first frame resolves the frozen probe world.
    engine
        .renderer()
        .expect("a renderer")
        .render(&next.0, FrameSize::native(VIEWPORT.0, VIEWPORT.1))
        .expect("renders");
    let done = work(&mut engine);
    for alpha in [0.25, 0.5, 0.75] {
        let scene = blend(&prev.0, &prev.1, &next.0, &next.1, alpha);
        assert_ne!(scene.lights, next.0.lights, "the lamp is blended");
        assert!(baked(&mut engine, &scene), "rebaked at alpha {alpha}");
        engine
            .renderer()
            .expect("a renderer")
            .render(&scene, FrameSize::native(VIEWPORT.0, VIEWPORT.1))
            .expect("renders");
        assert_eq!(work(&mut engine), done, "worked at alpha {alpha}");
        assert!(baked(&mut engine, &next.0), "rebaked after alpha {alpha}");
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// Rebased onto the new origin, a rotated chain's earlier pose is a rounding off the later one, so
/// the blend turns a spot that never moved.
#[test]
fn needs_gpu_a_blended_frame_turns_an_unmoved_spot_and_bakes_nothing() {
    let root = root("bake-spot");
    let Some(mut engine) = with_gpu(engine(&root, &world(WORLDS[0]))) else {
        return;
    };
    engine.set_render_origin(Vec3::ZERO);
    let prev = engine.extract_present_scene().expect("extracts");
    step(&mut engine);
    engine.set_render_origin(Vec3::from(FAR[0]));
    let next = engine.extract_present_scene().expect("extracts");
    assert!(!baked(&mut engine, &next.0));
    let scene = blend(&prev.0, &prev.1, &next.0, &next.1, 0.25);
    let aims = |scene: &RenderScene| -> Vec<Vec3> {
        scene
            .spot_lights
            .iter()
            .map(|spot| spot.direction)
            .collect()
    };
    assert_ne!(aims(&scene), aims(&next.0), "the blend turns a spot");
    assert!(baked(&mut engine, &scene), "rebaked");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn needs_gpu_an_engine_at_another_origin_loads_every_stored_probe() {
    let root = root("bake-store");
    let mut first = None;
    for origin in [Vec3::ZERO, Vec3::from(FAR[0])] {
        let Some(mut engine) = with_gpu(engine(&root, &world(WORLDS[0]))) else {
            return;
        };
        engine.set_probes(ProbeSource::Store);
        frame(&mut engine, origin);
        let resolved = engine.renderer().expect("a renderer").probe_resolve();
        let keys: Vec<_> = resolved.probes.iter().map(|p| p.key).collect();
        assert!(keys.len() == 2 && keys.iter().all(Option::is_some));
        let stored = first.is_some();
        assert!(
            resolved.probes.iter().all(|p| p.loaded == stored),
            "{resolved:?}"
        );
        assert_eq!(*first.get_or_insert(keys.clone()), keys);
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// A lit GI and probe room moved by `t`, on the 1/256 m grid so the additions are exact.
fn room(t: [f32; 3]) -> Value {
    let p = |x: f32, y: f32, z: f32| json!([x + t[0], y + t[1], z + t[2]]);
    let entity = |name: &str, components: Value| json!({"name": name, "components": components});
    let slab = |at: Value, scale: [f32; 3], color: [f32; 4]| {
        json!({
            "Transform": {"translation": at, "scale": scale},
            "Mesh": {"shape": "cube", "color": color, "roughness": 0.25},
        })
    };
    json!({"format": 1, "seed": 1, "entities": [
        entity("camera", json!({
            "Transform": {"translation": p(0.0, 3.0, 8.0), "rotation": [-16.0, 0.0, 0.0]},
            "Camera": {},
        })),
        entity("gi", json!({"GiVolume": {
            "cell_size": 0.5, "probe_spacing": 2.0, "bounce": 0.5,
        }})),
        entity("lamp", json!({
            "Transform": {"translation": p(1.5, 2.5, 1.0)},
            "PointLight": {"intensity": 6.0, "range": 12.0},
        })),
        entity("blink", json!({
            "Transform": {"translation": p(-2.0, 1.5, 1.0)},
            "PointLight": {"intensity": 3.0, "range": 6.0, "color": [0.25, 0.5, 1.0]},
            "GiDynamic": {},
        })),
        entity("floor", slab(p(0.0, -0.5, 0.0), [12.0, 1.0, 12.0], [0.75, 0.75, 0.75, 1.0])),
        entity("wall", slab(p(-5.0, 1.5, 0.0), [0.5, 3.0, 10.0], [1.0, 0.25, 0.125, 1.0])),
        entity("back", slab(p(0.0, 1.5, -5.0), [10.0, 3.0, 0.5], [0.75, 0.75, 0.75, 1.0])),
        entity("box", slab(p(1.0, 0.5, -1.0), [1.0, 1.0, 1.0], [0.25, 1.0, 0.25, 1.0])),
        entity("probe", json!({
            "Transform": {"translation": p(0.0, 1.5, 0.0)},
            "ReflectionProbe": {"shape": {"box": {"extent": [6.0, 3.0, 6.0]}}},
        })),
    ]})
}

/// Exact with the probe world frozen around the origin its content gives, which at `t` is `t`.
#[test]
fn needs_gpu_a_gi_room_looks_the_same_around_its_own_origin() {
    let root = root("bake-picture");
    let picture = |t: [f32; 3]| {
        let engine = with_gpu(engine(&root, &room(t)));
        engine.map(|mut engine| frame(&mut engine, Vec3::from(t)))
    };
    let Some(still) = picture([0.0; 3]) else {
        return;
    };
    for t in FAR {
        let moved = picture(t).expect("a renderer");
        let worst = still.iter().zip(&moved).map(|(a, b)| a.abs_diff(*b)).max();
        assert!(worst <= Some(0), "{worst:?} at {t:?}");
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// A first-person camera with a muzzle, and a probe at `probe_x`: the frozen probe world's origin
/// follows it, the frame's stays zero.
fn muzzle_world(probe_x: f32) -> Value {
    let of = |index: u32| json!({"index": index, "generation": 0});
    json!({"format": 1, "seed": 1, "entities": [
        {"name": "camera", "components": {
            "Transform": {"translation": [0.0, 1.6, 0.0]},
            "Camera": {},
            "CameraRig": {"target": of(1), "rig": {"mode": {"first_person": {}}}},
        }},
        {"name": "hero", "components": {"Transform": {}}},
        {"name": "muzzle", "presentation": true, "components": {
            "Parent": of(0),
            "Transform": {"translation": [0.2, -0.2, -0.7]},
            "Viewmodel": {},
        }},
        {"name": "probe", "components": {
            "Transform": {"translation": [probe_x, 0.0, 0.0]},
            "ReflectionProbe": {},
        }},
    ]})
}

/// The shot store and the drawn shot positions after a freeze before a tick, then after a freeze
/// beside a frame, with the probe world's origin either the frame's or `apart` from it.
fn sightings(apart: bool) -> (Vec<(String, Vec<Vec3>)>, bool) {
    let mut engine = Engine::builder()
        .projectiles(ProjectileConfig {
            capacity: 8,
            ..ProjectileConfig::default()
        })
        .projectile_visuals(ProjectileVisuals {
            muzzle: Some("muzzle".to_string()),
            fallback: ProjectileVisual {
                from_muzzle: true,
                ..ProjectileVisual::default()
            },
            ..ProjectileVisuals::default()
        })
        .build()
        .expect("boots");
    engine
        .load_inline_scene(&block_yaml(&muzzle_world(if apart {
            51200.0
        } else {
            100.0
        })))
        .expect("the fixture loads");
    let drawn = |engine: &mut Engine| {
        let (scene, _) = engine.extract_present_scene().expect("extracts");
        let centers = scene.particles.iter().map(|p| p.center).collect();
        (format!("{:?}", engine.projectile_draw), centers)
    };
    // Standing shots, so a tick moves nothing and the runs sight them at the same point.
    let fire = |engine: &mut Engine, x: f32| {
        engine
            .world_mut()
            .resource_mut::<Projectiles>()
            .expect("the pool")
            .spawn(ProjectileDesc::new([x, 2.0, -3.0], [0.0; 3]))
            .expect("room in the pool");
    };
    let mut seen = vec![drawn(&mut engine)];
    let mut wrote = false;
    for x in [1.0, 2.0] {
        fire(&mut engine, x);
        engine.probe_world_stale();
        let before = format!("{:?}", engine.projectile_draw);
        step(&mut engine);
        wrote |= before != format!("{:?}", engine.projectile_draw);
        seen.push(drawn(&mut engine));
        fire(&mut engine, x + 0.5);
        engine.probe_world_stale();
        seen.push(drawn(&mut engine));
    }
    (seen, wrote)
}

#[test]
fn a_one_shot_extract_around_another_origin_writes_no_sighting() {
    let (together, _) = sightings(false);
    let (apart, wrote) = sightings(true);
    assert_eq!(together.len(), apart.len());
    for (step, (together, apart)) in together.iter().zip(&apart).enumerate() {
        assert_eq!(together, apart, "at {step}");
    }
    assert!(!wrote, "the freeze before a tick wrote a sighting");
}
