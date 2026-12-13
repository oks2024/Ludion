//! Patterns anchored to the world (cloud field, rain, splashes, ripples, terrain maps, shadow and
//! sprite texel grids) look the same from another render origin. The sky's altitude is
//! `render::tests::atmosphere`'s: the atmosphere sky is the renderer's dev switch.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use ludion_core::math::glam::Vec3;
use ludion_testkit::golden::{DEFAULT_SSIM_THRESHOLD, compare_png_bytes};

use crate::Engine;
use crate::extract_origin_tests::{block_yaml, content_root};

const SIZE: (u32, u32) = (480, 270);

/// What the origin moves to.
const MOVED: Vec3 = Vec3::splat(1024.0);

/// The camera's place, which every scene is built around. Off the metre, so that no face lies on a
/// texel edge of the rain map, where the last bit decides which side it reads.
const AT: [f32; 3] = [700.013, 1400.007, 699.989];

fn p(x: f32, y: f32, z: f32) -> Value {
    json!([AT[0] + x, AT[1] + y, AT[2] + z])
}

fn entity(name: &str, components: Value) -> Value {
    json!({"name": name, "components": components})
}

fn slab(name: &str, at: Value, scale: [f32; 3], color: [f32; 4]) -> Value {
    entity(
        name,
        json!({
            "Transform": {"translation": at, "scale": scale},
            "Mesh": {"shape": "cube", "color": color},
        }),
    )
}

/// The near plane is a metre out: at 0.1 the `f32` inverse view-projection loses the sky's ray this far
/// from zero, in the reference itself.
fn camera(pitch: f32) -> Value {
    entity(
        "camera",
        json!({
            "Transform": {"translation": p(0.0, 0.0, 0.0), "rotation": [pitch, 0.0, 0.0]},
            "Camera": {
                "projection": {"type": "perspective", "fov_y_deg": 60.0},
                "near": 1.0,
                "far": 3000.0,
            },
        }),
    )
}

fn environment(clouds: Option<Value>) -> Value {
    let mut environment = json!({
        "sky_zenith": [0.06, 0.16, 0.5],
        "sky_horizon": [0.32, 0.46, 0.68],
        "sky_ground": [0.22, 0.2, 0.17],
        "ibl_intensity": 0.5,
    });
    if let Some(clouds) = clouds {
        environment["clouds"] = clouds;
    }
    entity("environment", json!({"Environment": environment}))
}

fn sun(direction: [f32; 3], extra: Value) -> Value {
    let mut light = json!({"direction": direction, "intensity": 2.5});
    for (key, value) in extra.as_object().expect("an object") {
        light[key] = value.clone();
    }
    entity(
        "sun",
        json!({"Transform": {"translation": p(0.0, -3.0, -8.0)}, "DirectionalLight": light}),
    )
}

fn scene(entities: Vec<Value>) -> Value {
    json!({"format": 1, "seed": 1, "entities": entities})
}

/// Broken cloud over open ground, the layer's shadows on it.
fn clouds(mode: &str, above: f32, pitch: f32) -> Value {
    let layer = json!({
        "cover": 0.55, "scale": 140.0, "softness": 1.0, "altitude": AT[1] + above, "mode": mode,
    });
    scene(vec![
        camera(pitch),
        environment(Some(layer)),
        sun([0.35, -0.7, 0.5], json!({})),
        slab(
            "ground",
            p(0.0, -31.0, -300.0),
            [900.0, 1.0, 900.0],
            [0.5, 0.55, 0.4, 1.0],
        ),
        slab(
            "column",
            p(-8.0, -20.0, -60.0),
            [5.0, 22.0, 5.0],
            [0.6, 0.5, 0.4, 1.0],
        ),
    ])
}

fn rain(rain: Value, pitch: f32) -> Value {
    scene(vec![
        camera(pitch),
        environment(None),
        sun([0.3, -0.8, -0.5], json!({})),
        slab(
            "ground",
            p(0.0, -2.5, -8.0),
            [40.0, 1.0, 40.0],
            [0.12, 0.12, 0.14, 1.0],
        ),
        slab(
            "roof",
            p(3.0, 0.0, -8.0),
            [3.0, 0.2, 3.0],
            [0.3, 0.3, 0.32, 1.0],
        ),
        entity(
            "lamp",
            json!({
                "Transform": {"translation": p(0.0, 1.0, -9.0)},
                "PointLight": {"intensity": 12.0, "range": 20.0, "color": [1.0, 0.7, 0.35]},
            }),
        ),
        json!({"name": "weather", "presentation": true, "components": {"Rain": rain}}),
    ])
}

