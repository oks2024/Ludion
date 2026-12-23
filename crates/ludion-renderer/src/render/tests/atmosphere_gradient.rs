//! A machine with `Quality::atmosphere` off: an atmosphere scene drawn as a gradient whose colours
//! follow its sun (`air::AirSky`).

use super::atmosphere_light::probe;
use super::atmosphere_table::{March, directions, shown, to_sun};
use super::*;
use crate::air::{self, Air, AirSky};
use crate::scene::{EnvironmentData, ProbeWorld, RenderCamera, RenderViewData, SkyMode, ViewPost};
use crate::{CloudData, CloudMode, ProbeVolume, Quality, QualityParams};
use ludion_core::time::FrameIndex;

const PX: u32 = 128;
/// The sun's strength above the air.
const SUN: f32 = 2.5;

const DIM: [[f32; 3]; 3] = [[0.02, 0.03, 0.08], [0.05, 0.05, 0.07], [0.02; 3]];

const OFF: Quality = Quality {
    atmosphere: false,
    ..Quality::FULL
};

/// A floor, a matte block and a metal ball in a light fog that takes its colour from the sky, under
/// the atmosphere with the sun `sun` degrees up, its light coloured as the air leaves it.
fn scene(sun: f32) -> RenderScene {
    let mut scene = RenderScene::empty((PX, PX));
    let eye = Vec3::new(0.0, 2.0, 7.0);
    scene.camera = RenderCamera {
        view: Mat4::look_at_rh(eye, Vec3::new(0.0, 2.0, 0.0), Vec3::Y),
        position: eye,
        ..origin_camera(PX, PX)
    };
    scene.environment = Some(EnvironmentData {
        sky_zenith: DIM[0],
        sky_horizon: DIM[1],
        sky_ground: DIM[2],
        sun_disc_size: 0.0,
        sun_disc_intensity: 0.0,
        ambient: [0.0; 3],
        ibl_intensity: 1.0,
    });
    // Over the camera's right shoulder.
    let to_sun = to_sun_from_behind(sun);
    scene.sky = SkyMode::Atmosphere {
        sun: Vec3::splat(SUN),
    };
    let color = air::sunlight(&Air::EARTH, to_sun.y) * SUN;
    scene.sun = Some(test_sun(-to_sun, color, 0.005));
    let mut metal = cube(Vec3::new(1.5, 1.0, 0.0), Vec3::splat(2.0), [0.9; 4]);
    metal.shape = MeshShape::Sphere;
    metal.material = [0.15, 1.0, 0.0];
    scene.meshes = vec![
        ground(30.0),
        cube(
            Vec3::new(-1.5, 0.75, 0.0),
            Vec3::splat(1.5),
            [0.6, 0.6, 0.6, 1.0],
        ),
        metal,
    ]
    .into();
    scene.post = Some(PostData {
        fog_density: 0.03,
        fog_sky: 1.0,
        exposure: 0.75,
        ..exact_post()
    });
    scene
}

fn to_sun_from_behind(degrees: f32) -> Vec3 {
    let (sin, cos) = degrees.to_radians().sin_cos();
    Vec3::new(0.5 * cos, sin, 0.866_025_4 * cos).normalize()
}

/// `live` authored as a gradient scene with the colours the air gives at its sun.
fn authored(mut live: RenderScene) -> RenderScene {
    let y = -live.sun.as_ref().expect("sun").direction.y;
    let colours = AirSky::new(&Air::EARTH).gradient(y);
    let night = air::night(y);
    let env = live.environment.as_mut().expect("environment");
    let lit = |air: [f32; 3], dim: [f32; 3]| std::array::from_fn(|c| air[c] * SUN + dim[c] * night);
    env.sky_zenith = lit(colours.zenith, env.sky_zenith);
    env.sky_horizon = lit(colours.horizon, env.sky_horizon);
    env.sky_ground = lit(colours.ground, env.sky_ground);
    live.sky = SkyMode::Gradient;
    live
}

/// A renderer whose machine draws no atmosphere.
fn off(name: &str) -> Option<Renderer> {
    let mut renderer = skip_or_renderer(name)?;
    renderer.set_quality(OFF, QualityParams::FULL);
    Some(renderer)
}

fn draw(renderer: &Renderer, scene: &RenderScene) -> Vec<u8> {
    renderer
        .render(scene, FrameSize::native(PX, PX))
        .expect("renders")
        .rgba
}

