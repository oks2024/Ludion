//! The ground drawn from a baked `kind: terrain` recipe: noise relief, a stamped hill and a valley
//! cut along a path, under one sun, rendered headless to a PNG. Four layers cover it: grass on the
//! low flats, dirt on the slopes, rock on the steep faces and snow on the heights. Grass and rock
//! carry maps built here, grass laid from above and rock from three planes. A far ring 1 km wide at
//! 8 m carries low rolling hills to the horizon.
//!
//! ```text
//! cargo run -p ludion-renderer --example terrain_draw --release -- target/terrain_draw.png
//! ```
//!
//! The output path is the first argument; it defaults to `target/terrain_draw.png`.

use std::error::Error;
use std::sync::Arc;

use ludion_core::math::glam::{Mat4, Vec3};
use ludion_renderer::{
    DEFAULT_POROSITY, FrameSize, MapImage, RenderScene, Renderer, SunData, TerrainDraw, TerrainFar,
    TerrainLayer, TerrainLayerMaps, TerrainProjection, TextureImage,
};
use ludion_terrain::HeightGrid;

const RECIPE: &str = "\
format: 1
kind: terrain
size:
  - 257
  - 257
spacing: 1.0
seed: 7
paths:
  - name: valley
    points:
      - - -128.0
        - -90.0
      - - -20.0
        - -5.0
      - - 40.0
        - 10.0
      - - 128.0
        - 85.0
    width: 44.0
    bank: 20.0
    profile: v
heights:
  - op: noise
    type: smooth
    scale: 96.0
    height: 10.0
  - op: noise
    type: ridged
    scale: 40.0
    height: 3.0
  - op: stamp
    at:
      - 35.0
      - -55.0
    radius: 55.0
    height: 24.0
  - op: path
    path: valley
    mode: cut
    depth: 9.0
";

const WIDTH: u32 = 1280;
const HEIGHT: u32 = 720;

const RING: f32 = 1000.0;
const FAR_SPACING: f32 = 8.0;

const GRASS: [f32; 3] = [0.16, 0.27, 0.09];
const DIRT: [f32; 3] = [0.26, 0.17, 0.09];
const ROCK: [f32; 3] = [0.20, 0.20, 0.22];
const SNOW: [f32; 3] = [0.80, 0.82, 0.86];

fn main() -> Result<(), Box<dyn Error>> {
    let out = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "target/terrain_draw.png".to_string());

    let doc = ludion_terrain::parse(RECIPE).map_err(|errors| format!("{errors:?}"))?;
    let grid = ludion_terrain::bake(&doc, &|file| Err(format!("the recipe names no `{file}`")))
        .map_err(|errors| format!("{errors:?}"))?;
    let [size_x, size_z] = grid.size();
    let normals: Vec<[f32; 3]> = (0..size_z)
        .flat_map(|iz| (0..size_x).map(move |ix| (ix, iz)))
        .map(|(ix, iz)| grid.normal(ix, iz))
        .collect();
    let terrain = TerrainDraw::new(
        grid.size(),
        grid.spacing(),
        Vec3::ZERO,
        grid.heights().into(),
        normals.into(),
        GRASS,
        0.9,
        grid.content_hash(),
    )?
    .with_layers(
        [GRASS, DIRT, ROCK, SNOW]
            .map(|base_color| TerrainLayer {
                base_color,
                roughness: 0.9,
                metallic: 0.0,
                porosity: DEFAULT_POROSITY,
            })
            .to_vec(),
        weights(&grid).into(),
        grid.content_hash() ^ 0x6C61_7965_7273,
    )?
    .with_layer_maps(vec![
        textured(1, TerrainProjection::Top),
        flat(),
        textured(2, TerrainProjection::Triplanar),
        flat(),
    ])?
    .with_far(far_ring(&grid)?)?;

    let mut scene = RenderScene::empty((WIDTH, HEIGHT));
    let eye = Vec3::new(-170.0, 85.0, 150.0);
    scene.camera.position = eye;
    scene.camera.view = Mat4::look_at_rh(eye, Vec3::new(-5.0, -5.0, -25.0), Vec3::Y);
    scene.camera.projection = Mat4::perspective_rh(
        60.0_f32.to_radians(),
        WIDTH as f32 / HEIGHT as f32,
        1.0,
        3000.0,
    );
    scene.background = Some([0.35, 0.5, 0.75]);
    scene.terrain = Some(terrain);
    scene.sun = Some(sun(Vec3::new(-0.7, -0.6, -0.35)));

    let renderer = Renderer::new().map_err(|error| error.to_string())?;
    let image = renderer
        .render(&scene, FrameSize::native(WIDTH, HEIGHT))
        .map_err(|error| error.to_string())?;
    image.write_png(&out).map_err(|error| error.to_string())?;
    println!("wrote {out}");
    Ok(())
}

