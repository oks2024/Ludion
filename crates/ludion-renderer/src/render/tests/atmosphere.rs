//! The sky drawn from the physical atmosphere (`SkyMode::Atmosphere`).

use super::*;
use crate::air::{Air, transmittance};
use crate::scene::{RenderViewData, SkyMode, ViewPost};
use crate::{CloudData, CloudMode};

const PX: u32 = 128;

/// A sky-only frame under the atmosphere looking along `look`, lit by a white sun travelling along
/// `sun_travel`.
fn sky(look: Vec3, up: Vec3, sun_travel: Vec3) -> RenderScene {
    let mut scene = RenderScene::empty((PX, PX));
    scene.camera = crate::scene::RenderCamera {
        view: Mat4::look_at_rh(Vec3::ZERO, look, up),
        ..origin_camera(PX, PX)
    };
    scene.environment = Some(crate::scene::EnvironmentData {
        sky_zenith: [0.0; 3],
        sky_horizon: [0.0; 3],
        sky_ground: [0.0; 3],
        sun_disc_size: 0.0,
        sun_disc_intensity: 1.0,
        ambient: [0.0; 3],
        ibl_intensity: 1.0,
    });
    scene.sky = SkyMode::Atmosphere { sun: Vec3::ONE };
    scene.sun = Some(test_sun(sun_travel, Vec3::ONE, 0.005));
    scene.post = Some(exact_post());
    scene
}

/// The travel direction of a sun `degrees` above the horizon on the `-Z` side.
fn travel(degrees: f32) -> Vec3 {
    let elevation = degrees.to_radians();
    Vec3::new(0.0, -elevation.sin(), elevation.cos())
}

/// `scene` with these authored sky colours.
fn coloured(mut scene: RenderScene, [zenith, horizon, ground]: [[f32; 3]; 3]) -> RenderScene {
    let environment = scene.environment.as_mut().expect("environment");
    environment.sky_zenith = zenith;
    environment.sky_horizon = horizon;
    environment.sky_ground = ground;
    scene
}

fn under(mut scene: RenderScene, sky: SkyMode) -> RenderScene {
    scene.sky = sky;
    scene
}

const BRIGHT: [[f32; 3]; 3] = [[0.1, 0.2, 0.6], [0.4, 0.5, 0.7], [0.2, 0.2, 0.2]];
const DIM: [[f32; 3]; 3] = [[0.02, 0.03, 0.08], [0.05, 0.05, 0.07], [0.02; 3]];

fn layer(mode: CloudMode) -> CloudData {
    CloudData {
        offset: [120.0, -340.0],
        inv_scale: 1.0 / 400.0,
        cover: 0.55,
        softness: 1.0,
        altitude: 1000.0,
        color: [0.45, 0.46, 0.48],
        shadow: 1.0,
        mode,
    }
}

fn worst(a: &[u8], b: &[u8]) -> u8 {
    a.iter()
        .zip(b)
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap_or(0)
}

/// Blue overhead under a high sun, red along the horizon toward a low one.
///
/// The frame is 8-bit, so a NaN or an infinity cannot be read back as one; the composite writes a
/// NaN as black, which the all-lit check catches.
#[test]
fn needs_gpu_atmosphere_is_blue_overhead_and_red_at_sunset() {
    let Some(renderer) = skip_or_renderer("atmosphere_is_blue_overhead") else {
        return;
    };
    let size = FrameSize::native(PX, PX);

    let noon = sky(Vec3::Y, Vec3::Z, Vec3::new(0.0, -1.0, 0.7));
    let noon = renderer.render(&noon, size).expect("noon");
    let zenith = pixel(&noon, PX / 2, PX / 2);
    assert!(
        zenith[2] > zenith[1] && zenith[1] > zenith[0],
        "zenith {zenith:?}"
    );
    for y in 0..PX {
        for x in 0..PX {
            assert!(pixel(&noon, x, y)[2] > 0, "({x}, {y}) is black");
        }
    }

    let sunset = renderer
        .render(&sky(Vec3::NEG_Z, Vec3::Y, travel(3.0)), size)
        .expect("sunset");
    // A few rows above the middle: the sky just over the horizon, under the sun.
    let horizon = pixel(&sunset, PX / 2, PX / 2 - 4);
    assert!(horizon[0] > horizon[2], "horizon {horizon:?}");
}