fn worst(a: &[u8], b: &[u8]) -> u8 {
    a.iter()
        .zip(b)
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap_or(0)
}

#[test]
fn needs_gpu_the_cpu_sky_is_the_marched_sky() {
    let Some(renderer) = skip_or_renderer("cpu_sky_against_march") else {
        return;
    };
    let march = March::new(renderer.gpu().device());
    let sky = AirSky::new(&Air::EARTH);
    let mut overall = 0.0_f32;
    for sun in [60.0, 21.0, 6.0, 1.0, 0.0, -1.0, -3.0, -8.0] {
        let dirs = directions(to_sun(sun), 1.0);
        let values = march.read(&renderer, to_sun(sun), 1.0, &dirs);
        let mut worst = (0.0_f32, String::new());
        for (dir, (marched, _)) in dirs.iter().zip(values) {
            let cpu = sky.radiance(*dir, to_sun(sun));
            let gap = (0..3)
                .map(|c| (shown(marched[c]) - shown(cpu[c] as f32)).abs())
                .fold(0.0, f32::max);
            if gap > worst.0 {
                worst = (
                    gap,
                    format!(
                        "elevation {:.3}, azimuth from the sun {:.1}",
                        dir.y.asin().to_degrees(),
                        dir.x.atan2(-dir.z).to_degrees()
                    ),
                );
            }
        }
        println!(
            "CPU against march, sun {sun}: {:.3} levels ({})",
            worst.0, worst.1
        );
        overall = overall.max(worst.0);
    }
    assert!(overall <= 1.0, "{overall} levels");
}

/// Sky, ambient, reflections and haze all read the same three colours.
#[test]
fn needs_gpu_the_computed_gradient_is_the_authored_one() {
    let [Some(computed), Some(plain)] = [off("computed_gradient"), skip_or_renderer("authored")]
    else {
        return;
    };
    for sun in [60.0, 6.0, 1.0, -3.0] {
        let live = scene(sun);
        let got = draw(&computed, &live);
        assert!(got == draw(&plain, &authored(live)), "sun {sun}");
    }
}

#[test]
fn needs_gpu_the_computed_gradient_builds_no_atmosphere() {
    let Some(renderer) = off("computed_gradient_builds") else {
        return;
    };
    let cube = |sun| {
        draw(&renderer, &scene(sun));
        renderer.ibl().gradient_cube().expect("a gradient sky")
    };
    let still = cube(21.0);
    assert!(cube(21.0) == still, "a still sun bakes once");
    assert!(cube(20.0) != still, "a moving sun bakes again");
    assert!(renderer.atmosphere.get().is_none(), "no atmosphere tables");
}

#[test]
fn needs_gpu_the_computed_gradient_keeps_no_history() {
    let [Some(swept), Some(fresh)] = [off("gradient_history"), off("gradient_history")] else {
        return;
    };
    for sun in [60.0, 30.0, 6.0, 1.0, -1.0, -8.0] {
        draw(&swept, &scene(sun));
    }
    for sun in [3.0, 30.0] {
        assert!(
            draw(&swept, &scene(sun)) == draw(&fresh, &scene(sun)),
            "sun {sun}"
        );
    }
}

/// An empty sky seen toward a sun `sun` degrees up, over a narrow field with the sun at its centre.
fn facing_the_sun(sun: f32, disc: bool) -> RenderScene {
    let mut scene = scene(sun);
    let to_sun = to_sun(sun);
    let eye = Vec3::Y * 2.0;
    let pitch = sun.max(0.0).to_radians();
    let forward = Vec3::new(0.0, pitch.sin(), -pitch.cos());
    scene.camera = RenderCamera {
        view: Mat4::look_at_rh(eye, eye + forward, Vec3::Y),
        position: eye,
        projection: Mat4::perspective_rh(8.0_f32.to_radians(), 1.0, 0.1, 100.0),
    };
    scene.sun = Some(test_sun(
        -to_sun,
        air::sunlight(&Air::EARTH, to_sun.y) * SUN,
        0.005,
    ));
    scene.meshes = Vec::new().into();
    scene.post = Some(exact_post());
    let env = scene.environment.as_mut().expect("environment");
    if disc {
        env.sun_disc_size = 2.0;
        env.sun_disc_intensity = 0.2;
    }
    scene
}

