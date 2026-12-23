//! Clouds, the haze under them and the far field following the sun under the atmosphere sky, at full
//! quality and on the fallback that draws the gradient computed from the air.
//!
//! "Live" is the clouds' colour under the frame's sun. "Buried" is a density at which geometry is
//! fully extinguished, so a buried pixel is the haze alone.

use super::stars::{nebula, stars};
use super::*;
use crate::air::{self, Air, AirSky};
use crate::scene::{EnvironmentData, RenderCamera, SkyMode};
use crate::{CloudData, CloudMode, Quality, QualityParams, SkyBodyData};
use ludion_core::time::FrameIndex;

const PX: u32 = 128;
const BURIED: f32 = 100.0;
const WALL: f32 = 10.0;
const SUNS: [f32; 6] = [60.0, 6.0, 1.0, 0.0, -3.0, -10.0];
const DIM: [[f32; 3]; 3] = [[0.02, 0.03, 0.08], [0.05, 0.05, 0.07], [0.02; 3]];
const COLOUR: [f32; 3] = [0.45, 0.46, 0.48];
const MODES: [CloudMode; 2] = [CloudMode::Flat, CloudMode::Slab];

/// A renderer at full quality and one that draws no atmosphere.
fn renderers(name: &str) -> Option<[(&'static str, Renderer); 2]> {
    let full = skip_or_renderer(name)?;
    let mut fallback = skip_or_renderer(name)?;
    let quality = Quality {
        atmosphere: false,
        ..Quality::FULL
    };
    fallback.set_quality(quality, QualityParams::FULL);
    Some([("full", full), ("fallback", fallback)])
}

/// The direction toward a sun `degrees` above the horizon on the `-Z` side.
fn to_sun(degrees: f32) -> Vec3 {
    let (sin, cos) = ludion_core::math::sin_cos(degrees.to_radians());
    Vec3::new(0.0, sin, -cos)
}

/// The camera at `eye`, turned `heading` degrees from `-Z` toward `+X` and raised `pitch`.
fn camera(eye: Vec3, heading: f32, pitch: f32) -> RenderCamera {
    let (sh, ch) = heading.to_radians().sin_cos();
    let (sp, cp) = pitch.to_radians().sin_cos();
    let forward = Vec3::new(sh * cp, sp, -ch * cp);
    let up = Vec3::new(-sh * sp, cp, ch * sp);
    RenderCamera {
        view: Mat4::look_at_rh(eye, eye + forward, up),
        position: eye,
        ..origin_camera(PX, PX)
    }
}

fn layer(cover: f32, color: [f32; 3], mode: CloudMode) -> CloudData {
    CloudData {
        offset: [0.0; 2],
        inv_scale: 1.0 / 400.0,
        cover,
        softness: 0.0,
        altitude: 1000.0,
        color,
        shadow: 1.0,
        mode,
    }
}

/// An empty sky under the atmosphere with a sun of strength `strength` at `sun` degrees, dimmed by
/// the air as extraction does it.
fn scene(sun: f32, strength: f32, clouds: Option<CloudData>, eye: Vec3, pitch: f32) -> RenderScene {
    let mut scene = RenderScene::empty((PX, PX));
    scene.camera = camera(eye, 0.0, pitch);
    scene.environment = Some(EnvironmentData {
        sky_zenith: DIM[0],
        sky_horizon: DIM[1],
        sky_ground: DIM[2],
        sun_disc_size: 0.0,
        sun_disc_intensity: 0.0,
        ambient: [0.0; 3],
        ibl_intensity: 1.0,
    });
    scene.sky = SkyMode::Atmosphere {
        sun: Vec3::splat(strength),
    };
    let color = air::sunlight(&Air::EARTH, to_sun(sun).y) * strength;
    scene.sun = Some(test_sun(-to_sun(sun), color, 0.005));
    scene.clouds = clouds;
    scene.post = Some(exact_post());
    scene
}

/// [`COLOUR`]-like `color` as it should be drawn under a sun at `degrees`, from the air's own numbers.
fn live(sky: &AirSky, color: [f32; 3], degrees: f32) -> [f32; 3] {
    let y = to_sun(degrees).y;
    let share = sky.light(y).clouds;
    let t = 0.45_f32.sqrt();
    std::array::from_fn(|c| {
        let floor = DIM[1][c] + (DIM[0][c] - DIM[1][c]) * t;
        color[c] * share[c] + floor * air::night(y)
    })
}

fn draw(renderer: &Renderer, scene: &RenderScene) -> RenderedImage {
    renderer
        .render(scene, FrameSize::native(PX, PX))
        .expect("renders")
}

fn rgb(image: &RenderedImage, x: u32, y: u32) -> [u8; 3] {
    let [r, g, b, _] = pixel(image, x, y);
    [r, g, b]
}

/// The mean linear colour of the 32 by 32 pixels at the centre.
fn centre(image: &RenderedImage) -> [f64; 3] {
    let mut mean = [0.0; 3];
    for y in PX / 2 - 16..PX / 2 + 16 {
        for x in PX / 2 - 16..PX / 2 + 16 {
            for (sum, byte) in mean.iter_mut().zip(rgb(image, x, y)) {
                *sum += linear_from_srgb8(byte) / 1024.0;
            }
        }
    }
    mean
}

fn bytes(linear: [f32; 3]) -> [f32; 3] {
    linear.map(|c| srgb8_from_linear(c.clamp(0.0, 1.0)))
}

fn assert_near(got: [u8; 3], want: [f32; 3], levels: f32, what: &str) {
    for c in 0..3 {
        assert!(
            (f32::from(got[c]) - want[c]).abs() <= levels,
            "{what}: {got:?} against {want:?}"
        );
    }
}

/// The elevation in degrees of the ray through pixel `(x, y)` of a camera raised `pitch` degrees.
fn elevation(x: u32, y: u32, pitch: f32) -> f32 {
    let half = 30.0_f32.to_radians().tan();
    let across = (2.0 * (x as f32 + 0.5) / PX as f32 - 1.0) * half;
    let up = (1.0 - 2.0 * (y as f32 + 0.5) / PX as f32) * half;
    let (sin, cos) = pitch.to_radians().sin_cos();
    ((up * cos + sin) / (across * across + up * up + 1.0).sqrt())
        .asin()
        .to_degrees()
}

/// A buried medium that takes all of its colour from the sky.
fn hazy() -> PostData {
    PostData {
        fog_density: BURIED,
        fog_sky: 1.0,
        ..exact_post()
    }
}

/// `scene` with a buried wall over the left half of its level view.
fn half_buried(mut scene: RenderScene, heading: f32) -> RenderScene {
    let (sin, cos) = heading.to_radians().sin_cos();
    let forward = Vec3::new(sin, 0.0, -cos);
    let right = Vec3::new(cos, 0.0, sin);
    let size = right.abs() * 2.0 * WALL + Vec3::Y * 2.0 * WALL + forward.abs() * 0.1;
    let center = scene.camera.position + forward * WALL - right * WALL;
    scene.meshes = vec![cube(center, size, [0.6, 0.6, 0.6, 1.0])].into();
    scene
}

#[test]
fn needs_gpu_overcast_overhead_is_the_live_colour() {
    let Some(renderers) = renderers("overcast_is_live") else {
        return;
    };
    let sky = AirSky::new(&Air::EARTH);
    for (quality, renderer) in &renderers {
        for sun in SUNS {
            let frame = scene(
                sun,
                1.0,
                Some(layer(1.0, COLOUR, CloudMode::Flat)),
                Vec3::ZERO,
                90.0,
            );
            let got = rgb(&draw(renderer, &frame), PX / 2, PX / 2);
            let want = bytes(live(&sky, COLOUR, sun));
            println!("{quality} colour, sun {sun}: {got:?} for live {want:.2?}");
            assert_near(got, want, 1.0, &format!("{quality}, sun {sun}"));
        }
    }
}

#[test]
fn needs_gpu_a_low_overcast_is_darker_than_the_horizon_toward_the_sun() {
    let Some(renderers) = renderers("not_inverted") else {
        return;
    };
    for (quality, renderer) in &renderers {
        let color = [0.45; 3];
        let overcast = scene(
            1.0,
            2.5,
            Some(layer(1.0, color, CloudMode::Flat)),
            Vec3::ZERO,
            90.0,
        );
        let above = rgb(&draw(renderer, &overcast), PX / 2, PX / 2);
        let clear = scene(1.0, 2.5, None, Vec3::ZERO, 0.0);
        let horizon = rgb(&draw(renderer, &clear), PX / 2, PX / 2 - 2);
        let light = |c: [u8; 3]| {
            let [r, g, b] = c.map(linear_from_srgb8);
            0.2126 * r + 0.7152 * g + 0.0722 * b
        };
        println!(
            "{quality} at 1 degree: overcast overhead {above:?} ({:.4}), clear horizon toward the \
             sun {horizon:?} ({:.4})",
            light(above),
            light(horizon)
        );
        assert!(light(above) < light(horizon), "{quality}");
    }
}

/// The gradient scene's ratio is the slab's own shading (`SLAB_COLOR_BASE` to `SLAB_COLOR_TOP`), so
/// the atmosphere's holds to it.
#[test]
fn needs_gpu_a_sunless_overcast_slab_matches_the_flat_layer() {
    let Some(renderers) = renderers("slab_against_flat") else {
        return;
    };
    let mut misses = Vec::new();
    for (quality, renderer) in &renderers {
        for sun in [-3.0, -10.0] {
            let [air, gradient] = [false, true].map(|gradient| {
                MODES.map(|mode| {
                    let clouds = Some(layer(1.0, COLOUR, mode));
                    let mut frame = scene(sun, 2.5, clouds, Vec3::ZERO, 90.0);
                    if gradient {
                        frame.sky = SkyMode::Gradient;
                    }
                    centre(&draw(renderer, &frame))
                })
            });
            let [flat, slab] = air;
            let ratio: [f64; 3] = std::array::from_fn(|c| slab[c] / flat[c]);
            let own: [f64; 3] = std::array::from_fn(|c| gradient[1][c] / gradient[0][c]);
            println!(
                "{quality} sunless overcast, sun {sun}: flat {flat:.5?}, slab {slab:.5?}, slab over \
                 flat {ratio:.3?}, in a gradient scene {own:.3?}"
            );
            for c in 0..3 {
                let level =
                    (srgb8_from_linear(slab[c] as f32) - srgb8_from_linear(flat[c] as f32)).abs();
                if (ratio[c] - 1.0).abs() > 0.15 && level > 1.0 {
                    misses.push(format!("{quality}, sun {sun}, channel {c}: {}", ratio[c]));
                }
                if (ratio[c] - own[c]).abs() > 0.02 {
                    misses.push(format!(
                        "{quality}, sun {sun}, channel {c}: {} against the gradient's {}",
                        ratio[c], own[c]
                    ));
                }
            }
        }
    }
    assert!(misses.is_empty(), "{misses:#?}");
}

#[test]
fn needs_gpu_a_broken_slab_does_not_take_the_colour() {
    let Some(renderers) = renderers("broken_slab") else {
        return;
    };
    for (quality, renderer) in &renderers {
        for sun in SUNS {
            let [a, b] = [COLOUR, [0.9, 0.1, 0.1]].map(|color| {
                let frame = scene(
                    sun,
                    2.5,
                    Some(layer(0.5, color, CloudMode::Slab)),
                    Vec3::ZERO,
                    30.0,
                );
                draw(renderer, &frame)
            });
            let (mut worst, mut below) = (0, 0);
            for y in 0..PX {
                for x in 0..PX {
                    let gap = channel_gap(rgb(&a, x, y), rgb(&b, x, y));
                    if elevation(x, y, 30.0) > 10.0 {
                        worst = worst.max(gap);
                    } else {
                        below = below.max(gap);
                    }
                }
            }
            println!(
                "{quality} broken slab, sun {sun}: another colour moves {worst} levels over 10 \
                 degrees, {below} under"
            );
            assert_eq!(worst, 0, "{quality}, sun {sun}");
        }
    }
}

#[test]
fn needs_gpu_the_haze_under_clouds_meets_the_drawn_sky() {
    let Some(renderers) = renderers("haze_under_clouds") else {
        return;
    };
    let eye = Vec3::Y * 55.0;
    let mut overall = 0;
    for (quality, renderer) in &renderers {
        for sun in SUNS {
            for mode in MODES {
                for cover in [0.5, 1.0] {
                    let mut worst = 0;
                    let mut at = String::new();
                    for heading in [0.0, 180.0, 90.0] {
                        let mut open = scene(sun, 2.5, Some(layer(cover, COLOUR, mode)), eye, 0.0);
                        open.camera = camera(eye, heading, 0.0);
                        open.post = Some(hazy());
                        let sky = draw(renderer, &open);
                        let haze = draw(renderer, &half_buried(open, heading));
                        for y in 0..PX {
                            for x in 0..PX / 2 {
                                if (0.0..=1.0).contains(&elevation(x, y, 0.0)) {
                                    let (a, b) = (rgb(&haze, x, y), rgb(&sky, x, y));
                                    let gap = channel_gap(a, b);
                                    if gap > worst {
                                        worst = gap;
                                        at = format!("heading {heading}, haze {a:?} sky {b:?}");
                                    }
                                }
                            }
                        }
                    }
                    println!(
                        "{quality} haze, sun {sun}, {mode:?}, cover {cover}: {worst} levels ({at})"
                    );
                    overall = overall.max(worst);
                }
            }
        }
    }
    assert!(overall <= 2, "{overall} levels");
}

#[test]
fn needs_gpu_the_haze_from_above_the_layer_is_the_clear_skys() {
    let Some(renderers) = renderers("haze_from_above") else {
        return;
    };
    let eye = Vec3::Y * 2000.0;
    for (quality, renderer) in &renderers {
        for sun in SUNS {
            for mode in MODES {
                let shot = |clouds| {
                    let mut open = scene(sun, 2.5, clouds, eye, 0.0);
                    open.post = Some(hazy());
                    draw(renderer, &half_buried(open, 0.0))
                };
                let (clear, over) = (shot(None), shot(Some(layer(1.0, COLOUR, mode))));
                let mut worst = 0;
                for y in 0..PX {
                    for x in 0..PX / 2 - 1 {
                        worst = worst.max(channel_gap(rgb(&clear, x, y), rgb(&over, x, y)));
                    }
                }
                println!("{quality} haze from above, sun {sun}, {mode:?}: {worst} levels");
                assert_eq!(worst, 0, "{quality}, sun {sun}, {mode:?}");
            }
        }
    }
}

#[test]
fn needs_gpu_ambient_and_mirror_under_an_overcast_are_the_live_colour() {
    let Some(renderers) = renderers("ambient_is_live") else {
        return;
    };
    let sky = AirSky::new(&Air::EARTH);
    let mut misses = Vec::new();
    for (quality, renderer) in &renderers {
        for sun in SUNS {
            let eye = Vec3::new(0.0, 1.5, -8.0);
            let mut frame = scene(
                sun,
                2.5,
                Some(layer(1.0, COLOUR, CloudMode::Flat)),
                eye,
                0.0,
            );
            frame.sun.as_mut().expect("sun").color = Vec3::ZERO;
            frame.ambient = [0.0; 3];
            frame.camera = camera(eye, 180.0, 0.0);
            let mut ball = cube(Vec3::new(-2.0, 1.5, 0.0), Vec3::splat(2.0), [1.0; 4]);
            ball.shape = MeshShape::Sphere;
            ball.material = [0.0, 1.0, 0.0];
            let block = cube(Vec3::new(2.0, 1.5, 0.0), Vec3::splat(2.0), [1.0; 4]);
            frame.meshes = vec![ball, block].into();
            let image = draw(renderer, &frame);
            let want = bytes(live(&sky, COLOUR, sun));
            for (name, point) in [
                ("white box", Vec3::new(2.0, 1.5, -1.0)),
                ("mirror", Vec3::new(-2.0, 1.5, -1.0)),
            ] {
                let (x, y) = pixel_of(&frame, point, PX, PX);
                let got = rgb(&image, x, y);
                println!("{quality} {name}, sun {sun}: {got:?} for live {want:.2?}");
                if (0..3).any(|c| (f32::from(got[c]) - want[c]).abs() > 2.0) {
                    misses.push(format!(
                        "{quality} {name}, sun {sun}: {got:?} against {want:.2?}"
                    ));
                }
            }
        }
    }
    assert!(misses.is_empty(), "{misses:#?}");
}

/// From +2 to -8 degrees in 0.25 degree steps under a closed layer, no pixel rises by more than a
/// level of rounding, and no step is above the bound. The authored sky is black here, so the night
/// floor, which comes up as the sun goes down, stays out of the measure. The largest steps measured,
/// all within half a degree of the horizon where the sun itself sets: 24 levels, and 40 for the slab
/// on the fallback, which lights it with the scene's own sun.
#[test]
fn needs_gpu_a_setting_sun_fades_the_overcast_out() {
    let Some(renderers) = renderers("overcast_fades") else {
        return;
    };
    let mut misses = Vec::new();
    for (quality, renderer) in &renderers {
        for mode in MODES {
            let frames: Vec<RenderedImage> = (0..=40)
                .map(|step| {
                    let clouds = Some(layer(1.0, COLOUR, mode));
                    let mut dusk = scene(2.0 - 0.25 * step as f32, 2.5, clouds, Vec3::ZERO, 20.0);
                    let env = dusk.environment.as_mut().expect("an environment");
                    env.sky_zenith = [0.0; 3];
                    env.sky_horizon = [0.0; 3];
                    env.sky_ground = [0.0; 3];
                    draw(renderer, &dusk)
                })
                .collect();
            let (mut rise, mut steps) = (0, Vec::new());
            for pair in frames.windows(2) {
                let mut step = 0;
                for (&was, &is) in pair[0].rgba.iter().zip(&pair[1].rgba) {
                    step = step.max(was.abs_diff(is));
                    rise = rise.max(is.saturating_sub(was));
                }
                steps.push(step);
            }
            let largest = steps.iter().copied().max().unwrap_or(0);
            println!("{quality} {mode:?}: rise {rise}, largest step {largest}, {steps:?}");
            if rise > 1 {
                misses.push(format!("{quality} {mode:?}: rises {rise}"));
            }
            let bound = if *quality == "fallback" && mode == CloudMode::Slab {
                42
            } else {
                26
            };
            if largest > bound {
                misses.push(format!(
                    "{quality} {mode:?}: a step of {largest} over {bound}"
                ));
            }
        }
    }
    assert!(misses.is_empty(), "{misses:#?}");
}

/// A gradient scene keeps the old rule: a sun just under the horizon that still lights is not shaded
/// by the layer, so the layer's `shadow` moves no pixel.
#[test]
fn needs_gpu_a_gradient_scene_does_not_shade_a_sun_under_the_horizon() {
    let Some(renderers) = renderers("gradient_horizon_shade") else {
        return;
    };
    let dir = to_sun(-0.2);
    // The sun behind the camera, so it lights the face of the wall the camera sees.
    let toward = Vec3::new(0.0, dir.y, -dir.z);
    let frame = |shadow: f32, sun_on: bool| {
        let mut clouds = layer(1.0, COLOUR, CloudMode::Flat);
        clouds.shadow = shadow;
        let mut scene = scene(30.0, 2.5, Some(clouds), Vec3::new(0.0, 5.0, 0.0), 0.0);
        scene.sky = SkyMode::Gradient;
        scene
            .environment
            .as_mut()
            .expect("an environment")
            .ibl_intensity = 0.0;
        let color = if sun_on { Vec3::splat(0.4) } else { Vec3::ZERO };
        scene.sun = Some(test_sun(-toward, color, 0.005));
        scene.post = Some(PostData {
            shafts: 1.0,
            fog_density: 0.02,
            ..exact_post()
        });
        scene.meshes = vec![
            cube(
                Vec3::new(0.0, -0.5, -20.0),
                Vec3::new(60.0, 1.0, 40.0),
                [0.6, 0.6, 0.6, 1.0],
            ),
            cube(
                Vec3::new(0.0, 4.0, -20.0),
                Vec3::new(8.0, 8.0, 1.0),
                [0.6, 0.6, 0.6, 1.0],
            ),
        ]
        .into();
        scene
    };
    for (quality, renderer) in &renderers {
        let shaded = draw(renderer, &frame(1.0, true));
        let open = draw(renderer, &frame(0.0, true));
        let unlit = draw(renderer, &frame(1.0, false));
        assert!(
            shaded.rgba == open.rgba,
            "{quality}: the layer shaded the sun"
        );
        let (wall, dark) = (rgb(&shaded, PX / 2, PX / 2), rgb(&unlit, PX / 2, PX / 2));
        println!("{quality}: wall {wall:?}, without the sun {dark:?}");
        assert!(wall[0] > dark[0].saturating_add(20), "{quality}: {wall:?}");
    }
}

#[test]
fn needs_gpu_stars_fade_out_by_day() {
    let Some(renderers) = renderers("stars_by_day") else {
        return;
    };
    for (quality, renderer) in &renderers {
        let bare = scene(45.0, 2.5, None, Vec3::ZERO, 45.0);
        let mut starry = bare.clone();
        starry.stars = Some(stars(7));
        starry.nebula = Some(nebula(0.4));
        let day = draw(renderer, &bare);
        assert!(
            draw(renderer, &starry).rgba == day.rgba,
            "{quality}: stars by day"
        );

        let mut night = starry.clone();
        night.sun = scene(-10.0, 2.5, None, Vec3::ZERO, 45.0).sun;
        let lanes = renderer.frame_sky(&night);
        println!("{quality} at -10: {:?} {:?}", lanes.stars, lanes.nebula);
        assert_eq!(lanes.stars, night.stars, "{quality}");
        assert_eq!(lanes.nebula, night.nebula, "{quality}");

        let mut moon = starry;
        moon.sky_bodies = vec![SkyBodyData {
            direction: camera(Vec3::ZERO, 0.0, 45.0)
                .view
                .inverse()
                .transform_vector3(Vec3::NEG_Z),
            half_angle: 5.0_f32.to_radians(),
            lit: false,
            colors: [[0.9; 3]; 2],
            rim_color: [0.0; 3],
            rim_width: 0.0,
            on_sun: false,
        }];
        let with = draw(renderer, &moon);
        let (got, sky) = (rgb(&with, PX / 2, PX / 2), rgb(&day, PX / 2, PX / 2));
        println!("{quality} body at 45 by day: {got:?} over {sky:?}");
        assert!(got != sky, "{quality}");
    }
}

/// No sky leaks between the band and the masses of a closed layer, so neither do the far field and
/// the disc. The slab has 4 levels of slack: its far rays are not fully opaque at cover 1.
#[test]
fn needs_gpu_a_closed_layer_hides_the_stars_and_the_disc() {
    let Some(renderers) = renderers("closed_layer") else {
        return;
    };
    let mut failures = Vec::new();
    for (quality, renderer) in &renderers {
        for mode in MODES {
            let slack = if mode == CloudMode::Slab { 4 } else { 0 };
            for sun in [45.0, 6.0, 1.0, -3.0, -10.0] {
                for pitch in [10.0, 45.0] {
                    let clouds = Some(layer(1.0, COLOUR, mode));
                    let bare = scene(sun, 2.5, clouds, Vec3::ZERO, pitch);
                    let mut lit = bare.clone();
                    lit.stars = Some(stars(7));
                    lit.nebula = Some(nebula(0.4));
                    let env = lit.environment.as_mut().expect("an environment");
                    env.sun_disc_size = 2.0_f32.to_radians();
                    env.sun_disc_intensity = 8.0;
                    let (bare, lit) = (draw(renderer, &bare), draw(renderer, &lit));
                    let (mut count, mut worst, mut lowest, mut highest) = (0, 0, 90.0_f32, 0.0_f32);
                    for y in 0..PX {
                        for x in 0..PX {
                            let up = elevation(x, y, pitch);
                            if up <= 0.0 {
                                continue;
                            }
                            let (a, b) = (rgb(&bare, x, y), rgb(&lit, x, y));
                            let apart = (0..3).map(|c| a[c].abs_diff(b[c])).max().unwrap_or(0);
                            if apart > 0 {
                                count += 1;
                                worst = worst.max(apart);
                                lowest = lowest.min(up);
                                highest = highest.max(up);
                            }
                        }
                    }
                    if worst > slack {
                        failures.push(format!(
                            "{quality} {mode:?} sun {sun} pitch {pitch}: {count} pixels, \
                             {worst} levels, {lowest} to {highest} degrees"
                        ));
                    }
                }
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

/// The planet's ground beyond a scene's own ground is under the layer too: no lit line under the
/// horizon.
#[test]
fn needs_gpu_an_overcast_has_no_lit_line_under_the_horizon() {
    let Some(renderers) = renderers("no_lit_line") else {
        return;
    };
    for (quality, renderer) in &renderers {
        for mode in MODES {
            let clouds = Some(layer(1.0, COLOUR, mode));
            let mut worst = 0;
            // Offsets of a quarter of a pixel, so the thin strip is met between the rows too.
            for pitch in [0.0, 0.13, 0.26, 0.39] {
                let eye = Vec3::new(0.0, 55.0, 0.0);
                let frame = draw(renderer, &scene(6.0, 2.5, clouds, eye, pitch));
                let above = (0..PX)
                    .rev()
                    .find(|&y| elevation(PX / 2, y, pitch) > 0.0)
                    .expect("a row above the horizon");
                for y in above + 1..PX {
                    for x in 0..PX {
                        if elevation(x, y, pitch) < -1.0 {
                            continue;
                        }
                        let (got, over) = (rgb(&frame, x, y), rgb(&frame, x, above));
                        for c in 0..3 {
                            worst = worst.max(i32::from(got[c]) - i32::from(over[c]));
                        }
                    }
                }
            }
            println!("{quality} {mode:?}: {worst} levels over the overcast above");
            assert!(worst <= 2, "{quality} {mode:?}: {worst} levels");
        }
    }
}

#[test]
fn needs_gpu_only_a_layer_builds_the_air_tables() {
    let Some(renderer) = skip_or_renderer("layer_builds_the_tables") else {
        return;
    };
    let clear = scene(30.0, 2.5, None, Vec3::ZERO, 0.0);
    draw(&renderer, &clear);
    let mut uncovered = clear.clone();
    uncovered.clouds = Some(layer(0.0, COLOUR, CloudMode::Flat));
    draw(&renderer, &uncovered);
    assert!(renderer.air_sky.get().is_none(), "a clear scene");
    let mut cloudy = clear;
    cloudy.clouds = Some(layer(0.5, COLOUR, CloudMode::Flat));
    draw(&renderer, &cloudy);
    assert!(renderer.air_sky.get().is_some(), "clouds");
}

#[test]
fn needs_gpu_a_gradient_scene_keeps_its_own_values() {
    let Some(renderers) = renderers("gradient_keeps_values") else {
        return;
    };
    let mut frame = scene(
        1.0,
        2.5,
        Some(layer(0.5, COLOUR, CloudMode::Flat)),
        Vec3::ZERO,
        0.0,
    );
    frame.sky = SkyMode::Gradient;
    frame.stars = Some(stars(7));
    frame.nebula = Some(nebula(0.4));
    frame.post = Some(hazy());
    for (quality, renderer) in &renderers {
        let got = renderer.frame_sky(&frame);
        assert_eq!(got.mode, SkyMode::Gradient, "{quality}");
        assert_eq!(got.environment, frame.environment, "{quality}");
        assert!(!got.from_air, "{quality}");
        assert_eq!(got.clouds, frame.clouds, "{quality}");
        assert_eq!(got.stars, frame.stars, "{quality}");
        assert_eq!(got.nebula, frame.nebula, "{quality}");
        assert_eq!(Some(got.post), frame.post, "{quality}");
        assert!(renderer.air_sky.get().is_none(), "{quality}");
    }
}

/// A 1080p sky under the atmosphere with each layer, under a still sun and a moving one, the stars
/// shown (-8 degrees) and faded (30).
#[test]
#[ignore = "bench: run alone on an idle pinned GPU"]
#[allow(clippy::disallowed_methods, reason = "a bench times itself")]
fn needs_gpu_bench_atmosphere_layers() {
    use std::time::Instant;
    let renderer = skip_or_renderer("atmosphere_layers_bench").expect("an adapter");
    let size = FrameSize::native(1920, 1080);
    let mut readback = renderer.new_stream_readback(size).expect("a ring");
    let mut timings = renderer.new_pass_timing_ring();
    let mut frame = FrameIndex(0);
    let median = |mut ms: Vec<f64>| {
        ms.sort_by(f64::total_cmp);
        ms[ms.len() / 2]
    };
    let layers = [
        ("atmosphere alone", false, false, None),
        ("stars and nebula", true, false, None),
        ("8 bodies", false, true, None),
        ("flat clouds", false, false, Some(CloudMode::Flat)),
        ("slab clouds", false, false, Some(CloudMode::Slab)),
        ("all, flat", true, true, Some(CloudMode::Flat)),
        ("all, slab", true, true, Some(CloudMode::Slab)),
    ];
    for (name, far, bodies, mode) in layers {
        for sun in [-8.0_f32, 30.0] {
            for (motion, per_frame) in [("still", 0.0_f32), ("moving", 0.05)] {
                let live = |degrees: f32| {
                    let clouds = mode.map(|m| layer(0.5, COLOUR, m));
                    let mut live = scene(degrees, 2.5, clouds, Vec3::ZERO, 20.0);
                    live.camera.projection =
                        Mat4::perspective_rh(60.0_f32.to_radians(), 16.0 / 9.0, 0.1, 1000.0);
                    if far {
                        let mut field = stars(7);
                        field.density = 0.6;
                        live.stars = Some(field);
                        let mut glow = nebula(0.4);
                        glow.scale = 50.0;
                        live.nebula = Some(glow);
                    }
                    if bodies {
                        live.sky_bodies = (0..8)
                            .map(|i| {
                                let (sin, cos) = (i as f32 * std::f32::consts::TAU / 8.0).sin_cos();
                                SkyBodyData {
                                    direction: to_sun(20.0) + Vec3::new(cos * 0.35, sin * 0.2, 0.0),
                                    half_angle: 1.0_f32.to_radians(),
                                    lit: i % 2 == 0,
                                    colors: [[0.5, 0.4, 0.3]; 2],
                                    rim_color: [0.2, 0.3, 0.5],
                                    rim_width: 0.3,
                                    on_sun: false,
                                }
                            })
                            .collect();
                    }
                    live
                };
                let (mut cpu, mut passes, mut whole) = (Vec::new(), Vec::new(), Vec::new());
                for i in 0..360_u32 {
                    let drawn = live(sun - i as f32 * per_frame);
                    let start = Instant::now();
                    renderer
                        .render_streamed(&drawn, size, &mut readback, frame, Some(&mut timings))
                        .expect("renders");
                    let submitted = start.elapsed();
                    frame = FrameIndex(frame.0 + 1);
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
                    "{name} | sun {sun} {motion} | GPU {:.3} | CPU {:.3} | together {:.3}",
                    median(passes),
                    median(cpu),
                    median(whole)
                );
            }
        }
    }
}

/// `mix(fog_color', sky, fog_sky') = mix(fog_color, mix(sky, colour, cover), fog_sky)`.
#[test]
fn the_haze_under_clouds_takes_the_skys_mix() {
    let mix = |a: f32, b: f32, t: f32| a * (1.0 - t) + b * t;
    let shares = [0.0, 0.01, 0.25, 0.5, 0.9, 1.0];
    let colours = [[0.0; 3], [0.1, 0.4, 0.9], [2.0, 1.5, 0.5]];
    let mut worst = 0.0_f32;
    for s in shares {
        for w in shares {
            for fog in colours {
                for cloud in colours {
                    for sky in colours {
                        let post = PostData {
                            fog_color: fog,
                            fog_sky: s,
                            ..exact_post()
                        };
                        let got = haze_under_clouds(post, w, cloud);
                        if s * w == 0.0 {
                            assert_eq!(got, post);
                            assert_eq!(got.fog_sky.to_bits(), s.to_bits());
                            assert_eq!(got.fog_color.map(f32::to_bits), fog.map(f32::to_bits));
                        }
                        for c in 0..3 {
                            let want = mix(fog[c], mix(sky[c], cloud[c], w), s);
                            let got = mix(got.fog_color[c], sky[c], got.fog_sky);
                            worst = worst.max((got - want).abs());
                        }
                    }
                }
            }
        }
    }
    println!("haze identity: worst {worst}");
    assert!(worst <= 1e-6, "{worst}");
}