/// A layer without maps.
fn flat() -> TerrainLayerMaps {
    TerrainLayerMaps {
        albedo: None,
        surface: None,
        tiling: 0.25,
        projection: TerrainProjection::Top,
        normal_scale: 1.0,
        occlusion_strength: 1.0,
    }
}

/// A mottled albedo and a bumpy surface map, both tiling, drawn from `seed`.
fn textured(seed: u32, projection: TerrainProjection) -> TerrainLayerMaps {
    const SIDE: u32 = 256;
    let hash = |x: u32, y: u32, cells: u32| {
        let mut h = (x % cells).wrapping_mul(0x9E37_79B1)
            ^ (y % cells).wrapping_mul(0x85EB_CA77)
            ^ seed.wrapping_mul(0xC2B2_AE3D);
        h = (h ^ (h >> 15)).wrapping_mul(0x2C1B_3C6D);
        (h >> 24) as f32 / 255.0
    };
    // Value noise of `cells` cells across the map.
    let noise = |x: u32, y: u32, cells: u32| {
        let step = SIDE / cells;
        let (cx, cy) = (x / step, y / step);
        let ease = |v: u32| {
            let t = (v % step) as f32 / step as f32;
            t * t * (3.0 - 2.0 * t)
        };
        let (tx, ty) = (ease(x), ease(y));
        let row = |cy: u32| hash(cx, cy, cells) * (1.0 - tx) + hash(cx + 1, cy, cells) * tx;
        row(cy) * (1.0 - ty) + row(cy + 1) * ty
    };
    let height = |x: u32, y: u32| noise(x, y, 8) * 0.65 + noise(x, y, 32) * 0.35;
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    let image = |role: u64, texel: &dyn Fn(u32, u32) -> [u8; 4]| {
        let rgba = (0..SIDE)
            .flat_map(|y| (0..SIDE).map(move |x| (x, y)))
            .flat_map(|(x, y)| texel(x, y))
            .collect();
        MapImage::Source(Arc::new(TextureImage {
            width: SIDE,
            height: SIDE,
            rgba,
            hash: u64::from(seed) << 8 | role,
            filter_linear: true,
            premultiplied_on_load: false,
            mean: [1.0; 4],
        }))
    };
    let albedo = image(0, &|x, y| {
        let v = byte(0.35 + height(x, y) * 0.9);
        [v, v, v, 255]
    });
    let surface = image(1, &|x, y| {
        let slope = |a: f32, b: f32| (a - b) * 6.0;
        let nx = slope(height(x, y), height((x + 1) % SIDE, y));
        // Green is the glTF sign, toward the image's top.
        let ny = slope(height(x, (y + 1) % SIDE), height(x, y));
        let length = (nx * nx + ny * ny + 1.0).sqrt();
        [
            byte(nx / length * 0.5 + 0.5),
            byte(ny / length * 0.5 + 0.5),
            255,
            byte(0.5 + height(x, y)),
        ]
    });
    TerrainLayerMaps {
        albedo: Some(albedo),
        surface: Some(surface),
        projection,
        ..flat()
    }
}

/// The lowest and highest height of the walkable grid.
fn height_range(grid: &HeightGrid) -> (f32, f32) {
    grid.heights()
        .iter()
        .fold((f32::INFINITY, f32::NEG_INFINITY), |(low, high), &h| {
            (low.min(h), high.max(h))
        })
}

