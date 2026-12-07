//! The ground drawn from a baked `kind: terrain` recipe: noise relief, a stamped hill and a valley
//! cut along a path, under one sun, rendered headless to a PNG. Four flat-colour layers cover it:
//! grass on the low flats, dirt on the slopes, rock on the steep faces and snow on the heights.
//!
//! ```text
//! cargo run -p ludion-renderer --example terrain_draw --release -- target/terrain_draw.png
//! ```
//!
//! The output path is the first argument; it defaults to `target/terrain_draw.png`.

use std::error::Error;

use ludion_core::math::glam::{Mat4, Vec3};
use ludion_renderer::{
    DEFAULT_POROSITY, FrameSize, RenderScene, Renderer, SunData, TerrainDraw, TerrainLayer,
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
    )?;

    let mut scene = RenderScene::empty((WIDTH, HEIGHT));
    let eye = Vec3::new(-125.0, 80.0, 105.0);
    scene.camera.position = eye;
    scene.camera.view = Mat4::look_at_rh(eye, Vec3::new(-5.0, -10.0, -5.0), Vec3::Y);
    scene.camera.projection = Mat4::perspective_rh(
        60.0_f32.to_radians(),
        WIDTH as f32 / HEIGHT as f32,
        1.0,
        600.0,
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

/// Per point, row-major: grass, then dirt by slope, snow by height and rock on the steepest ground,
/// each laid over what is under it.
fn weights(grid: &HeightGrid) -> Vec<[u8; 8]> {
    let [size_x, size_z] = grid.size();
    let (low, high) = grid
        .heights()
        .iter()
        .fold((f32::INFINITY, f32::NEG_INFINITY), |(low, high), &h| {
            (low.min(h), high.max(h))
        });
    let smoothstep = |a: f32, b: f32, v: f32| {
        let t = ((v - a) / (b - a)).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    };
    (0..size_z)
        .flat_map(|iz| (0..size_x).map(move |ix| (ix, iz)))
        .map(|(ix, iz)| {
            let up = grid.normal(ix, iz)[1];
            let rise = (grid.heights()[(iz * size_x + ix) as usize] - low) / (high - low);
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
        })
        .collect()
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