/// A sky from 10 km up, clouds above the eye: around an origin up there it is the sky drawn around
/// zero. The atmosphere's colour and the cloud layer read the eye's altitude.
#[test]
fn needs_gpu_the_sky_from_ten_kilometres_holds_still_when_the_origin_rises() {
    let Some(renderer) = skip_or_renderer("sky_from_ten_kilometres") else {
        return;
    };
    let size = FrameSize::native(PX, PX);
    for mode in [CloudMode::Flat, CloudMode::Slab] {
        let draw = |origin: f32| {
            let eye = Vec3::new(0.0, 10_000.0 - origin, 0.0);
            let travel = Vec3::new(0.3, -0.5, 0.8).normalize();
            let mut scene = sky(Vec3::NEG_Z, Vec3::Y, travel);
            scene.origin = Vec3::new(0.0, origin, 0.0);
            let view = Mat4::look_at_rh(eye, eye + Vec3::new(0.0, 0.15, -1.0), Vec3::Y);
            // A far near plane: the reference's own ray is lost in `f32` this high at a near one.
            scene.camera = crate::scene::RenderCamera {
                view,
                projection: Mat4::perspective_rh(1.0, 1.0, 10.0, 20_000.0),
                position: eye,
            };
            scene.clouds = Some(CloudData {
                altitude: 10_600.0 - origin,
                ..layer(mode)
            });
            renderer.render(&scene, size).expect("renders").rgba
        };
        let (zero, moved, at_eye) = (draw(0.0), draw(10_240.0), draw(10_000.0));
        let (from_zero, from_eye) = (worst(&zero, &moved), worst(&at_eye, &moved));
        println!(
            "{mode:?} sky from 10 km: {from_zero} levels from zero's, {from_eye} from the eye's"
        );
        // The zero reference's own ray is the rough one: its eye is 10 km from its origin.
        assert!(from_zero <= 16, "{mode:?}: {from_zero}");
        assert!(from_eye <= 2, "{mode:?}: {from_eye}");
    }
}

/// Without a sun there is nothing to light the air: the atmosphere sky is the gradient.
#[test]
fn needs_gpu_an_atmosphere_without_a_sun_is_the_gradient() {
    let Some(renderer) = skip_or_renderer("atmosphere_without_a_sun") else {
        return;
    };
    let size = FrameSize::native(PX, PX);
    for mode in [None, Some(CloudMode::Flat), Some(CloudMode::Slab)] {
        let draw = |kind| {
            let mut scene = coloured(
                sky(Vec3::new(0.0, 0.3, -1.0), Vec3::Y, travel(30.0)),
                BRIGHT,
            );
            scene.sun = None;
            scene.clouds = mode.map(layer);
            renderer
                .render(&under(scene, kind), size)
                .expect("renders")
                .rgba
        };
        assert!(
            draw(SkyMode::Atmosphere { sun: Vec3::ONE }) == draw(SkyMode::Gradient),
            "{mode:?}"
        );
    }
}

/// One renderer draws both skies over one slab bake, and drawing one leaves the other as it was.
#[test]
fn needs_gpu_one_renderer_draws_both_skies() {
    let Some(renderer) = skip_or_renderer("one_renderer_draws_both_skies") else {
        return;
    };
    let draw = |kind| {
        let mut scene = coloured(
            sky(Vec3::new(0.0, 0.3, -1.0), Vec3::Y, travel(30.0)),
            BRIGHT,
        );
        scene.clouds = Some(layer(CloudMode::Slab));
        renderer
            .render(&under(scene, kind), FrameSize::native(PX, PX))
            .expect("renders")
            .rgba
    };
    let first = draw(SkyMode::Gradient);
    let atmosphere = draw(SkyMode::Atmosphere { sun: Vec3::ONE });
    assert!(first != atmosphere);
    assert!(draw(SkyMode::Gradient) == first);
    assert!(draw(SkyMode::Atmosphere { sun: Vec3::ONE }) == atmosphere);
}

/// A view that drops the sun has nothing to light the air, so it draws the gradient in a frame whose
/// main sky is the atmosphere.
#[test]
fn needs_gpu_a_view_without_the_sun_draws_the_gradient() {
    let Some(renderer) = skip_or_renderer("view_without_the_sun") else {
        return;
    };
    let draw = |kind, sun| {
        let mut scene = coloured(
            sky(Vec3::new(0.0, 0.3, -1.0), Vec3::Y, travel(30.0)),
            BRIGHT,
        );
        scene.clouds = Some(layer(CloudMode::Slab));
        scene.views = vec![RenderViewData {
            name: "feed".into(),
            size: (PX, PX),
            camera: scene.camera,
            layers: u32::MAX,
            lights: u32::MAX,
            sun,
            background: None,
            unlit: false,
            fog: true,
            post: ViewPost::Scene,
            screen_effects: Vec::new(),
        }];
        renderer
            .render_view(&under(scene, kind), 0)
            .expect("view")
            .rgba
    };
    assert!(draw(SkyMode::Atmosphere { sun: Vec3::ONE }, false) == draw(SkyMode::Gradient, false));
    assert!(draw(SkyMode::Atmosphere { sun: Vec3::ONE }, true) != draw(SkyMode::Gradient, true));
}

