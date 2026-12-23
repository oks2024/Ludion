//! Ambient light and reflections under the physical atmosphere (`sky_bake.rs`).
//!
//! "Levels" are sRGB steps with the upward irradiance at that sun on linear 0.5, the curve run on
//! past white.

use std::sync::Arc;

use super::*;
use crate::air::Air;
use crate::ibl::IblSky;
use crate::ibl::tests::read_rgba16_mips;
use crate::probe::{ProbeData, ProbeVolume};
use crate::scene::{EnvironmentData, ProbeWorld, RenderCamera, RenderViewData, SkyMode, ViewPost};
use crate::sky_bake::AtmosphereSky;
use crate::{CloudData, CloudMode};

const PX: u32 = 128;
const SPECULAR: u32 = 256;

/// The colours of a moonlit night.
const NIGHT: [[f32; 3]; 3] = [[0.02, 0.03, 0.06], [0.05, 0.06, 0.1], [0.01, 0.01, 0.02]];

fn environment([zenith, horizon, ground]: [[f32; 3]; 3]) -> EnvironmentData {
    EnvironmentData {
        sky_zenith: zenith,
        sky_horizon: horizon,
        sky_ground: ground,
        sun_disc_size: 0.0,
        sun_disc_intensity: 0.0,
        ambient: [0.0; 3],
        ibl_intensity: 1.0,
    }
}

/// The direction toward a sun `degrees` above the horizon on the `-Z` side.
fn to_sun(degrees: f32) -> Vec3 {
    let (sin, cos) = ludion_core::math::sin_cos(degrees.to_radians());
    Vec3::new(0.0, sin, -cos)
}

/// The two cubes of one bake, per mip, six faces of rgba texels.
struct Cubes {
    irradiance: Vec<f32>,
    specular: Vec<Vec<f32>>,
}

fn read(renderer: &Renderer, env: &EnvironmentData, sky: IblSky<'_>, size: u32) -> Cubes {
    let resolved = renderer.ibl().resolve(renderer.gpu(), Some(env), sky, size);
    Cubes {
        irradiance: read_rgba16_mips(renderer.gpu(), resolved.irradiance.texture()).remove(0),
        specular: read_rgba16_mips(renderer.gpu(), resolved.specular.texture()),
    }
}

/// The atmosphere's cubes for a sun of intensity `sun` at `degrees`.
fn bake(renderer: &Renderer, env: &EnvironmentData, degrees: f32, size: u32) -> Cubes {
    let sky = AtmosphereSky {
        to_sun: to_sun(degrees),
        sun: Vec3::splat(4.0),
        air: &Air::EARTH,
        tables: renderer.atmosphere_tables(),
    };
    read(renderer, env, IblSky::Atmosphere(sky), size)
}

/// The mean of the four texels at the centre of each face of an irradiance cube, in face order.
fn axes(irradiance: &[f32]) -> [[f32; 3]; 6] {
    let edge = (irradiance.len() / 24).isqrt();
    std::array::from_fn(|face| {
        std::array::from_fn(|channel| {
            let mut sum = 0.0;
            for y in [edge / 2 - 1, edge / 2] {
                for x in [edge / 2 - 1, edge / 2] {
                    sum += irradiance[((face * edge + y) * edge + x) * 4 + channel];
                }
            }
            sum / 4.0
        })
    })
}