fn streaks() -> Value {
    rain(
        json!({
            "cell": 3.0, "density": 2.0, "splashes": 0.0, "ripples": 0.0, "wetness": 0.0,
            "drop_width": 0.05, "color": [0.8, 0.85, 0.95, 0.9],
        }),
        -5.0,
    )
}

fn splashes() -> Value {
    rain(
        json!({
            "density": 0.001, "intensity": 1.0, "splashes": 2.0, "ripples": 0.0, "wetness": 0.0,
            "color": [1.0, 1.0, 1.0, 1.0],
        }),
        -35.0,
    )
}

fn ripples() -> Value {
    rain(
        json!({"density": 0.001, "splashes": 0.0, "ripples": 2.0, "wetness": 1.0}),
        -28.0,
    )
}

/// A hill under two tiled maps: one projected from above, one from three planes on a steep bank.
fn terrain() -> Value {
    scene(vec![
        camera(-25.0),
        environment(None),
        sun([0.35, -0.7, 0.4], json!({})),
        entity(
            "ground",
            json!({
                "Transform": {"translation": p(0.0, -12.0, -20.0)},
                "Terrain": {"source": "terrain/pattern.terrain.yaml"},
            }),
        ),
    ])
}

/// A 33-point terrain whose layers repeat a checker every 2.7 metres.
pub(crate) fn terrain_files(root: &Path) {
    let checker = ludion_renderer::RenderedImage {
        width: 64,
        height: 64,
        rgba: (0..64 * 64)
            .flat_map(|i: u32| {
                let (x, y) = (i % 64, i / 64);
                let v = if (x / 16 + y / 16) % 2 == 0 { 40 } else { 220 };
                [v, v / 2 + (x * 2) as u8, 90, 255]
            })
            .collect(),
    };
    std::fs::create_dir_all(root.join("terrain")).unwrap();
    checker.write_png(root.join("terrain/checker.png")).unwrap();
    let material = json!({"base_color_texture": {"path": "checker.png"}});
    let document = json!({
        "format": 1,
        "kind": "terrain",
        "size": [33, 33],
        "spacing": 1.0,
        "seed": 5,
        "heights": [{"op": "stamp", "at": [0.0, 0.0], "radius": 9.0, "height": 9.0}],
        "layers": [
            {"name": "flat", "tiling": 0.37, "material": material},
            {
                "name": "steep", "tiling": 0.37, "projection": "triplanar", "material": material,
                "rule": {"slope": {"min": 25.0, "max": 90.0, "fade": 5.0}},
            },
        ],
    });
    std::fs::write(
        root.join("terrain/pattern.terrain.yaml"),
        block_yaml(&document),
    )
    .unwrap();
}

/// Slats overhead, out of the frame, under a steep sun: the picture is the ground and their shadows,
/// whose every edge lies on the cascades' texel grid.
fn cascades() -> Value {
    let mut entities = vec![
        camera(-55.0),
        environment(None),
        sun(
            [0.1, -1.0, -0.2],
            json!({"cascades": 2, "shadow_distance": 150.0, "shadow_far": 300.0}),
        ),
        slab(
            "ground",
            p(0.0, -8.5, -8.0),
            [60.0, 1.0, 60.0],
            [0.75, 0.75, 0.7, 1.0],
        ),
    ];
    for i in 0..24 {
        let x = i as f32 * 0.9 - 10.0;
        entities.push(entity(
            &format!("slat-{i}"),
            json!({
                "Transform": {
                    "translation": p(x, 3.0, -7.0),
                    "rotation": [0.0, 17.0, 0.0],
                    "scale": [0.22, 0.2, 14.0],
                },
                "Mesh": {"shape": "cube"},
            }),
        ));
    }
    scene(entities)
}