/// The authored colours play no part while the sun is up, and are the sky once the air is dark.
#[test]
fn needs_gpu_the_authored_gradient_is_the_night_floor() {
    let Some(renderer) = skip_or_renderer("gradient_is_the_night_floor") else {
        return;
    };
    let size = FrameSize::native(PX, PX);
    let draw = |elevation, colours, kind| {
        let scene = coloured(sky(Vec3::NEG_Z, Vec3::Y, travel(elevation)), colours);
        renderer
            .render(&under(scene, kind), size)
            .expect("renders")
            .rgba
    };
    assert!(
        draw(5.0, BRIGHT, SkyMode::Atmosphere { sun: Vec3::ONE })
            == draw(5.0, [[0.0; 3]; 3], SkyMode::Atmosphere { sun: Vec3::ONE })
    );
    let night = worst(
        &draw(-30.0, BRIGHT, SkyMode::Atmosphere { sun: Vec3::ONE }),
        &draw(-30.0, BRIGHT, SkyMode::Gradient),
    );
    assert!(night <= 1, "{night} levels from the gradient");
}

/// The three places a setting sun is watched: overhead, and just over the horizon under the sun and
/// away from it.
fn sunset_sample(renderer: &Renderer, elevation: f32, colours: [[f32; 3]; 3]) -> [[u8; 4]; 3] {
    [
        (Vec3::Y, Vec3::Z, PX / 2),
        (Vec3::NEG_Z, Vec3::Y, PX / 2 - 4),
        (Vec3::Z, Vec3::Y, PX / 2 - 4),
    ]
    .map(|(look, up, y)| {
        let scene = coloured(sky(look, up, travel(elevation)), colours);
        let image = renderer
            .render(&scene, FrameSize::native(PX, PX))
            .expect("renders");
        pixel(&image, PX / 2, y)
    })
}

/// The floor comes in without a jump. The air itself reddens fast under a low sun, so each step over a
/// dim gradient is held against the same step over a black one, and the black one's own steps halve
/// with the sun's: a slope, not a pop.
#[test]
fn needs_gpu_the_sunset_has_no_jump() {
    let Some(renderer) = skip_or_renderer("sunset_has_no_jump") else {
        return;
    };
    let black = [[0.0; 3]; 3];
    let sample =
        |elevation| [DIM, black].map(|colours| sunset_sample(&renderer, elevation, colours));
    let mut last = sample(2.0);
    let (mut worst_dim, mut worst_black, mut worst_excess) = (0, 0, 0);
    for step in 1..=40 {
        let next = sample(2.0 - 0.25 * step as f32);
        for at in 0..3 {
            let [dim, air] = [0, 1].map(|c| i32::from(worst(&last[c][at], &next[c][at])));
            worst_dim = worst_dim.max(dim);
            worst_black = worst_black.max(air);
            worst_excess = worst_excess.max(dim - air);
        }
        last = next;
    }
    println!(
        "worst sunset step: {worst_dim} levels over the dim gradient, {worst_black} over black, \
         {worst_excess} more with the floor"
    );
    assert!(
        worst_excess <= 6,
        "the floor adds {worst_excess} levels to a step"
    );

    let mut last = sunset_sample(&renderer, 0.5, black);
    let mut fine = Vec::new();
    for step in 1..=16 {
        let next = sunset_sample(&renderer, 0.5 - 0.125 * step as f32, black);
        fine.push(
            (0..3)
                .map(|at| worst(&last[at], &next[at]))
                .max()
                .unwrap_or(0),
        );
        last = next;
    }
    println!("black gradient, 0.125 degree steps from 0.5: {fine:?}");
    assert!(fine.iter().all(|&moved| moved <= 12), "{fine:?}");
}

/// The largest difference between adjacent rows in the rows around the horizon of a level camera:
/// ten rows at `PX`, the same angle at any `px`.
fn ground_edge_step(renderer: &Renderer, scene: &RenderScene, px: u32) -> u8 {
    let image = renderer
        .render(scene, FrameSize::native(px, px))
        .expect("renders");
    let scale = px / PX;
    let mut step = 0;
    for y in px / 2 - 5 * scale..px / 2 + 5 * scale - 1 {
        for x in 0..px {
            step = step.max(worst(&pixel(&image, x, y), &pixel(&image, x, y + 1)));
        }
    }
    step
}