fn luminance([r, g, b]: [f32; 3]) -> f32 {
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// The sRGB curve run on past white, so that a bright texel's steps are not clipped away.
fn levels(linear: f32) -> f32 {
    srgb8_from_linear(linear.max(0.0))
}

fn linear(byte: u8) -> f32 {
    let c = f32::from(byte) / 255.0;
    if c <= 0.040_45 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// The texel and channel at `i` of an output (0 is irradiance, then the specular mips).
fn texel(output: usize, texels: usize, i: usize) -> String {
    let edge = (texels / 24).isqrt();
    let t = i / 4;
    let name = match output {
        0 => "irradiance".to_owned(),
        _ => format!("mip {}", output - 1),
    };
    format!(
        "{name} face {} ({}, {}) channel {}",
        t / (edge * edge),
        t % edge,
        t / edge % edge,
        i % 4
    )
}

/// The largest value so far, with where it was.
#[derive(Default)]
struct Worst(f32, String);

impl Worst {
    fn take(&mut self, value: f32, at: impl FnOnce() -> String) {
        if value > self.0 {
            *self = Worst(value, at());
        }
    }
}

/// From +2 to -8 degrees no texel of the irradiance or of any specular mip pops over a 0.05 degree
/// step. A texel that moves more than 2 levels, more than 0.55 of it in one half, has the step cut in
/// 8, where the largest eighth is at most 0.3 of the whole: a straight slope gives 0.125, the x² tail
/// of the sun setting over its disc 0.234 (and 0.75 as a half), and a jump of share p at least p.
#[test]
fn needs_gpu_a_moving_sun_pops_nothing() {
    let Some(renderer) = skip_or_renderer("a_moving_sun_pops_nothing") else {
        return;
    };
    let env = environment(NIGHT);
    let at = |degrees: f32| -> Vec<Vec<f32>> {
        let cubes = bake(&renderer, &env, degrees, SPECULAR);
        std::iter::once(cubes.irradiance)
            .chain(cubes.specular)
            .collect()
    };
    let mut last = at(2.0);
    let [
        mut step_worst,
        mut shown_worst,
        mut half_worst,
        mut eighth_worst,
    ]: [Worst; 4] = Default::default();
    let mut cut = 0;
    for step in 1..=200 {
        let (from, to) = (2.0 - 0.05 * (step - 1) as f32, 2.0 - 0.05 * step as f32);
        let scale = 0.5 / luminance(axes(&last[0])[2]);
        let next = at(to);
        let moved = |a: f32, b: f32| (levels(b * scale) - levels(a * scale)).abs();
        let mut middle = None;
        let mut suspects = Vec::new();
        for (output, (a, b)) in last.iter().zip(&next).enumerate() {
            for i in (0..a.len()).filter(|i| i % 4 != 3) {
                let whole = moved(a[i], b[i]);
                let place = || format!("{from} degrees, {}", texel(output, a.len(), i));
                step_worst.take(whole, place);
                shown_worst.take(moved(a[i].min(1.0 / scale), b[i].min(1.0 / scale)), place);
                if whole <= 2.0 {
                    continue;
                }
                let middle = middle.get_or_insert_with(|| at((from + to) / 2.0));
                let half = moved(a[i], middle[output][i]).max(moved(middle[output][i], b[i]));
                half_worst.take(half / whole, place);
                if half > 0.55 * whole {
                    suspects.push((output, i));
                }
            }
        }
        if !suspects.is_empty() {
            cut += 1;
            let eighths: Vec<Vec<Vec<f32>>> = (1..8)
                .map(|k| at(from + (to - from) * k as f32 / 8.0))
                .collect();
            for (output, i) in suspects {
                let samples: Vec<f32> = std::iter::once(&last)
                    .chain(&eighths)
                    .chain(std::iter::once(&next))
                    .map(|cubes| cubes[output][i])
                    .collect();
                let largest = samples
                    .windows(2)
                    .map(|w| moved(w[0], w[1]))
                    .fold(0.0, f32::max);
                let share = largest / moved(samples[0], samples[8]);
                eighth_worst.take(share, || {
                    let fine: Vec<f32> = samples.iter().map(|v| levels(v * scale)).collect();
                    format!(
                        "{from} degrees, {}, levels {fine:.3?}",
                        texel(output, last[output].len(), i)
                    )
                });
            }
        }
        last = next;
    }
    for (name, worst) in [
        ("0.05 degree step, levels", &step_worst),
        ("same, clamped at white", &shown_worst),
        ("half over whole", &half_worst),
        ("eighth over whole", &eighth_worst),
    ] {
        println!("worst {name}: {:.3} (from {})", worst.0, worst.1);
    }
    println!("{cut} steps cut in 8");
    assert!(
        eighth_worst.0 <= 0.3,
        "{}: {}",
        eighth_worst.0,
        eighth_worst.1
    );
}

/// A probe-free lit floor and box under the atmosphere, with a sun at `degrees`.
fn scene(degrees: f32, colours: [[f32; 3]; 3]) -> RenderScene {
    let mut scene = RenderScene::empty((PX, PX));
    let eye = Vec3::new(0.0, 4.0, -9.0);
    scene.camera = RenderCamera {
        view: Mat4::look_at_rh(eye, Vec3::new(0.0, 1.0, 0.0), Vec3::Y),
        position: eye,
        ..origin_camera(PX, PX)
    };
    scene.environment = Some(environment(colours));
    scene.sky = SkyMode::Atmosphere {
        sun: Vec3::splat(4.0),
    };
    scene.sun = Some(test_sun(-to_sun(degrees), Vec3::ONE, 0.005));
    scene.meshes = vec![
        ground(30.0),
        cube(Vec3::new(0.0, 1.0, 0.0), Vec3::splat(2.0), [1.0; 4]),
    ]
    .into();
    scene.post = Some(exact_post());
    scene
}

fn bakes(renderer: &Renderer) -> u64 {
    renderer
        .ibl()
        .sky_bake(renderer.gpu().device())
        .bake_count()
}

fn draw(renderer: &Renderer, scene: &RenderScene) -> Vec<u8> {
    renderer
        .render(scene, FrameSize::native(PX, PX))
        .expect("renders")
        .rgba
}

/// A secondary view from the main camera.
fn feed(scene: &RenderScene, sun: bool) -> RenderViewData {
    RenderViewData {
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
    }
}

#[test]
fn needs_gpu_a_still_sun_bakes_once() {
    let Some(renderer) = skip_or_renderer("a_still_sun_bakes_once") else {
        return;
    };
    let still = scene(30.0, NIGHT);
    for _ in 0..3 {
        draw(&renderer, &still);
    }
    assert_eq!(bakes(&renderer), 1);
    let mut moved = scene(30.05, NIGHT);
    draw(&renderer, &moved);
    assert_eq!(bakes(&renderer), 2);
    for sun in [false, true] {
        moved.views = vec![feed(&moved, sun)];
        renderer.render_view(&moved, 0).expect("view");
        draw(&renderer, &moved);
        assert_eq!(bakes(&renderer), 2, "a view with sun: {sun}");
    }
}

#[test]
fn needs_gpu_a_moving_sun_with_a_view_bakes_once_a_frame() {
    for sun in [true, false] {
        let Some(renderer) = skip_or_renderer("a_moving_sun_with_a_view") else {
            return;
        };
        for degrees in [30.0, 30.05, 30.1] {
            let mut frame = scene(degrees, NIGHT);
            frame.views = vec![feed(&frame, sun)];
            draw(&renderer, &frame);
        }
        assert_eq!(bakes(&renderer), 3, "a view with sun: {sun}");
    }
}

#[test]
fn needs_gpu_a_view_at_a_new_sun_leaves_the_frames_sky() {
    let Some(renderer) = skip_or_renderer("a_view_at_a_new_sun") else {
        return;
    };
    let plain = scene(30.0, NIGHT);
    let mut watched = plain.clone();
    watched.views = vec![feed(&watched, true)];
    draw(&renderer, &scene(3.0, NIGHT));
    let first = draw(&renderer, &watched);
    assert!(first == draw(&renderer, &plain));
}

#[test]
fn needs_gpu_a_bake_keeps_no_history() {
    let [Some(travelled), Some(fresh)] = [(); 2].map(|()| skip_or_renderer("no_history")) else {
        return;
    };
    for degrees in [60.0, 21.0, 3.0, -1.0, -8.0] {
        draw(&travelled, &scene(degrees, NIGHT));
    }
    let last = scene(6.0, NIGHT);
    assert!(draw(&travelled, &last) == draw(&fresh, &last));
    assert_eq!(bakes(&travelled), 6);
    let env = environment(NIGHT);
    let [a, b] = [&travelled, &fresh].map(|r| bake(r, &env, 6.0, SPECULAR));
    assert!(a.irradiance == b.irradiance);
    assert!(a.specular == b.specular);
}

fn probe(position: Vec3, radius: f32) -> ProbeData {
    ProbeData {
        entity: ludion_core::ids::EntityId::new(7, 0),
        position,
        world_position: position,
        rotation: ludion_core::math::glam::Quat::IDENTITY,
        volume: ProbeVolume::Sphere { radius },
        blend: 0.0,
        priority: 0,
    }
}

/// A probe's capture bakes its own sun's sky and leaves the main frame's alone.
#[test]
fn needs_gpu_a_capture_at_another_sun_leaves_the_frames_sky() {
    let Some(renderer) = skip_or_renderer("capture_at_another_sun") else {
        return;
    };
    let live = scene(30.0, NIGHT);
    let plain = draw(&renderer, &live);
    let mut probed = live.clone();
    // Far above anything the camera sees.
    probed.probes = vec![probe(Vec3::new(0.0, 100.0, 0.0), 1.0)];
    probed.probe_world = Some(ProbeWorld::new(scene(3.0, NIGHT)));
    assert!(draw(&renderer, &probed) == plain);
    assert!(draw(&renderer, &probed) == plain);
}

#[test]
fn needs_gpu_a_capture_at_another_sun_bakes_once() {
    let Some(renderer) = skip_or_renderer("capture_bakes_once") else {
        return;
    };
    let mut probed = scene(30.0, NIGHT);
    probed.probes = vec![probe(Vec3::new(0.0, 100.0, 0.0), 1.0)];
    probed.probe_world = Some(ProbeWorld::new(scene(3.0, NIGHT)));
    draw(&renderer, &probed);
    assert_eq!(bakes(&renderer), 2, "the capture and the frame");
    draw(&renderer, &probed);
    assert_eq!(bakes(&renderer), 2, "a second frame");
}

#[test]
fn needs_gpu_a_probe_follows_the_atmosphere() {
    let Some(renderer) = skip_or_renderer("a_probe_follows_the_atmosphere") else {
        return;
    };
    const EXPOSURE: f32 = 0.25;
    // A mirror ball over the floor, inside the probe, and no direct sun to glint on it.
    let mirror_scene = |degrees| {
        let mut scene = scene(degrees, NIGHT);
        scene.sun.as_mut().expect("sun").color = Vec3::ZERO;
        let mut ball = cube(Vec3::new(0.0, 1.5, 0.0), Vec3::splat(3.0), [1.0; 4]);
        ball.shape = MeshShape::Sphere;
        ball.material = [0.0, 1.0, 0.0];
        scene.meshes = vec![ground(30.0), ball].into();
        scene.probes = vec![probe(Vec3::new(0.0, 4.0, 0.0), 20.0)];
        // Held under white, so that a bright pixel reads its value.
        scene.post = Some(PostData {
            exposure: EXPOSURE,
            ..exact_post()
        });
        scene
    };

    let mut stale = mirror_scene(60.0);
    let mut night = mirror_scene(-8.0);
    night.probes.clear();
    stale.probe_world = Some(ProbeWorld::new(night));
    let frame = renderer
        .render(&stale, FrameSize::native(PX, PX))
        .expect("renders");
    let sky = bake(&renderer, &environment(NIGHT), 60.0, SPECULAR);
    let brightest_sky = sky.specular[0]
        .chunks_exact(4)
        .map(|t| luminance([t[0], t[1], t[2]]))
        .fold(0.0, f32::max);
    let brightest = frame
        .rgba
        .chunks_exact(4)
        .map(|p| luminance([linear(p[0]), linear(p[1]), linear(p[2])]))
        .fold(0.0, f32::max)
        / EXPOSURE;
    assert!(brightest < 1.0 / EXPOSURE, "the frame clipped");
    println!("brightest pixel {brightest:.4}, brightest live sky texel {brightest_sky:.4}");
    assert!(brightest <= 2.0 * brightest_sky);

    for degrees in [60.0, 3.0, -8.0] {
        let same = mirror_scene(degrees);
        let measured = renderer.read_probe_irradiance(&same).expect("irradiance");
        assert_eq!(measured[0].baked, measured[0].live, "at {degrees}");
    }
}

/// With the sun 8 degrees down the atmosphere lights a scene at least nearly as much as the authored
/// night sky alone.
#[test]
fn needs_gpu_night_is_not_darker_than_the_gradient() {
    let Some(renderer) = skip_or_renderer("night_is_not_darker") else {
        return;
    };
    let env = environment(NIGHT);
    let air = axes(&bake(&renderer, &env, -8.0, SPECULAR).irradiance);
    let gradient = axes(&read(&renderer, &env, IblSky::Gradient, SPECULAR).irradiance);
    let mut least = f32::MAX;
    for face in 0..6 {
        for channel in 0..3 {
            least = least.min(air[face][channel] / gradient[face][channel]);
        }
    }
    println!("at -8 degrees the irradiance is at least {least:.4} of the gradient's");
    assert!(least >= 0.95, "{least}");
}

/// A box and a mirror ball seen from the sun's side, lit by the sky alone: their pixels in linear.
fn shaded(
    renderer: &Renderer,
    degrees: f32,
    sky: Option<SkyMode>,
    clouds: Option<CloudData>,
) -> [[f32; 3]; 2] {
    let mut scene = scene(degrees, [[0.1, 0.2, 0.6], [0.4, 0.5, 0.7], [0.2; 3]]);
    scene.sun.as_mut().expect("sun").color = Vec3::ZERO;
    if let Some(sky) = sky {
        scene.sky = sky;
    }
    scene.clouds = clouds;
    let eye = Vec3::new(0.0, 1.5, -8.0);
    scene.camera = RenderCamera {
        view: Mat4::look_at_rh(eye, Vec3::new(0.0, 1.5, 0.0), Vec3::Y),
        position: eye,
        ..origin_camera(PX, PX)
    };
    let mut ball = cube(Vec3::new(-2.0, 1.5, 0.0), Vec3::splat(2.0), [1.0; 4]);
    ball.shape = MeshShape::Sphere;
    ball.material = [0.0, 1.0, 0.0];
    let block = cube(Vec3::new(2.0, 1.5, 0.0), Vec3::splat(2.0), [1.0; 4]);
    let points = [Vec3::new(2.0, 1.5, -1.0), Vec3::new(-2.0, 1.5, -1.0)];
    scene.meshes = vec![ball, block].into();
    let image = renderer
        .render(&scene, FrameSize::native(PX, PX))
        .expect("renders");
    points.map(|point| {
        let (x, y) = pixel_of(&scene, point, PX, PX);
        let [r, g, b, _] = pixel(&image, x, y);
        [linear(r), linear(g), linear(b)]
    })
}

/// The face toward a setting sun takes its colour from the sky.
#[test]
fn needs_gpu_the_shade_toward_a_sunset_is_redder() {
    let Some(renderer) = skip_or_renderer("shade_toward_a_sunset") else {
        return;
    };
    let [high, low] = [60.0, 3.0].map(|degrees| shaded(&renderer, degrees, None, None)[0]);
    println!("the box face toward the sun: at 60 {high:.4?}, at 3 {low:.4?}");
    assert!(low[0] / low[2] > high[0] / high[2]);
}

/// Overcast clouds take the ambient light and the reflections toward their colour under both skies.
#[test]
fn needs_gpu_overcast_blends_toward_the_cloud_colour() {
    let Some(renderer) = skip_or_renderer("overcast_blends") else {
        return;
    };
    let color = [0.5, 0.1, 0.1];
    let layer = |cover| CloudData {
        offset: [0.0; 2],
        inv_scale: 1.0 / 400.0,
        cover,
        softness: 1.0,
        altitude: 1000.0,
        color,
        shadow: 1.0,
        mode: CloudMode::Flat,
    };
    let away =
        |pixel: [f32; 3]| -> f32 { pixel.iter().zip(color).map(|(p, c)| (p - c).abs()).sum() };
    for degrees in [60.0, 3.0] {
        for (name, sky) in [("atmosphere", None), ("gradient", Some(SkyMode::Gradient))] {
            let drawn =
                [0.0, 0.5, 1.0].map(|cover| shaded(&renderer, degrees, sky, Some(layer(cover))));
            for (at, what) in ["box", "mirror"].into_iter().enumerate() {
                let values = drawn.map(|frame| frame[at]);
                println!("{name} at {degrees}, {what}, cover 0 / 0.5 / 1: {values:.4?}");
                assert!(
                    away(values[0]) > away(values[1]) && away(values[1]) > away(values[2]),
                    "{name} at {degrees}, {what}: {values:?}"
                );
            }
        }
    }
}

/// At the texel normals of every `stride`th texel of an `m` cube, the integral over the `source` cube
/// weighted by solid angle and `weight(n · l)`, beside the same texel of `baked`. The worst
/// difference over the integral's brightest value.
fn error(source: &[f32], baked: &[f32], stride: usize, weight: impl Fn(f32) -> f32) -> f32 {
    let direction = |face: usize, x: usize, y: usize, edge: usize| {
        let u = (x as f32 + 0.5) / edge as f32 * 2.0 - 1.0;
        let v = (y as f32 + 0.5) / edge as f32 * 2.0 - 1.0;
        let d = match face {
            0 => Vec3::new(1.0, -v, -u),
            1 => Vec3::new(-1.0, -v, u),
            2 => Vec3::new(u, 1.0, v),
            3 => Vec3::new(u, -1.0, -v),
            4 => Vec3::new(u, -v, 1.0),
            _ => Vec3::new(-u, -v, -1.0),
        };
        (d.normalize(), (1.0 + u * u + v * v).powf(-1.5))
    };
    let edge = |texels: &[f32]| (texels.len() / 24).isqrt();
    let (n, m) = (edge(source), edge(baked));
    let lights: Vec<(Vec3, f32, Vec3)> = (0..6 * n * n)
        .map(|i| {
            let (d, solid) = direction(i / (n * n), i % n, i / n % n, n);
            (d, solid, Vec3::from_slice(&source[4 * i..4 * i + 3]))
        })
        .collect();
    let (mut worst, mut brightest) = (0.0f32, 0.0f32);
    for i in (0..6 * m * m).step_by(stride) {
        let (normal, _) = direction(i / (m * m), i % m, i / m % m, m);
        let (mut sum, mut total) = (Vec3::ZERO, 0.0);
        for &(l, solid, radiance) in &lights {
            let w = weight(normal.dot(l).max(0.0)) * solid;
            sum += radiance * w;
            total += w;
        }
        let exact = sum / total;
        let held = Vec3::from_slice(&baked[4 * i..4 * i + 3]);
        worst = worst.max((held - exact).abs().max_element());
        brightest = brightest.max(exact.max_element());
    }
    worst / brightest
}

/// The irradiance and the two roughest mips against the integrals over the marched 64 cube, which is
/// mip 0 of a bake of specular size 64.
#[test]
fn needs_gpu_the_bake_is_close_to_the_integral() {
    let Some(renderer) = skip_or_renderer("close_to_the_integral") else {
        return;
    };
    let env = environment(NIGHT);
    let (mut irradiance, mut mip16, mut mip8) = (0.0f32, 0.0f32, 0.0f32);
    for degrees in [60.0, 21.0, 6.0, 1.0, -3.0, -8.0] {
        let source = bake(&renderer, &env, degrees, 64).specular.remove(0);
        let baked = bake(&renderer, &env, degrees, SPECULAR);
        let lobe = |mip: u32| {
            let a2 = crate::lobe::mip_roughness(mip, 5).powi(4);
            move |ndl: f32| {
                let d = (1.0 + ndl) * 0.5 * (a2 - 1.0) + 1.0;
                ndl * a2 / (d * d)
            }
        };
        irradiance = irradiance.max(error(&source, &baked.irradiance, 7, |cos| cos));
        mip16 = mip16.max(error(&source, &baked.specular[4], 7, lobe(4)));
        mip8 = mip8.max(error(&source, &baked.specular[5], 1, lobe(5)));
    }
    println!(
        "worst error: irradiance {:.3}%, mip 16 {:.3}%, mip 8 {:.3}%",
        irradiance * 100.0,
        mip16 * 100.0,
        mip8 * 100.0
    );
    assert!(irradiance <= 0.03, "irradiance {irradiance}");
    assert!(mip16 <= 0.06 && mip8 <= 0.06, "mips {mip16} {mip8}");
}

/// A sun of zero colour costs no bounce bake when it moves, and no shafts.
#[test]
fn needs_gpu_a_dark_sun_costs_nothing() {
    let Some(renderer) = skip_or_renderer("a_dark_sun") else {
        return;
    };
    let grid = crate::scene::WorldVoxelGrid {
        origin: Vec3::ZERO,
        cell_size: 1.0,
        extent: [2, 2, 2],
        occupancy: vec![true; 8],
        albedo: vec![[1.0; 4]; 8],
        emissive: vec![0.0; 8],
        hash: 0,
    }
    .sealed();
    let mut scene = scene(30.0, NIGHT);
    scene.voxel = Some(Arc::new(grid));
    scene.gi = Some(crate::scene::GiData {
        probe_spacing: 2.0,
        normal_bias: 0.25,
        sky_visibility: 1.0,
        bounce: 0.5,
        count: [2; 3],
        origin: Vec3::ZERO,
        span: Vec3::splat(2.0),
    });
    let mut post = exact_post();
    post.shafts = 1.0;
    post.fog_density = 0.02;
    scene.post = Some(post);
    assert!(PostChain::for_scene(&scene).shafts);
    let mut counts = Vec::new();
    for degrees in [30.0, -20.0] {
        let sun = scene.sun.as_mut().expect("sun");
        sun.color = Vec3::ZERO;
        sun.direction = -to_sun(degrees);
        assert!(!PostChain::for_scene(&scene).shafts);
        draw(&renderer, &scene);
        counts.push(renderer.gi_bake.bake_count());
    }
    assert_eq!(counts[0], counts[1]);
}