#[test]
fn needs_gpu_the_gradients_disc_is_the_transmitted_suns_and_sets() {
    let Some(renderer) = off("gradient_disc") else {
        return;
    };
    // What the disc adds, per pixel.
    let added = |sun| -> Vec<[i16; 3]> {
        let [with, without] = [true, false].map(|disc| draw(&renderer, &facing_the_sun(sun, disc)));
        with.chunks(4)
            .zip(without.chunks(4))
            .map(|(a, b)| std::array::from_fn(|c| i16::from(a[c]) - i16::from(b[c])))
            .collect()
    };
    let centre = (PX / 2 * PX + PX / 2) as usize;
    let [r, g, b] = added(3.0)[centre];
    println!("disc at 3 degrees adds {r} {g} {b}");
    assert!(r > g && g > b && r > 20, "warm: {r} {g} {b}");
    assert!(added(-1.0).iter().all(|a| *a == [0; 3]), "set");
    let level = added(0.0);
    let half = 4.0_f32.to_radians().tan();
    let mut above = 0;
    for (i, a) in level.iter().enumerate() {
        let y = i as u32 / PX;
        let up = (1.0 - 2.0 * (y as f32 + 0.5) / PX as f32) * half;
        if up < -0.002 {
            assert_eq!(*a, [0; 3], "row {y} is under the horizon");
        }
        above += u32::from(*a != [0; 3]);
    }
    assert!(above > 0, "the upper half of the disc is drawn");
}

#[test]
fn needs_gpu_views_and_probes_leave_the_computed_frame() {
    let Some(renderer) = off("gradient_views_and_probes") else {
        return;
    };
    let plain = scene(21.0);
    let want = draw(&renderer, &plain);
    let mut watched = plain.clone();
    let eye = Vec3::Y * 1000.0;
    watched.views = vec![RenderViewData {
        name: "feed".into(),
        size: (PX, PX),
        camera: RenderCamera {
            view: Mat4::look_at_rh(eye, eye + Vec3::X, Vec3::Y),
            position: eye,
            ..plain.camera
        },
        layers: u32::MAX,
        lights: u32::MAX,
        sun: true,
        background: None,
        unlit: false,
        fog: true,
        post: ViewPost::Scene,
        screen_effects: Vec::new(),
    }];
    // Far above anything the camera sees.
    watched.probes = vec![probe(Vec3::Y * 500.0, 1.0)];
    watched.probe_world = Some(ProbeWorld::new(scene(3.0)));
    renderer.render_view(&watched, 0).expect("view");
    assert!(draw(&renderer, &watched) == want);
    assert!(draw(&renderer, &watched) == want);
}

/// A walled mirror floor inside one box probe that captures `world`, under `live`'s sun.
fn room(live: f32, captured: f32, sunlit: bool) -> RenderScene {
    let build = |sun| {
        let mut scene = scene(sun);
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
    };
    let mut world = build(captured);
    if !sunlit {
        world.sun.as_mut().expect("sun").color = Vec3::ZERO;
    }
    let mut scene = build(live);
    scene.probe_world = Some(ProbeWorld::new(world));
    scene
}

#[test]
fn needs_gpu_the_computed_gradients_probe_sunlight_goes_out() {
    let Some(renderer) = off("gradient_probe_sunlight") else {
        return;
    };
    let apart = |live| {
        let [with, without] =
            [true, false].map(|sunlit| draw(&renderer, &room(live, 40.0, sunlit)));
        worst(&with, &without)
    };
    let (day, dusk) = (apart(40.0), apart(-8.0));
    println!("captured with the sun against without: {day} levels by day, {dusk} after sunset");
    draw(&renderer, &room(40.0, 40.0, true));
    let cubes = renderer.probes.cubes().expect("captured");
    assert!(cubes.sunlight.is_some(), "the sunlight is captured apart");
    drop(cubes);
    assert!(day > 10, "the capture holds sunlight: {day}");
    assert!(dusk <= 2, "{dusk}");
}

#[test]
fn needs_gpu_changing_the_quality_gives_each_picture_again() {
    let Some(mut renderer) = skip_or_renderer("gradient_quality_change") else {
        return;
    };
    let mut live = scene(6.0);
    live.clouds = Some(clouds(CloudMode::Flat));
    let fresh = [Quality::FULL, OFF].map(|quality| {
        let mut renderer = skip_or_renderer("gradient_quality_fresh").expect("an adapter");
        renderer.set_quality(quality, QualityParams::FULL);
        draw(&renderer, &live)
    });
    assert!(fresh[0] != fresh[1]);
    for (i, quality) in [Quality::FULL, OFF, Quality::FULL, OFF]
        .into_iter()
        .enumerate()
    {
        renderer.set_quality(quality, QualityParams::FULL);
        assert!(draw(&renderer, &live) == fresh[i % 2], "change {i}");
    }
}