const HEADINGS: [(&str, Vec3); 2] = [("toward the sun", Vec3::NEG_Z), ("away from it", Vec3::Z)];

/// No band where the air meets the planet. Toward a low sun the sky is bright and the ground dim, so
/// the ramp between them is steep in rows at this size: it is a slope, an eighth as steep per row at
/// eight times the size.
#[test]
fn needs_gpu_the_ground_edge_has_no_band() {
    let Some(renderer) = skip_or_renderer("ground_edge_has_no_band") else {
        return;
    };
    for elevation in [21.0, 6.0] {
        for ((name, look), bound) in HEADINGS.into_iter().zip([24, 4]) {
            let scene = sky(look, Vec3::Y, travel(elevation));
            let step = ground_edge_step(&renderer, &scene, PX);
            println!("ground edge, sun at {elevation} degrees, {name}: {step} levels");
            assert!(
                step <= bound,
                "{step} levels at {elevation} degrees, {name}"
            );
        }
    }
    let scene = sky(Vec3::NEG_Z, Vec3::Y, travel(6.0));
    let fine = ground_edge_step(&renderer, &scene, 8 * PX);
    println!("ground edge, sun at 6 degrees, toward the sun, 8x the size: {fine} levels");
    assert!(fine <= 4, "{fine} levels");
}

/// An overcast's band over the horizon runs on under it, so it ends in no bar: one would step by 75
/// levels or more.
#[test]
fn needs_gpu_the_ground_edge_has_no_band_under_clouds() {
    let Some(renderer) = skip_or_renderer("ground_edge_under_clouds") else {
        return;
    };
    let mut over = Vec::new();
    for mode in [CloudMode::Flat, CloudMode::Slab] {
        for elevation in [6.0, 1.0] {
            for (name, look) in HEADINGS {
                let mut scene = sky(look, Vec3::Y, travel(elevation));
                scene.clouds = Some(layer(mode));
                let step = ground_edge_step(&renderer, &scene, PX);
                println!("ground edge under {mode:?}, sun at {elevation}, {name}: {step} levels");
                if step > 24 {
                    over.push((mode, elevation, name, step));
                }
            }
        }
    }
    assert!(over.is_empty(), "{over:?}");
}

/// `atmosphere_transmittance_params`: the radius and zenith cosine at a table coordinate.
fn table_params(air: &Air, u: f64, v: f64) -> (f64, f64) {
    let h = ((air.top - air.bottom) * (air.top + air.bottom)).sqrt();
    let rho = h * v;
    let r = (rho * rho + air.bottom * air.bottom).sqrt();
    let d_min = air.top - r;
    let d = d_min + u * (rho + h - d_min);
    let mu = if d > 0.0 {
        ((h * h - rho * rho - d * d) / (2.0 * r * d)).clamp(-1.0, 1.0)
    } else {
        1.0
    };
    (r, mu)
}

/// The rows of a 2D `rgba16float` texture, four values a texel.
pub(super) fn read_rgba16(gpu: &Gpu, texture: &wgpu::Texture) -> Vec<f32> {
    let device = gpu.device();
    let (width, height) = (texture.width(), texture.height());
    let row = (width * 8).div_ceil(256) * 256;
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("rgba16 readback"),
        size: u64::from(row * height),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder =
        device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row),
                rows_per_image: Some(height),
            },
        },
        texture.size(),
    );
    gpu.queue().submit(Some(encoder.finish()));
    let (tx, rx) = std::sync::mpsc::channel();
    buffer.slice(..).map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("the device polls");
    rx.recv().unwrap().expect("the buffer maps");
    let mapped = buffer.slice(..).get_mapped_range().expect("mapped range");
    mapped
        .chunks(row as usize)
        .flat_map(|line| line[..width as usize * 8].chunks(2))
        .map(|b| crate::gi_bake::f16_to_f32(u16::from_le_bytes([b[0], b[1]])))
        .collect()
}

#[test]
fn needs_gpu_the_cpu_air_is_the_transmittance_table() {
    let Some(renderer) = skip_or_renderer("cpu_air_is_the_transmittance_table") else {
        return;
    };
    let noon = sky(Vec3::Y, Vec3::Z, Vec3::new(0.0, -1.0, 0.7));
    renderer
        .render(&noon, FrameSize::native(PX, PX))
        .expect("renders");
    let table = renderer
        .atmosphere
        .get()
        .expect("the tables")
        .transmittance();
    let (width, height) = (table.width(), table.height());
    let texels = read_rgba16(renderer.gpu(), table);
    let mut error = 0.0_f64;
    for y in 0..height {
        for x in 0..width {
            let u = (f64::from(x) + 0.5) / f64::from(width);
            let v = (f64::from(y) + 0.5) / f64::from(height);
            let (r, mu) = table_params(&Air::EARTH, u, v);
            let cpu = transmittance(&Air::EARTH, r, mu);
            let at = ((y * width + x) * 4) as usize;
            for c in 0..3 {
                error = error.max((cpu[c] - f64::from(texels[at + c])).abs());
            }
        }
    }
    println!("cpu air against the {width}x{height} table: worst {error:.5}");
    assert!(error <= 2e-3, "{error}");
}

