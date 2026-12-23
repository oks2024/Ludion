//! The sky bodies: GPU tests over `snippets/sky_body.wgsl` in every sky draw.

use super::stars::{layer, nebula, sky, stars};
use super::*;
use crate::air::{self, Air};
use crate::cloud_slab::{CloudMarchKind, SlabMarch};
use crate::clouds::CloudMode;
use crate::scene::SkyMode;
use crate::{NebulaData, Quality, QualityParams, SkyBodyData};
use ludion_core::time::FrameIndex;

const PX: u32 = 128;
const BLACK: [f32; 3] = [0.0; 3];
const DUSK: [f32; 3] = [0.02, 0.03, 0.08];
const PITCH: f32 = 0.3;
/// The sun's strength above the air.
const ABOVE: f32 = 0.8;

fn size() -> FrameSize {
    FrameSize::native(PX, PX)
}

fn draw(renderer: &Renderer, scene: &RenderScene) -> RenderedImage {
    renderer.render(scene, size()).expect("renders")
}

/// A renderer whose machine draws no atmosphere.
fn off(name: &str) -> Option<Renderer> {
    let mut renderer = skip_or_renderer(name)?;
    let quality = Quality {
        atmosphere: false,
        ..Quality::FULL
    };
    renderer.set_quality(quality, QualityParams::FULL);
    Some(renderer)
}

/// The direction `degrees` above the horizontal toward `-z`.
fn toward(degrees: f32) -> Vec3 {
    let (sin, cos) = degrees.to_radians().sin_cos();
    Vec3::new(0.0, sin, -cos)
}

/// An emissive disc of one colour, `size` degrees across.
fn body(direction: Vec3, size: f32, color: [f32; 3]) -> SkyBodyData {
    SkyBodyData {
        direction: direction.normalize(),
        half_angle: (size * 0.5).to_radians(),
        lit: false,
        colors: [color; 2],
        rim_color: BLACK,
        rim_width: 0.0,
        on_sun: false,
    }
}

/// Turns the camera of `scene` to look along `forward`, `fov` degrees tall.
fn look(scene: &mut RenderScene, forward: Vec3, fov: f32) {
    scene.camera.view = Mat4::look_at_rh(Vec3::ZERO, forward, Vec3::Y);
    scene.camera.projection = Mat4::perspective_rh(fov.to_radians(), 1.0, 0.1, 1000.0);
}

/// An atmosphere sky over black authored colours with the sun toward `to_sun`, seen along `forward`.
fn atmosphere(to_sun: Vec3, forward: Vec3, fov: f32) -> RenderScene {
    let mut scene = sky(BLACK, fov, 0.0, 0.0);
    look(&mut scene, forward, fov);
    scene.sky = SkyMode::Atmosphere {
        sun: Vec3::splat(ABOVE),
    };
    let color = air::sunlight(&Air::EARTH, to_sun.y) * ABOVE;
    scene.sun = Some(test_sun(-to_sun, color, 0.005));
    scene
}

/// The unit world ray through the centre of pixel `(x, y)`.
fn ray(scene: &RenderScene, x: u32, y: u32) -> Vec3 {
    let tan = 1.0 / scene.camera.projection.y_axis.y;
    let ndc_x = (x as f32 + 0.5) / PX as f32 * 2.0 - 1.0;
    let ndc_y = 1.0 - (y as f32 + 0.5) / PX as f32 * 2.0;
    scene
        .camera
        .view
        .inverse()
        .transform_vector3(Vec3::new(ndc_x * tan, ndc_y * tan, -1.0))
        .normalize()
}

/// What the air lets through along `dir`, above the horizon.
fn through(dir_y: f32) -> Vec3 {
    let r = Air::EARTH.bottom + 0.001;
    let [x, y, z] = air::transmittance(&Air::EARTH, r, f64::from(dir_y)).map(|t| t as f32);
    Vec3::new(x, y, z)
}