fn clouds(mode: CloudMode) -> CloudData {
    CloudData {
        offset: [0.0; 2],
        inv_scale: 1.0 / 800.0,
        cover: 0.5,
        softness: 0.05,
        altitude: 1000.0,
        color: [0.3, 0.3, 0.35],
        shadow: 0.5,
        mode,
    }
}

#[test]
fn needs_gpu_the_toggle_leaves_a_gradient_scene() {
    let [Some(on), Some(off)] = [skip_or_renderer("toggle_on"), off("toggle_off")] else {
        return;
    };
    for mode in [CloudMode::Flat, CloudMode::Slab] {
        let mut live = scene(6.0);
        live.sky = SkyMode::Gradient;
        live.clouds = Some(clouds(mode));
        let env = live.environment.as_mut().expect("environment");
        env.sun_disc_size = 2.0;
        env.sun_disc_intensity = 1.0;
        assert!(draw(&on, &live) == draw(&off, &live), "{mode:?}");
    }
}

/// The CPU sky's cost, and a 1080p frame's with the sun moving, with the atmosphere and without.
#[test]
#[ignore = "bench: run alone on an idle pinned GPU"]
#[allow(clippy::disallowed_methods, reason = "a bench times itself")]
fn needs_gpu_bench_computed_gradient() {
    use std::time::Instant;
    let median = |mut ms: Vec<f64>| {
        ms.sort_by(f64::total_cmp);
        ms[ms.len() / 2]
    };
    let timed = |runs: u32, work: &mut dyn FnMut(u32)| {
        median(
            (0..runs)
                .map(|i| {
                    let start = Instant::now();
                    work(i);
                    start.elapsed().as_secs_f64() * 1e3
                })
                .collect(),
        )
    };
    let build = timed(20, &mut |_| {
        std::hint::black_box(AirSky::new(&Air::EARTH));
    });
    let sky = AirSky::new(&Air::EARTH);
    let ambient = timed(200, &mut |i| {
        let sun = to_sun_from_behind(30.0 - i as f32 * 0.2);
        for d in 0..air::SKY_DIRECTIONS {
            std::hint::black_box(sky.radiance(air::sky_direction(d), sun));
        }
    });
    let gradient = timed(400, &mut |i| {
        std::hint::black_box(sky.gradient(to_sun_from_behind(30.0 - i as f32 * 0.1).y));
    });
    println!(
        "AirSky::new {build:.2} ms, radiance over {} directions {ambient:.3} ms, gradient \
         {gradient:.4} ms",
        air::SKY_DIRECTIONS
    );

    let size = FrameSize::native(1920, 1080);
    for (name, quality) in [("atmosphere", Quality::FULL), ("gradient", OFF)] {
        let mut renderer = skip_or_renderer("computed_gradient_bench").expect("an adapter");
        renderer.set_quality(quality, QualityParams::FULL);
        let mut readback = renderer.new_stream_readback(size).expect("a ring");
        let mut timings = renderer.new_pass_timing_ring();
        let (mut cpu, mut passes, mut whole) = (Vec::new(), Vec::new(), Vec::new());
        for i in 0..360_u32 {
            let live = scene(30.0 - i as f32 * 0.05);
            let start = Instant::now();
            renderer
                .render_streamed(
                    &live,
                    size,
                    &mut readback,
                    FrameIndex(u64::from(i)),
                    Some(&mut timings),
                )
                .expect("renders");
            let submitted = start.elapsed();
            renderer.wait_idle().expect("idle");
            let done = start.elapsed();
            let sample = renderer.collect_pass_timings(&mut timings);
            if i >= 60 {
                cpu.push(submitted.as_secs_f64() * 1e3);
                whole.push(done.as_secs_f64() * 1e3);
                passes.extend(sample.and_then(|(_, t)| t.frame_gpu_time_ms));
            }
        }
        println!(
            "{name}, 1080p, the sun moving: CPU to submit {:.3} ms, the graph's GPU {:.3} ms, \
             submit and GPU together {:.3} ms",
            median(cpu),
            median(passes),
            median(whole)
        );
    }
    assert!(build <= 50.0, "{build} ms");
    assert!(gradient <= 0.2, "{gradient} ms");
}