/// The flat layer under the atmosphere with no colour of its own: what it shows where it covers the
/// sky is the sun's light it scatters.
#[test]
fn needs_gpu_flat_clouds_scatter_the_sun_the_air_lets_through() {
    let Some(renderer) = skip_or_renderer("flat_clouds_scatter_the_sun") else {
        return;
    };
    let size = FrameSize::native(PX, PX);
    // Not an overcast: at cover 1 the sunward tap is as covered as the pixel, and the scatter, which
    // is what that tap leaves open, is zero everywhere.
    let clouds = CloudData {
        cover: 0.6,
        softness: 0.02,
        color: [0.0; 3],
        ..layer(CloudMode::Flat)
    };
    // Looking straight up, so no ray is low enough for the layer's horizon fade.
    let view = |elevation, clouds| {
        let mut scene = sky(Vec3::Y, Vec3::Z, travel(elevation));
        scene.clouds = Some(clouds);
        scene
    };
    // Where the layer is whole: a white one over a black gradient, with no sun to add to it.
    let mask = {
        let white = CloudData {
            color: [1.0; 3],
            ..clouds
        };
        let mut scene = under(view(20.0, white), SkyMode::Gradient);
        scene.sun = None;
        renderer.render(&scene, size).expect("mask")
    };
    let covered: Vec<(u32, u32)> = (0..PX)
        .flat_map(|y| (0..PX).map(move |x| (x, y)))
        .filter(|&(x, y)| pixel(&mask, x, y)[0] == 255)
        .collect();
    println!("{} of {} pixels under whole cloud", covered.len(), PX * PX);
    assert!(covered.len() >= (PX * PX / 20) as usize);

    let [high, low, set] = [20.0, 3.0, -8.0].map(|elevation| {
        renderer
            .render(&view(elevation, clouds), size)
            .expect("renders")
    });
    let lit: Vec<(u32, u32)> = covered
        .iter()
        .copied()
        .filter(|&(x, y)| pixel(&high, x, y)[..3].iter().any(|&c| c >= 8))
        .collect();
    println!("{} of them lit at 20 degrees", lit.len());
    assert!(lit.len() >= 100);
    let [high, low] = [high, low].map(|image| {
        let mut sum = [0_u64; 3];
        for &(x, y) in &lit {
            let texel = pixel(&image, x, y);
            for c in 0..3 {
                sum[c] += u64::from(texel[c]);
            }
        }
        sum
    });
    let redness = |[r, _, b]: [u64; 3]| r as f64 / b.max(1) as f64;
    println!("sums at 20 {high:?}, at 3 {low:?}");
    assert!(redness(low) > redness(high), "{low:?} against {high:?}");
    let brightest = covered
        .iter()
        .flat_map(|&(x, y)| pixel(&set, x, y).into_iter().take(3))
        .max();
    println!("brightest at -8: {brightest:?}");
    assert!(brightest <= Some(1), "lit after sunset: {brightest:?}");
}

/// Marched clouds lose the sun over its own width, as the ground does: no pop as it sets.
#[test]
fn needs_gpu_marched_clouds_set_without_a_pop() {
    let Some(renderer) = skip_or_renderer("marched_clouds_set_without_a_pop") else {
        return;
    };
    let draw = |elevation| {
        let mut scene = sky(Vec3::Y, Vec3::Z, travel(elevation));
        scene.clouds = Some(CloudData {
            cover: 1.0,
            color: [0.0; 3],
            ..layer(CloudMode::Slab)
        });
        renderer
            .render(&scene, FrameSize::native(PX, PX))
            .expect("renders")
            .rgba
    };
    let mut last = draw(1.0);
    let mut steps = Vec::new();
    for step in 1..=12 {
        let next = draw(1.0 - 0.25 * step as f32);
        steps.push(worst(&last, &next));
        last = next;
    }
    println!("marched clouds, 0.25 degree steps from 1 to -2: {steps:?}");
    assert!(steps.iter().all(|&moved| moved <= 17), "{steps:?}");
}
