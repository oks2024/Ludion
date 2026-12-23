//! Ambient light and reflections under the physical atmosphere (`sky_bake.rs`).
//!
//! "Levels" are sRGB steps with the upward irradiance at that sun on linear 0.5, the curve run on
//! past white.

use std::sync::Arc;

use super::*;
use crate::air::{self, Air, AirSky};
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

pub(super) fn probe(position: Vec3, radius: f32) -> ProbeData {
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

/// Overcast clouds take the ambient light and the reflections toward their colour under both skies,
/// the one the frame's sun gives them under the atmosphere.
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
    let authored = [[0.1, 0.2, 0.6], [0.4, 0.5, 0.7], [0.2; 3]];
    let air_sky = AirSky::new(&Air::EARTH);
    for degrees in [60.0, 3.0] {
        let y = to_sun(degrees).y;
        let live = live_cloud_colour(
            color,
            air_sky.light(y).clouds,
            &environment(authored),
            air::night(y),
        );
        for (name, sky) in [("atmosphere", None), ("gradient", Some(SkyMode::Gradient))] {
            let drawn =
                [0.0, 0.5, 1.0].map(|cover| shaded(&renderer, degrees, sky, Some(layer(cover))));
            let target = if sky.is_none() { live } else { color };
            let away = |pixel: [f32; 3]| -> f32 {
                pixel.iter().zip(target).map(|(p, c)| (p - c).abs()).sum()
            };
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

/// The sun's strength above the air in the probe-sunlight room.
const ROOM_SUN: f32 = 3.0;

/// The wall points the room's mirror floor is read at: the back wall and the left wall face the sun,
/// the right wall is turned from it.
const WALLS: [(&str, Vec3); 3] = [
    ("back", Vec3::new(-2.5, 1.5, -4.0)),
    ("left", Vec3::new(-3.0, 1.0, -2.0)),
    ("right", Vec3::new(3.0, 1.0, -1.0)),
];

/// An open-topped room of grey walls on a mirror floor inside one box probe, under the atmosphere
/// with the sun `degrees` up over the camera's right shoulder, coloured as the air leaves it.
fn room(degrees: f32) -> RenderScene {
    let mut scene = scene(degrees, NIGHT);
    let (sin, cos) = ludion_core::math::sin_cos(degrees.to_radians());
    let to_sun = Vec3::new(0.5 * cos, sin, 0.866_025_4 * cos).normalize();
    let color = crate::air::sunlight(&Air::EARTH, to_sun.y) * ROOM_SUN;
    scene.sky = SkyMode::Atmosphere {
        sun: Vec3::splat(ROOM_SUN),
    };
    scene.sun = Some(test_sun(-to_sun, color, 0.005));
    let eye = Vec3::new(0.0, 2.5, 5.0);
    scene.camera = RenderCamera {
        view: Mat4::look_at_rh(eye, Vec3::new(0.0, 0.3, -1.5), Vec3::Y),
        position: eye,
        ..origin_camera(PX, PX)
    };
    let mut floor = ground(30.0);
    floor.color = [1.0; 4];
    floor.material = [0.0, 1.0, 0.0];
    let wall = |at, size| cube(at, size, [0.6, 0.6, 0.6, 1.0]);
    scene.meshes = vec![
        floor,
        wall(Vec3::new(0.0, 2.0, -4.1), Vec3::new(6.4, 4.0, 0.2)),
        wall(Vec3::new(-3.1, 2.0, 0.0), Vec3::new(0.2, 4.0, 8.0)),
        wall(Vec3::new(3.1, 2.0, 0.0), Vec3::new(0.2, 4.0, 8.0)),
    ]
    .into();
    let mut held = probe(Vec3::new(0.0, 2.0, 0.0), 1.0);
    held.volume = ProbeVolume::Box {
        extent: Vec3::new(3.0, 2.0, 4.0),
    };
    scene.probes = vec![held];
    scene.post = Some(PostData {
        exposure: 0.5,
        ..exact_post()
    });
    scene
}

/// `live` with its probes capturing `world`.
fn captured_from(mut live: RenderScene, world: RenderScene) -> RenderScene {
    live.probe_world = Some(ProbeWorld::new(world));
    live
}

/// `scene` with a sun that gives no light.
fn without_sunlight(mut scene: RenderScene) -> RenderScene {
    scene.sun.as_mut().expect("sun").color = Vec3::ZERO;
    scene
}

/// The floor pixels that mirror the wall points.
fn mirrored(renderer: &Renderer, scene: &RenderScene) -> [[u8; 3]; 3] {
    let image = renderer
        .render(scene, FrameSize::native(PX, PX))
        .expect("renders");
    WALLS.map(|(_, at)| {
        let (x, y) = pixel_of(scene, Vec3::new(at.x, -at.y, at.z), PX, PX);
        let [r, g, b, _] = pixel(&image, x, y);
        assert!(r < 255 && g < 255 && b < 255, "clipped at {x}, {y}");
        [r, g, b]
    })
}

fn assert_within(got: [[u8; 3]; 3], want: [[u8; 3]; 3], levels: u8, what: &str) {
    for ((name, _), (got, want)) in WALLS.iter().zip(got.iter().zip(want)) {
        let close = got.iter().zip(want).all(|(g, w)| g.abs_diff(w) <= levels);
        assert!(close, "{what}, {name} wall: {got:?} against {want:?}");
    }
}

/// `live`'s floor made a blended pane of the same mirror.
fn blended_floor(mut live: RenderScene) -> RenderScene {
    let mut meshes: Vec<_> = live.meshes.iter().copied().collect();
    let floor = meshes.remove(0);
    live.meshes = meshes.into();
    live.blended = vec![crate::scene::BlendedMesh {
        instance: floor,
        mode: crate::scene::BlendMode::Alpha,
        lit: true,
        nearest: false,
        group: 0,
    }];
    live
}

/// `scene` with a roof that keeps the live sun off the mirror floor, so only the reflections can show
/// it.
fn roofed(mut scene: RenderScene) -> RenderScene {
    let mut meshes: Vec<_> = scene.meshes.iter().copied().collect();
    meshes.push(cube(
        Vec3::new(0.0, 8.0, 0.0),
        Vec3::new(30.0, 0.2, 30.0),
        [1.0; 4],
    ));
    scene.meshes = meshes.into();
    scene
}

/// Under the sun it was captured at, the whole picture is within 3 levels of the one a capture with
/// the sunlight in it draws, shadow edges included.
#[test]
fn needs_gpu_probe_sunlight_under_a_still_sun_keeps_its_picture() {
    const SIZE: u32 = 512;
    let renderers = [(); 2].map(|()| skip_or_renderer("probe_sunlight_still"));
    let [Some(split), Some(whole)] = renderers else {
        return;
    };
    whole.probes.unsplit.set(true);
    let scene = captured_from(room(40.0), room(40.0));
    let [got, want] = [&split, &whole].map(|renderer| {
        renderer
            .render(&scene, FrameSize::native(SIZE, SIZE))
            .expect("renders")
            .rgba
    });
    assert!(split.probes.cubes().expect("captured").sunlight.is_some());
    assert!(whole.probes.cubes().expect("captured").sunlight.is_none());
    let apart: Vec<u8> = got.iter().zip(&want).map(|(g, w)| g.abs_diff(*w)).collect();
    let worst = apart.iter().copied().max().unwrap_or(0);
    let over = apart.iter().filter(|&&d| d > 3).count();
    println!("still sun, whole picture: worst {worst} levels, {over} channels over 3");
    assert!(worst <= 3, "{worst} levels, {over} channels over 3");
}

/// A capture by day shows no sunlit surfaces after sunset, on the opaque floor and on a blended one.
#[test]
fn needs_gpu_probe_sunlight_goes_out_at_sunset() {
    let Some(renderer) = skip_or_renderer("probe_sunlight_sunset") else {
        return;
    };
    let floors = [
        ("opaque", (|scene| scene) as fn(RenderScene) -> RenderScene),
        ("blended", blended_floor),
    ]
    .map(|(floor, as_floor)| {
        let [sunlit, unlit] = [room(40.0), without_sunlight(room(40.0))]
            .map(|world| mirrored(&renderer, &captured_from(as_floor(room(-8.0)), world)));
        println!("{floor} floor after sunset: captured with sun {sunlit:?}, without {unlit:?}");
        (floor, sunlit, unlit)
    });
    for (floor, sunlit, unlit) in floors {
        assert_within(sunlit, unlit, 2, floor);
    }
}

#[test]
fn needs_gpu_probe_sunlight_adds_no_gi_bake() {
    let Some(renderer) = skip_or_renderer("probe_sunlight_gi") else {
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
    let mut scene = room(40.0);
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
    draw(&renderer, &scene);
    let bakes = renderer.gi_bake.bake_count();
    println!("GI bakes for one capture and one frame: {bakes}");
    assert_eq!(bakes, GI_BAKES);
}

/// What the same scene ran before the capture was split.
const GI_BAKES: u32 = 1;

/// Every level of the resident sunlight cubes, `None` when the probes hold no sunlight.
fn sunlight_texels(renderer: &Renderer) -> Option<Vec<f32>> {
    let cubes = renderer.probes.cubes().expect("captured");
    assert_eq!(cubes.sunlight_slots, [cubes.sunlight.is_some()]);
    cubes.sunlight.map(|(texture, _)| {
        read_rgba16_mips(renderer.gpu(), &texture)
            .into_iter()
            .flatten()
            .collect()
    })
}

fn exposed(mut scene: RenderScene, exposure: f32) -> RenderScene {
    scene.post.as_mut().expect("post").exposure = exposure;
    scene
}

/// The mean linear colour of the 25 floor pixels around each mirrored wall point, dithered so that
/// the mean resolves well under one level.
fn mirrored_means(renderer: &Renderer, mut scene: RenderScene) -> [[f32; 3]; 3] {
    scene.post.as_mut().expect("post").dither = true;
    let image = renderer
        .render(&scene, FrameSize::native(PX, PX))
        .expect("renders");
    WALLS.map(|(_, at)| {
        let (x, y) = pixel_of(&scene, Vec3::new(at.x, -at.y, at.z), PX, PX);
        let mut mean = [0.0; 3];
        for y in y - 2..=y + 2 {
            for x in x - 2..=x + 2 {
                let [r, g, b, _] = pixel(&image, x, y);
                assert!(r < 255 && g < 255 && b < 255, "clipped at {x}, {y}");
                for (mean, byte) in mean.iter_mut().zip([r, g, b]) {
                    *mean += linear(byte) / 25.0;
                }
            }
        }
        mean
    })
}

/// What the live sun adds to the reflections of a capture taken at another sun height has the live
/// sun's colour: neither the captured sun's colour nor anything divided by it.
#[test]
fn needs_gpu_probe_sunlight_takes_the_live_suns_colour() {
    let Some(renderer) = skip_or_renderer("probe_sunlight_colour") else {
        return;
    };
    for (captured, live, exposure) in [(3.0, 40.0, 0.5), (40.0, 3.0, 1.0)] {
        let lit = exposed(room(live), exposure);
        let color = lit.sun.expect("sun").color;
        let [with, without] = [lit.clone(), without_sunlight(lit)]
            .map(|scene| mirrored_means(&renderer, captured_from(scene, room(captured))));
        for (at, (name, _)) in WALLS.iter().enumerate().take(2) {
            let added = |c: usize| with[at][c] - without[at][c];
            let (got, want) = (added(0) / added(2), color.x / color.z);
            println!(
                "captured {captured}, live {live}, {name} wall, linear: {:.4?} against {:.4?} \
                 without the live sun; added red/blue {got:.4}, the sun's {want:.4}",
                with[at], without[at]
            );
            assert!(
                (got / want - 1.0).abs() <= 0.05,
                "{name} wall: {got} {want}"
            );
        }
    }
}

/// A capture whose sun gives no light holds no sunlight, whatever the live sun does.
#[test]
fn needs_gpu_probe_sunlight_needs_light_at_the_capture() {
    let Some(renderer) = skip_or_renderer("probe_sunlight_no_light") else {
        return;
    };
    let frames = |captured| {
        [room(60.0), without_sunlight(room(60.0))]
            .map(|live| draw(&renderer, &captured_from(roofed(live), room(captured))))
    };
    let [lit, dark] = frames(-8.0);
    assert!(lit == dark, "the live sun shows in the reflections");
    assert!(sunlight_texels(&renderer).is_none());
    let cubes = renderer.probes.cubes().expect("captured");
    let levels = read_rgba16_mips(renderer.gpu(), &cubes.texture);
    assert!(levels.iter().flatten().all(|v| v.is_finite()));

    let [lit, dark] = frames(40.0);
    assert!(lit != dark, "the roof hides the probe's sunlight");
}

/// The back wall of the room given an emission of 0.5 on a metal of colour 0.01, which reflects
/// next to nothing of its own.
fn glowing(mut scene: RenderScene) -> RenderScene {
    let mut meshes: Vec<_> = scene.meshes.iter().copied().collect();
    meshes[1].color = [0.01, 0.01, 0.01, 1.0];
    meshes[1].material = [1.0, 1.0, 50.0];
    scene.meshes = meshes.into();
    scene
}

#[test]
fn needs_gpu_probe_sunlight_holds_no_emission() {
    let Some(renderer) = skip_or_renderer("probe_sunlight_emission") else {
        return;
    };
    let [day, night] = [40.0, -8.0]
        .map(|live| mirrored(&renderer, &captured_from(room(live), glowing(room(40.0)))));
    println!(
        "emissive back wall, captured 40: live 40 {:?}, live -8 {:?}",
        day[0], night[0]
    );
    assert!(night[0][0] > 100, "the wall still glows: {:?}", night[0]);
    assert!(day[0].iter().zip(night[0]).all(|(d, n)| d.abs_diff(n) <= 3));

    let mut dull = glowing(room(40.0));
    let mut meshes: Vec<_> = dull.meshes.iter().copied().collect();
    meshes[1].material = [1.0, 1.0, 0.0];
    dull.meshes = meshes.into();
    let [with, without] = [glowing(room(40.0)), dull].map(|world| {
        mirrored(&renderer, &captured_from(room(40.0), world));
        sunlight_texels(&renderer).expect("sunlit walls")
    });
    let worst = with
        .iter()
        .zip(&without)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0, f32::max);
    let brightest = with.iter().copied().fold(0.0, f32::max);
    println!("sunlight cube with and without the emission: worst {worst}, brightest {brightest}");
    assert!(worst <= 0.001, "{worst}");
}

/// A probe loaded from the store draws as a captured one, with its sunlight alone and beside an
/// emissive cube.
#[test]
fn needs_gpu_probe_sunlight_survives_the_store() {
    let dir = std::env::temp_dir().join(format!("ludion-probe-sunlight-{}", std::process::id()));
    for (name, emissive) in [("sunlight", false), ("sunlight and emissive", true)] {
        let _ = std::fs::remove_dir_all(&dir);
        let renderers = [(); 3].map(|()| skip_or_renderer("probe_sunlight_store"));
        let [Some(mut bare), Some(mut miss), Some(mut hit)] = renderers else {
            return;
        };
        let mut world = room(40.0);
        if emissive {
            world = glowing(world);
        }
        let live = captured_from(room(10.0), world);
        miss.set_probe_store(Some(dir.clone()));
        hit.set_probe_store(Some(dir.clone()));
        let [a, b, c] = [&mut bare, &mut miss, &mut hit].map(|r| draw(r, &live));
        assert!(!miss.probe_resolve().probes[0].loaded, "{name}");
        assert!(hit.probe_resolve().probes[0].loaded, "{name}");
        assert_eq!(
            hit.probes.cubes().expect("loaded").emissive.is_some(),
            emissive
        );
        assert!(sunlight_texels(&hit) == sunlight_texels(&bare), "{name}");
        assert!(sunlight_texels(&hit).is_some(), "{name}");
        assert!(a == b && b == c, "{name}: the pictures differ");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn needs_gpu_a_gradient_probe_holds_no_sunlight() {
    let Some(renderer) = skip_or_renderer("gradient_probe_sunlight") else {
        return;
    };
    let mut scene = room(40.0);
    scene.sky = SkyMode::Gradient;
    draw(&renderer, &scene);
    assert!(sunlight_texels(&renderer).is_none());
}