fn decode(level: u8) -> f32 {
    let c = f32::from(level) / 255.0;
    if c <= 0.040_45 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn encode(linear: f32) -> u8 {
    let c = linear.clamp(0.0, 1.0);
    let c = if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    (c * 255.0).round() as u8
}

fn linear(image: &RenderedImage, x: u32, y: u32) -> Vec3 {
    let p = pixel(image, x, y);
    Vec3::new(decode(p[0]), decode(p[1]), decode(p[2]))
}

/// Whether pixel `(x, y)` shows the linear colour `want`, within 2 levels.
#[track_caller]
fn assert_shows(image: &RenderedImage, x: u32, y: u32, want: Vec3, what: &str) {
    let got = pixel(image, x, y);
    let want = want.to_array().map(encode);
    let worst = (0..3).map(|c| got[c].abs_diff(want[c])).max().expect("3");
    assert!(
        worst <= 2,
        "{what}, pixel {x} {y}: {:?}, not {want:?}",
        &got[..3]
    );
}

/// How far pixel `(x, y)` is from the frame's centre.
fn from_centre(x: u32, y: u32) -> f32 {
    let half = PX as f32 / 2.0;
    (x as f32 + 0.5 - half).hypot(y as f32 + 0.5 - half)
}

fn pixels() -> impl Iterator<Item = (u32, u32)> {
    (0..PX).flat_map(|y| (0..PX).map(move |x| (x, y)))
}

/// The radius in pixels of a disc `size` degrees across at the centre of a `fov` degree view.
fn radius_px(size: f32, fov: f32) -> f32 {
    PX as f32 / 2.0 * (size * 0.5).to_radians().tan() / (fov * 0.5).to_radians().tan()
}

/// A 10 degree body in a 20 degree view hides two different star fields alike.
fn check_a_body_hides_the_stars(renderer: &Renderer, mode: CloudMode, what: &str) {
    let inner = radius_px(10.0, 20.0) - 3.0;
    let frames = [7, 8].map(|seed| {
        let mut scene = sky(DUSK, 20.0, 0.0, PITCH);
        scene.clouds = Some(layer(0.0, mode));
        scene.stars = Some(stars(seed));
        let forward = Vec3::new(0.0, PITCH.sin(), -PITCH.cos());
        scene.sky_bodies = vec![body(forward, 10.0, [0.3, 0.2, 0.1])];
        draw(renderer, &scene)
    });
    let (mut inside, mut outside) = (0, 0);
    for (x, y) in pixels() {
        let differs = pixel(&frames[0], x, y) != pixel(&frames[1], x, y);
        inside += u32::from(differs && from_centre(x, y) < inner);
        outside += u32::from(differs && from_centre(x, y) > inner + 6.0);
    }
    assert_eq!(inside, 0, "{what}: stars show through the body");
    assert!(outside > 50, "{what}: the stars are drawn: {outside}");
    assert_shows(
        &frames[0],
        PX / 2,
        PX / 2,
        Vec3::new(0.32, 0.23, 0.18),
        what,
    );
}

#[test]
fn needs_gpu_sky_body_hides_the_stars() {
    let Some(renderer) = skip_or_renderer("sky_body_hides_the_stars") else {
        return;
    };
    for mode in [CloudMode::Flat, CloudMode::Slab] {
        check_a_body_hides_the_stars(&renderer, mode, &format!("{mode:?}"));
    }
}

#[test]
fn needs_gpu_sky_body_follower_replaces_the_disc() {
    let Some(renderer) = skip_or_renderer("sky_body_follower_replaces_the_disc") else {
        return;
    };
    let to_sun = Vec3::new(0.05, 0.035, -1.0).normalize();
    let frame = |disc: f32| {
        let mut scene = sky(BLACK, 20.0, 0.0, 0.0);
        scene.sun = Some(test_sun(-to_sun, Vec3::ONE, 0.005));
        scene
            .environment
            .as_mut()
            .expect("environment")
            .sun_disc_size = disc;
        scene.sky_bodies = vec![SkyBodyData {
            on_sun: true,
            ..body(to_sun, 3.0, [0.5; 3])
        }];
        (draw(&renderer, &scene), scene)
    };
    let (without, scene) = frame(0.0);
    let (with, _) = frame(4.0);
    assert!(with.rgba == without.rgba, "the authored disc is gone");

    let (mut centre, mut weight) = ([0.0_f32; 2], 0.0);
    for (x, y) in pixels() {
        let w = linear(&without, x, y).x;
        centre[0] += w * (x as f32 + 0.5);
        centre[1] += w * (y as f32 + 0.5);
        weight += w;
    }
    assert!(weight > 1.0, "the body is drawn: {weight}");
    let clip = (scene.camera.projection * scene.camera.view).project_point3(to_sun * 100.0);
    let want = [
        (clip.x * 0.5 + 0.5) * PX as f32,
        (0.5 - clip.y * 0.5) * PX as f32,
    ];
    let at = centre.map(|c| c / weight);
    assert!(
        (at[0] - want[0]).hypot(at[1] - want[1]) <= 1.0,
        "{at:?}, not {want:?}"
    );
}

#[test]
fn needs_gpu_sky_body_shows_its_phase() {
    let Some(renderer) = skip_or_renderer("sky_body_shows_its_phase") else {
        return;
    };
    // The body is 10 degrees across toward -z; `to_sun` is where the light comes from.
    let frame = |to_sun: Vec3| {
        let mut scene = sky(BLACK, 20.0, 0.0, 0.0);
        scene.sun = Some(test_sun(-to_sun, Vec3::ONE, 0.005));
        scene.sky_bodies = vec![SkyBodyData {
            lit: true,
            colors: [[0.6; 3], [0.05; 3]],
            ..body(Vec3::NEG_Z, 10.0, BLACK)
        }];
        draw(&renderer, &scene)
    };
    let half = (radius_px(10.0, 20.0) * 0.5) as u32;
    let (left, mid, right) = (PX / 2 - half, PX / 2, PX / 2 + half);

    let full = frame(Vec3::Z);
    assert_shows(&full, mid, mid, Vec3::splat(0.65), "full");

    let new = frame(Vec3::NEG_Z);
    for x in [left, mid, right] {
        assert_shows(&new, x, mid, Vec3::splat(0.05), "new");
    }

    let quarter = frame(Vec3::X);
    let [dark, lit] = [left, right].map(|x| linear(&quarter, x, mid).x);
    assert!(lit > dark + 0.2, "lit from the right: {dark} {lit}");
}

#[test]
fn needs_gpu_sky_body_is_under_the_cloud_cover() {
    let Some(renderer) = skip_or_renderer("sky_body_is_under_the_cloud_cover") else {
        return;
    };
    let pitch = 40.0_f32.to_radians();
    let mut overcast = sky(DUSK, 60.0, 0.0, pitch);
    overcast.clouds = Some(layer(1.0, CloudMode::Flat));
    let mut with = overcast.clone();
    with.sky_bodies = vec![body(toward(40.0), 20.0, [0.9; 3])];
    assert!(draw(&renderer, &overcast).rgba == draw(&renderer, &with).rgba);
}

/// Later bodies draw over earlier ones, so a moon listed after the sun it crosses leaves a ring.
#[test]
fn needs_gpu_sky_body_draws_over_the_ones_before_it() {
    let Some(renderer) = skip_or_renderer("sky_body_draws_over_the_ones_before_it") else {
        return;
    };
    let frame = |bodies: Vec<SkyBodyData>| {
        let mut scene = sky(BLACK, 12.0, 0.0, 0.0);
        scene.sky_bodies = bodies;
        draw(&renderer, &scene)
    };
    let (red, green) = (
        body(Vec3::NEG_Z, 8.0, [0.5, 0.0, 0.0]),
        body(Vec3::NEG_Z, 5.0, [0.0, 0.5, 0.0]),
    );
    let mid = PX / 2;
    assert_shows(
        &frame(vec![red, green]),
        mid,
        mid,
        Vec3::new(0.0, 0.5, 0.0),
        "green over",
    );
    assert_shows(
        &frame(vec![green, red]),
        mid,
        mid,
        Vec3::new(0.5, 0.0, 0.0),
        "red over",
    );

    let sun = body(Vec3::NEG_Z, 8.0, [0.8, 0.7, 0.3]);
    let eclipse = frame(vec![sun, body(Vec3::NEG_Z, 7.0, BLACK)]);
    assert_shows(&eclipse, mid, mid, Vec3::ZERO, "the moon's black");
    let ring = 0.5 * (radius_px(8.0, 12.0) + radius_px(7.0, 12.0));
    for (x, y) in [
        (mid + ring as u32, mid),
        (mid - 1 - ring as u32, mid),
        (mid, mid + ring as u32),
        (mid, mid - 1 - ring as u32),
    ] {
        assert_shows(&eclipse, x, y, Vec3::new(0.8, 0.7, 0.3), "the ring");
    }
}

/// A turn of sixteen pixels carries a body sixteen pixels, and the eye's position does not move it.
#[test]
fn needs_gpu_sky_body_holds_still_under_rotation_and_translation() {
    let Some(renderer) = skip_or_renderer("sky_body_holds_still") else {
        return;
    };
    const SHIFT: f32 = 16.0;
    let fov = 4.0_f32;
    let scene = |yaw: f32| {
        let mut scene = sky(BLACK, fov, yaw, 0.0);
        scene.sky_bodies = vec![body(Vec3::NEG_Z, 1.0, [0.5; 3])];
        scene
    };
    let centre_x = |image: &RenderedImage| {
        let (mut sum, mut weight) = (0.0, 0.0);
        for (x, y) in pixels() {
            let w = linear(image, x, y).x;
            sum += w * (x as f32 + 0.5);
            weight += w;
        }
        assert!(weight > 1.0, "the body is drawn: {weight}");
        sum / weight
    };
    let before = scene(0.0);
    let after = scene((SHIFT * fov / PX as f32).to_radians());
    let moved = centre_x(&draw(&renderer, &before)) - centre_x(&draw(&renderer, &after));
    assert!((moved - SHIFT).abs() < 0.2, "{moved}");

    let mut away = before.clone();
    away.camera = away.camera.moved_by(-Vec3::new(500.0, 200.0, 300.0));
    assert!(draw(&renderer, &before).rgba == draw(&renderer, &away).rgba);
}

#[test]
fn needs_gpu_sky_body_takes_the_air_along_each_pixel() {
    let Some(renderer) = skip_or_renderer("sky_body_takes_the_air") else {
        return;
    };
    let color = [0.6, 0.5, 0.4];
    for elevation in [40.0, 10.0, 3.0] {
        let mut scene = atmosphere(toward(-30.0), toward(elevation), 12.0);
        let bare = draw(&renderer, &scene);
        assert!(
            bare.rgba.chunks(4).all(|p| p[..3] == [0; 3]),
            "the night sky is black"
        );
        scene.sky_bodies = vec![body(toward(elevation), 6.0, color)];
        let image = draw(&renderer, &scene);
        for y in [PX / 2 - 20, PX / 2, PX / 2 + 20] {
            let dir = ray(&scene, PX / 2, y);
            if dir.y > 0.01 {
                let want = Vec3::from(color) * through(dir.y);
                assert_shows(&image, PX / 2, y, want, &format!("{elevation} degrees"));
            }
        }
    }

    // Centred just under the horizon: the upper half shows and nothing below.
    let mut scene = atmosphere(toward(-30.0), toward(-1.0), 12.0);
    scene.sky_bodies = vec![body(toward(-1.0), 6.0, color)];
    let image = draw(&renderer, &scene);
    let mut above = 0;
    for (x, y) in pixels() {
        if ray(&scene, x, y).y < -0.002 {
            assert_eq!(pixel(&image, x, y)[..3], [0; 3], "{x} {y}");
        } else {
            above += u32::from(pixel(&image, x, y)[0] > 0);
        }
    }
    assert!(above > 100, "{above}");

    // A lit body takes the sun from behind the eye, though it is under the horizon.
    let (sin, cos) = (-30.0_f32).to_radians().sin_cos();
    let mut scene = atmosphere(Vec3::new(0.0, sin, cos), toward(40.0), 12.0);
    scene.sky_bodies = vec![SkyBodyData {
        lit: true,
        colors: [color, BLACK],
        ..body(toward(40.0), 6.0, BLACK)
    }];
    let image = draw(&renderer, &scene);
    let lit = linear(&image, PX / 2, PX / 2);
    assert!(lit.min_element() > 0.05, "{lit}");
}

#[test]
fn needs_gpu_sky_body_has_the_air_in_front_of_it() {
    let Some(renderer) = skip_or_renderer("sky_body_has_the_air_in_front") else {
        return;
    };
    // The sun is far down, so that the stars show.
    let mut bare = atmosphere(toward(-30.0), toward(50.0), 20.0);
    let mut black = bare.clone();
    black.stars = Some(stars(7));
    black.sky_bodies = vec![body(toward(50.0), 10.0, BLACK)];
    let want = draw(&renderer, &bare);
    let got = draw(&renderer, &black);
    let inner = radius_px(10.0, 20.0) - 3.0;
    let mut outside = 0;
    for (x, y) in pixels() {
        if from_centre(x, y) < inner {
            assert_eq!(pixel(&got, x, y), pixel(&want, x, y), "{x} {y}");
        } else {
            outside += u32::from(pixel(&got, x, y) != pixel(&want, x, y));
        }
    }
    assert!(outside > 50, "the stars are drawn: {outside}");
    bare.stars = Some(stars(7));
    assert!(draw(&renderer, &bare).rgba != want.rgba);
}

#[test]
fn needs_gpu_sky_body_follower_reddens_and_sets() {
    let (Some(full), Some(off)) = (
        skip_or_renderer("sky_body_follower_sets"),
        off("sky_body_follower_sets_off"),
    ) else {
        return;
    };
    let color = [0.4; 3];
    for (renderer, what) in [(&full, "full"), (&off, "fallback")] {
        let added: Vec<Vec3> = [3.0, 60.0]
            .into_iter()
            .map(|elevation| {
                let to_sun = toward(elevation);
                let mut scene = atmosphere(to_sun, to_sun, 12.0);
                let bare = draw(renderer, &scene);
                scene.sky_bodies = vec![SkyBodyData {
                    on_sun: true,
                    ..body(to_sun, 6.0, color)
                }];
                let image = draw(renderer, &scene);
                let mid = PX / 2;
                let under = linear(&bare, mid, mid);
                assert!(under.max_element() < 0.9, "{what}: the sky clips: {under}");
                // The full sky takes the pixel's own ray, the fallback the body's centre.
                let dir = if what == "full" {
                    ray(&scene, mid, mid)
                } else {
                    to_sun
                };
                let want = under + Vec3::from(color) * ABOVE * through(dir.y);
                assert_shows(&image, mid, mid, want, &format!("{what} at {elevation}"));
                linear(&image, mid, mid) - under
            })
            .collect();
        let redness = |v: Vec3| v.x / v.z;
        assert!(
            redness(added[0]) > redness(added[1]) * 1.3,
            "{what}: {added:?}"
        );

        let to_sun = toward(-5.0);
        let mut scene = atmosphere(to_sun, to_sun, 12.0);
        let bare = draw(renderer, &scene);
        scene.sky_bodies = vec![SkyBodyData {
            on_sun: true,
            ..body(to_sun, 6.0, color)
        }];
        assert!(draw(renderer, &scene).rgba == bare.rgba, "{what}: not set");
    }
}

/// A view that filters out the sun draws the gradient, and a body left on the sun keeps its colours.
#[test]
fn needs_gpu_sky_body_keeps_its_colour_without_the_sun() {
    let Some(renderer) = skip_or_renderer("sky_body_without_the_sun") else {
        return;
    };
    let color = [0.4, 0.3, 0.2];
    let [atmosphere, gradient] = [
        SkyMode::Atmosphere {
            sun: Vec3::splat(ABOVE),
        },
        SkyMode::Gradient,
    ]
    .map(|mode| {
        let mut scene = sky(DUSK, 20.0, 0.0, 0.0);
        scene.sky = mode;
        scene.sky_bodies = vec![SkyBodyData {
            on_sun: true,
            ..body(Vec3::NEG_Z, 10.0, color)
        }];
        draw(&renderer, &scene)
    });
    assert!(atmosphere.rgba == gradient.rgba);
    let want = Vec3::from(DUSK) + Vec3::from(color);
    assert_shows(&atmosphere, PX / 2, PX / 2, want, "no sun");
}

/// Without the atmosphere the air is taken at a body's centre, so a wide body's upper half still
/// shows under the horizon and a wide one is close to the full sky's.
///
/// The widest channel difference in linear light over a 40 degree body of radiance 0.5 centred 40
/// degrees up, on the RTX 3090: 0.089, the air's change from its lower edge to its centre.
#[test]
fn needs_gpu_sky_body_fallback_takes_the_air_at_its_centre() {
    const BOUND: f32 = 0.1;
    let (Some(full), Some(off)) = (
        skip_or_renderer("sky_body_fallback"),
        off("sky_body_fallback_off"),
    ) else {
        return;
    };
    let color = [0.5; 3];
    let mut low = atmosphere(toward(-30.0), toward(0.0), 14.0);
    low.sky_bodies = vec![body(toward(-1.0), 9.0, color)];
    let image = draw(&off, &low);
    let mut above = 0;
    for (x, y) in pixels() {
        let dir = ray(&low, x, y);
        if dir.y < -0.002 {
            assert_eq!(pixel(&image, x, y)[..3], [0; 3], "{x} {y}");
        } else if dir.y > 0.01 && dir.angle_between(toward(-1.0)) < 4.0_f32.to_radians() {
            let want = Vec3::from(color) * air::body_light(&Air::EARTH, toward(-1.0).y);
            assert_shows(&image, x, y, want, "upper part");
            above += 1;
        }
    }
    assert!(above > 100, "{above}");

    let mut wide = atmosphere(toward(-30.0), toward(40.0), 50.0);
    wide.sky_bodies = vec![body(toward(40.0), 40.0, color)];
    let (live, plain) = (draw(&full, &wide), draw(&off, &wide));
    let mut worst = 0.0_f32;
    for (x, y) in pixels() {
        if ray(&wide, x, y).angle_between(toward(40.0)) < 19.0_f32.to_radians() {
            let gap = (linear(&live, x, y) - linear(&plain, x, y)).abs();
            worst = worst.max(gap.max_element());
        }
    }
    println!("40 degree body, fallback against the full sky: {worst:.4}");
    assert!(worst > 0.0 && worst <= BOUND, "{worst}");
}

#[test]
fn needs_gpu_sky_body_hides_the_stars_over_the_volume() {
    let Some(mut renderer) = skip_or_renderer("sky_body_over_the_volume") else {
        return;
    };
    renderer.set_cloud_volume(Some(SlabMarch::default_for(CloudMarchKind::Volume)));
    check_a_body_hides_the_stars(&renderer, CloudMode::Flat, "volume");
}

/// A nebula of one colour over the whole sky takes the air along each pixel's ray and stops at the
/// horizon.
#[test]
fn needs_gpu_sky_body_air_dims_the_nebula() {
    let Some(renderer) = skip_or_renderer("sky_body_air_dims_the_nebula") else {
        return;
    };
    let color = [0.3, 0.25, 0.2];
    for mode in [CloudMode::Flat, CloudMode::Slab] {
        let mut scene = atmosphere(toward(-30.0), toward(0.0), 60.0);
        scene.clouds = Some(layer(0.0, mode));
        scene.nebula = Some(NebulaData {
            colors: [color; 2],
            ..nebula(1.0)
        });
        let image = draw(&renderer, &scene);
        for (x, y) in pixels() {
            let dir = ray(&scene, x, y);
            if dir.y < -0.002 {
                assert_eq!(pixel(&image, x, y)[..3], [0; 3], "{mode:?}: {x} {y}");
            } else if dir.y > 0.02 {
                let want = Vec3::from(color) * through(dir.y);
                assert_shows(&image, x, y, want, &format!("{mode:?}"));
            }
        }
    }
}

/// The sky's GPU time at 1080p with no bodies, small ones, large overlapping ones, and over the far
/// field.
#[test]
#[ignore = "bench: run alone on an idle pinned GPU"]
fn needs_gpu_bench_sky_bodies() {
    let renderer = skip_or_renderer("sky_bodies_bench").expect("an adapter");
    let size = FrameSize::native(1920, 1080);
    let mut readback = renderer.new_stream_readback(size).expect("a ring");
    let mut timings = renderer.new_pass_timing_ring();
    let mut frame = FrameIndex(0);

    let mut bare = sky(DUSK, 60.0, 0.0, 30.0_f32.to_radians());
    bare.camera.projection = Mat4::perspective_rh(60.0_f32.to_radians(), 16.0 / 9.0, 0.1, 1000.0);
    bare.sun = Some(test_sun(Vec3::new(-0.5, -0.5, 0.7), Vec3::ONE, 0.005));
    // Eight round the view's middle, rimmed, lit and not.
    let eight = |degrees: f32| -> Vec<SkyBodyData> {
        (0..8)
            .map(|i| {
                let (sin, cos) = (i as f32 * std::f32::consts::TAU / 8.0).sin_cos();
                let at = toward(30.0) + Vec3::new(cos * 0.35, sin * 0.2, 0.0);
                SkyBodyData {
                    lit: i % 2 == 0,
                    rim_color: [0.2, 0.3, 0.5],
                    rim_width: 0.3,
                    ..body(at, degrees, [0.5, 0.4, 0.3])
                }
            })
            .collect()
    };
    let far = |mut scene: RenderScene| {
        scene.stars = Some(stars(7));
        scene.nebula = Some(nebula(0.6));
        scene
    };
    let with = |mut scene: RenderScene, degrees| {
        scene.sky_bodies = eight(degrees);
        scene
    };
    let cases = [
        ("no bodies", bare.clone()),
        ("8 of 2 degrees", with(bare.clone(), 2.0)),
        ("8 of 60 degrees", with(bare.clone(), 60.0)),
        ("stars and nebula", far(bare.clone())),
        ("stars, nebula and 8 of 60", with(far(bare.clone()), 60.0)),
    ];
    for (name, scene) in cases {
        let mut passes = Vec::new();
        for i in 0..360 {
            renderer
                .render_streamed(&scene, size, &mut readback, frame, Some(&mut timings))
                .expect("renders");
            frame = FrameIndex(frame.0 + 1);
            renderer.wait_idle().expect("idle");
            let sample = renderer.collect_pass_timings(&mut timings);
            if i >= 60 {
                passes.extend(sample.and_then(|(_, t)| t.frame_gpu_time_ms));
            }
        }
        passes.sort_by(f64::total_cmp);
        println!(
            "{name}, 1080p: the graph's GPU {:.3} ms (p95 {:.3})",
            passes[passes.len() / 2],
            passes[passes.len() * 95 / 100]
        );
    }
}