fn smoothstep(a: f32, b: f32, v: f32) -> f32 {
    let t = ((v - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Per point, row-major, by [`point_weights`].
fn weights(grid: &HeightGrid) -> Vec<[u8; 8]> {
    let [size_x, size_z] = grid.size();
    let (low, high) = height_range(grid);
    (0..size_z)
        .flat_map(|iz| (0..size_x).map(move |ix| (ix, iz)))
        .map(|(ix, iz)| {
            let up = grid.normal(ix, iz)[1];
            let rise = (grid.heights()[(iz * size_x + ix) as usize] - low) / (high - low);
            point_weights(up, rise)
        })
        .collect()
}

/// Grass, then dirt by slope (`up` is the normal's y), snow by height (`rise` within the walkable
/// range) and rock on the steepest ground, each laid over what is under it.
fn point_weights(up: f32, rise: f32) -> [u8; 8] {
    let mut share = [1.0, 0.0, 0.0, 0.0];
    for (layer, amount) in [
        (1, 1.0 - smoothstep(0.93, 0.98, up)),
        (3, smoothstep(0.62, 0.72, rise)),
        (2, 1.0 - smoothstep(0.84, 0.92, up)),
    ] {
        share = share.map(|s| s * (1.0 - amount));
        share[layer] += amount;
    }
    let mut point = [0u8; 8];
    for (weight, s) in point.iter_mut().zip(share) {
        *weight = (s * 255.0).round() as u8;
    }
    let sum: i32 = point.iter().map(|&w| i32::from(w)).sum();
    let largest = (0..4).max_by_key(|&i| point[i]).expect("four layers");
    point[largest] = (i32::from(point[largest]) + 255 - sum) as u8;
    point
}

/// The ring around `grid`: its edge heights easing into rolling hills.
fn far_ring(grid: &HeightGrid) -> Result<TerrainFar, Box<dyn Error>> {
    let [size_x, size_z] = grid.size();
    let spacing = grid.spacing();
    let half = [size_x, size_z].map(|side| (side - 1) as f32 * spacing / 2.0);
    let [far_x, far_z] = half.map(|half| (2.0 * (half + RING) / FAR_SPACING).ceil() as u32 + 1);
    let far_half = [far_x, far_z].map(|side| (side - 1) as f32 * FAR_SPACING / 2.0);
    let (low, high) = height_range(grid);
    let height = |x: f32, z: f32| {
        let on_grid = |v: f32, axis: usize| v.clamp(-half[axis], half[axis]);
        let nearest = |v: f32, axis: usize| ((on_grid(v, axis) + half[axis]) / spacing) as u32;
        let edge = grid.heights()[(nearest(z, 1) * size_x + nearest(x, 0)) as usize];
        let hills = low
            + (high - low)
                * (0.35
                    + 0.22 * (x / 130.0).sin() * (z / 170.0).cos()
                    + 0.12 * ((x + z) / 61.0).sin());
        let out = (x.abs() - half[0]).max(z.abs() - half[1]);
        let k = smoothstep(0.0, 160.0, out);
        edge * (1.0 - k) + hills * k
    };
    let mut heights = Vec::new();
    let mut normals = Vec::new();
    let mut weights = Vec::new();
    for iz in 0..far_z {
        for ix in 0..far_x {
            let x = ix as f32 * FAR_SPACING - far_half[0];
            let z = iz as f32 * FAR_SPACING - far_half[1];
            let h = height(x, z);
            let slope = |a: f32, b: f32| (a - b) / (2.0 * FAR_SPACING);
            let normal = Vec3::new(
                slope(height(x - FAR_SPACING, z), height(x + FAR_SPACING, z)),
                1.0,
                slope(height(x, z - FAR_SPACING), height(x, z + FAR_SPACING)),
            )
            .normalize();
            heights.push(h);
            normals.push(normal.to_array());
            weights.push(point_weights(normal.y, (h - low) / (high - low)));
        }
    }
    let hash = grid.content_hash() ^ 0x0066_6172;
    let far = TerrainFar::new(
        [far_x, far_z],
        FAR_SPACING,
        heights.into(),
        normals.into(),
        hash,
    )?;
    Ok(far.with_weights(weights.into(), hash)?)
}

/// A warm sun travelling along `direction`, its shadow box covering the whole grid.
fn sun(direction: Vec3) -> SunData {
    let direction = direction.normalize();
    let view = Mat4::look_to_rh(-direction * 300.0, direction, Vec3::Y);
    SunData {
        direction,
        color: Vec3::new(1.0, 0.95, 0.85) * 2.0,
        light_space: Mat4::orthographic_rh(-190.0, 190.0, -190.0, 190.0, 1.0, 600.0) * view,
        bias: 0.001,
        angular_radius: 0.0,
        cascades: None,
    }
}