/// Sprites between the atlas's texels, seen by a snapping orthographic camera.
fn snapped() -> Value {
    let mut entities = vec![entity(
        "camera",
        json!({
            "Transform": {"translation": p(0.0, 0.0, 10.0)},
            "Camera": {"projection": {"type": "orthographic", "height": 6.0, "pixel_snap": true}},
        }),
    )];
    for i in 0..4 {
        let x = -3.03 + 2.0 * i as f32 + 0.011 * i as f32;
        entities.push(entity(
            &format!("ship-{i}"),
            json!({
                "Transform": {"translation": p(x, 0.02, 0.0), "scale": [3.0, 3.0, 1.0]},
                "Sprite": {"atlas": "sprites/gallery.atlas.yaml", "frame": "ship/idle"},
            }),
        ));
    }
    scene(entities)
}

struct Picture {
    png: Vec<u8>,
    rgba: Vec<u8>,
}

/// `document` drawn around `origin`; `None` without a GPU.
fn picture(root: &Path, document: &Value, origin: Vec3) -> Option<Picture> {
    let mut engine = Engine::builder().project_root(root).build().expect("boots");
    engine
        .load_inline_scene(&block_yaml(document))
        .expect("the fixture loads");
    match engine.renderer() {
        Ok(_) => {}
        Err(d) if ludion_core::require_gpu::is_no_adapter(std::slice::from_ref(&d)) => {
            eprintln!("SKIPPED origin patterns: no GPU adapter");
            return None;
        }
        Err(d) => panic!("{d:?}"),
    }
    engine.set_render_origin(origin);
    let image = engine.render_image(SIZE.0, SIZE.1, false).expect("renders");
    let png = image.encode_png().expect("encodes");
    Some(Picture {
        png,
        rgba: image.rgba,
    })
}

fn root(tag: &str) -> PathBuf {
    let root = content_root(tag);
    terrain_files(&root);
    root
}

/// Each `(name, document, origin)` drawn around zero and around `origin` passes the golden gate
/// against itself.
fn same_from_there(tag: &str, cases: &[(&str, Value, Vec3)]) {
    let root = root(tag);
    let mut failed = Vec::new();
    for (name, document, origin) in cases {
        let Some(still) = picture(&root, document, Vec3::ZERO) else {
            return;
        };
        let moved = picture(&root, document, *origin).expect("a renderer");
        if let Ok(dir) = std::env::var("LUDION_ORIGIN_PATTERNS") {
            std::fs::write(Path::new(&dir).join(format!("{name}-0.png")), &still.png).unwrap();
            std::fs::write(Path::new(&dir).join(format!("{name}-1.png")), &moved.png).unwrap();
        }
        let report =
            compare_png_bytes(&still.png, &moved.png, DEFAULT_SSIM_THRESHOLD).expect("two PNGs");
        let worst = still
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
            "{name}: worst {worst} levels, {off} pixels differ, gate {}: {}",
            report.pass, report.summary
        );
        if !report.pass {
            failed.push(*name);
        }
    }
    assert!(failed.is_empty(), "differs from another origin: {failed:?}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn needs_gpu_clouds_hold_still_when_the_origin_moves() {
    same_from_there(
        "clouds",
        &[
            ("clouds-flat", clouds("flat", 120.0, 8.0), MOVED),
            ("clouds-slab", clouds("slab", 120.0, 8.0), MOVED),
        ],
    );
}

#[test]
fn needs_gpu_rain_holds_still_when_the_origin_moves() {
    same_from_there("rain", &[("rain", streaks(), MOVED)]);
}

#[test]
fn needs_gpu_splashes_hold_still_when_the_origin_moves() {
    same_from_there("splashes", &[("splashes", splashes(), MOVED)]);
}

#[test]
fn needs_gpu_ripples_hold_still_when_the_origin_moves() {
    same_from_there("ripples", &[("ripples", ripples(), MOVED)]);
}

#[test]
fn needs_gpu_terrain_maps_hold_still_when_the_origin_moves() {
    same_from_there("terrain", &[("terrain", terrain(), MOVED)]);
}

#[test]
fn needs_gpu_sun_shadows_hold_still_when_the_origin_moves() {
    same_from_there("cascades", &[("cascades", cascades(), MOVED)]);
}

#[test]
fn needs_gpu_snapped_sprites_hold_still_when_the_origin_moves() {
    // Half a texel off 1024: the gallery atlas has 16 texels to the metre.
    let off = MOVED + Vec3::new(1.0 / 32.0, 1.0 / 32.0, 0.0);
    same_from_there("snap", &[("pixel-snap", snapped(), off)]);
}
