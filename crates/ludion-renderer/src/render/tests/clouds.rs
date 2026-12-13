//! Clouds: GPU tests over the cloud layer in the sky pass, on the sun, in the shafts and in the
//! ambient.

use super::*;
use crate::clouds::{CloudData, CloudMode, cloud_density_lod, cloud_sun_share, drift_offset};
use ludion_core::math::glam::Quat;

pub(super) const PX: u32 = 128;
const SCALE: f32 = 200.0;

pub(super) fn size() -> FrameSize {
    FrameSize::native(PX, PX)
}

/// Red clouds, so they cannot be mistaken for the blue sky.
fn clouds(cover: f32, seconds: f64) -> CloudData {
    CloudData {
        offset: drift_offset([20.0, 5.0], [0.0; 2], 1, SCALE, seconds, [0.0; 2]),
        inv_scale: 1.0 / SCALE,
        cover,
        softness: 0.05,
        altitude: 1000.0,
        color: [0.8, 0.0, 0.0],
        shadow: 1.0,
        mode: CloudMode::Flat,
    }
}

/// A flat blue sky with a red sun, seen from the origin 40 degrees above the horizon.
fn sky(clouds: Option<CloudData>) -> RenderScene {
    let mut scene = RenderScene::empty((PX, PX));
    let up = 40.0_f32.to_radians();
    scene.camera = crate::scene::RenderCamera {
        view: Mat4::look_at_rh(Vec3::ZERO, Vec3::new(0.0, up.sin(), -up.cos()), Vec3::Y),
        ..origin_camera(PX, PX)
    };
    scene.environment = Some(crate::scene::EnvironmentData {
        sky_zenith: [0.0, 0.0, 0.6],
        sky_horizon: [0.0, 0.0, 0.6],
        sky_ground: [0.0, 0.0, 0.6],
        sun_disc_size: 0.0,
        sun_disc_intensity: 1.0,
        ambient: [0.0; 3],
        ibl_intensity: 1.0,
    });
    scene.sun = Some(test_sun(
        Vec3::new(0.0, -1.0, 0.5),
        Vec3::new(1.0, 0.0, 0.0),
        0.005,
    ));
    scene.post = Some(exact_post());
    scene.clouds = clouds;
    scene
}

/// The world ray through the centre of pixel `(x, y)`.
pub(super) fn ray_at(scene: &RenderScene, x: u32, y: u32) -> Vec3 {
    let ndc = |p: u32| (p as f32 + 0.5) / PX as f32 * 2.0 - 1.0;
    let far = scene.depth_view_proj().inverse() * Vec3::new(ndc(x), -ndc(y), 1.0).extend(1.0);
    (far.truncate() / far.w - scene.camera.position).normalize()
}

/// The twin's density where pixel `(x, y)`'s ray meets the layer, band-limited to the pixel as the
/// sky draws it: the footprint is the shader's `fwidth`, the differences across the pixel's 2×2 quad.
fn twin_at(scene: &RenderScene, data: &CloudData, x: u32, y: u32) -> f32 {
    let hit = |x, y| {
        let dir = ray_at(scene, x, y);
        assert!(dir.y > 0.15, "the whole frame is above the horizon fade");
        scene.camera.position + dir * ((data.altitude - scene.camera.position.y) / dir.y)
    };
    let here = hit(x, y);
    let (left, top) = (x & !1, y & !1);
    let width = (hit(left + 1, y) - hit(left, y)).abs() + (hit(x, top + 1) - hit(x, top)).abs();
    let footprint = width.x.max(width.z) * data.inv_scale;
    cloud_density_lod([here.x, here.z], data, footprint)
}

#[test]
fn needs_gpu_zero_cover_draws_no_clouds() {
    let Some(renderer) = skip_or_renderer("zero_cover_draws_no_clouds") else {
        return;
    };
    let bare = renderer.render(&sky(None), size()).expect("bare");
    let clear = renderer
        .render(&sky(Some(clouds(0.0, 3.0))), size())
        .expect("clear");
    assert_eq!(bare.rgba, clear.rgba);
}

#[test]
fn needs_gpu_full_cover_replaces_the_gradient() {
    let Some(renderer) = skip_or_renderer("full_cover_replaces_the_gradient") else {
        return;
    };
    let bare = renderer.render(&sky(None), size()).expect("bare");
    let overcast = renderer
        .render(&sky(Some(clouds(1.0, 3.0))), size())
        .expect("overcast");
    for y in 0..PX {
        for x in 0..PX {
            let (was, is) = (pixel(&bare, x, y), pixel(&overcast, x, y));
            assert!(
                is[0] > 200 && is[0] > was[0] && is[2] < 8 && was[2] > 150,
                "({x}, {y}): {was:?} -> {is:?}"
            );
        }
    }
}

/// Away from cloud edges the rendered frame agrees with the CPU twin: clear where it reads 0, cloud
/// where it reads 1.
#[test]
fn needs_gpu_the_drawn_clouds_match_the_cpu_twin() {
    let Some(renderer) = skip_or_renderer("the_drawn_clouds_match_the_cpu_twin") else {
        return;
    };
    let data = clouds(0.5, 3.0);
    let scene = sky(Some(data));
    let bare = renderer.render(&sky(None), size()).expect("bare");
    let drawn = renderer.render(&scene, size()).expect("drawn");
    let (mut clear, mut cloud) = (0, 0);
    for y in 1..PX - 1 {
        for x in 1..PX - 1 {
            let around: Vec<f32> = (y - 1..=y + 1)
                .flat_map(|j| (x - 1..=x + 1).map(move |i| (i, j)))
                .map(|(i, j)| twin_at(&scene, &data, i, j))
                .collect();
            let (was, is) = (pixel(&bare, x, y), pixel(&drawn, x, y));
            if around.iter().all(|&d| d == 0.0) {
                clear += 1;
                assert_eq!(was, is, "({x}, {y}) is clear sky");
            } else if around.iter().all(|&d| d == 1.0) {
                cloud += 1;
                assert!(is[0] > 200 && is[2] < 8, "({x}, {y}) is cloud: {is:?}");
            }
        }
    }
    assert!(clear > 500 && cloud > 500, "clear {clear}, cloud {cloud}");
}

/// The low sky, where a pixel spans many metres of the layer, does not shimmer as the clouds drift:
/// one tick moves them a third of a metre, and the frame barely changes.
///
/// Mean absolute difference per channel byte between the two ticks, on the RTX 3090: 0.101. With the
/// sky calling the full-detail `cloud_density` instead it is 0.268, over the bound.
#[test]
fn needs_gpu_horizon_clouds_do_not_shimmer() {
    const BOUND: f64 = 0.17;
    let Some(renderer) = skip_or_renderer("horizon_clouds_do_not_shimmer") else {
        return;
    };
    let low = |seconds| {
        let mut scene = sky(Some(CloudData {
            altitude: 3000.0,
            ..clouds(0.5, seconds)
        }));
        let up = 12.0_f32.to_radians();
        scene.camera.view =
            Mat4::look_at_rh(Vec3::ZERO, Vec3::new(0.0, up.sin(), -up.cos()), Vec3::Y);
        // About 1.4 mrad a pixel, near a 1080p game's.
        scene.camera.projection = Mat4::perspective_rh(10.0_f32.to_radians(), 1.0, 0.1, 1000.0);
        scene
    };
    let first = low(3.0);
    let (bottom, top) = (
        ray_at(&first, PX / 2, PX - 1).y,
        ray_at(&first, PX / 2, 0).y,
    );
    assert!(bottom > 0.115 && top < 0.31, "band {bottom}..{top}");
    let a = renderer.render(&first, size()).expect("first tick");
    let b = renderer
        .render(&low(3.0 + 1.0 / 60.0), size())
        .expect("next tick");
    assert_ne!(a.rgba, b.rgba, "the clouds drifted");
    let mean = a
        .rgba
        .iter()
        .zip(&b.rgba)
        .map(|(&a, &b)| f64::from(a.abs_diff(b)))
        .sum::<f64>()
        / a.rgba.len() as f64;
    println!("horizon cloud difference over one tick: {mean}");
    assert!(mean <= BOUND, "the horizon shimmers: {mean}");
}

#[test]
fn needs_gpu_clouds_follow_the_clock() {
    let Some(renderer) = skip_or_renderer("clouds_follow_the_clock") else {
        return;
    };
    let frame = |seconds| {
        renderer
            .render(&sky(Some(clouds(0.5, seconds))), size())
            .expect("frame")
    };
    let first = frame(3.0);
    assert_eq!(
        first.rgba,
        frame(3.0).rgba,
        "the same time is byte-identical"
    );
    assert_ne!(first.rgba, frame(8.0).rgba, "the clouds drifted");
}

/// [`clouds`] with masses small enough that a few tens of metres of ground hold clear and cloud.
pub(super) fn small_clouds(cover: f32) -> CloudData {
    CloudData {
        offset: drift_offset([0.0; 2], [0.0; 2], 1, 15.0, 0.0, [0.0; 2]),
        inv_scale: 1.0 / 15.0,
        altitude: 100.0,
        ..clouds(cover, 0.0)
    }
}

/// Grey ground seen from above under a slanted white sun, with no `Environment`.
pub(super) fn sunlit_ground() -> RenderScene {
    let mut scene = RenderScene::empty((PX, PX));
    let position = Vec3::new(0.0, 30.0, 30.0);
    scene.camera = crate::scene::RenderCamera {
        view: Mat4::look_at_rh(position, Vec3::ZERO, Vec3::Y),
        position,
        ..origin_camera(PX, PX)
    };
    scene.sun = Some(test_sun(Vec3::new(0.3, -1.0, 0.2), Vec3::ONE, 0.005));
    scene.meshes = vec![ground(400.0)].into();
    scene.post = Some(exact_post());
    scene
}

fn sunless(mut scene: RenderScene) -> RenderScene {
    scene.sun = scene.sun.map(|mut sun| {
        sun.color = Vec3::ZERO;
        sun
    });
    scene
}

/// A sky, ground, a block, a sun and shafts: every term the layer reaches, at once.
#[test]
fn needs_gpu_zero_cover_leaves_a_lit_scene_alone() {
    let Some(renderer) = skip_or_renderer("zero_cover_leaves_a_lit_scene_alone") else {
        return;
    };
    let frame = |clouds| {
        let mut scene = sky(clouds);
        let position = Vec3::new(0.0, 3.0, 12.0);
        scene.camera = crate::scene::RenderCamera {
            view: Mat4::look_at_rh(position, Vec3::new(0.0, 2.0, 0.0), Vec3::Y),
            position,
            ..origin_camera(PX, PX)
        };
        scene.sun = Some(test_sun(Vec3::new(0.2, -0.6, 0.8), Vec3::ONE, 0.002));
        scene.meshes = vec![
            ground(40.0),
            cube(Vec3::new(0.0, 1.0, 0.0), Vec3::splat(2.0), [0.5; 4]),
        ]
        .into();
        scene.post = Some(PostData {
            shafts: 8.0,
            fog_density: 0.05,
            ..exact_post()
        });
        renderer.render(&scene, size()).expect("frame")
    };
    assert_eq!(frame(None).rgba, frame(Some(clouds(0.0, 3.0))).rgba);
}

/// The lit scene seen from above, so no sky pixel is in frame: with `shadow` 0 every term the layer
/// reaches is as with no layer.
#[test]
fn needs_gpu_zero_shadow_leaves_the_lighting_alone() {
    let Some(renderer) = skip_or_renderer("zero_shadow_leaves_the_lighting_alone") else {
        return;
    };
    let frame = |clouds| {
        let mut scene = sky(clouds);
        let position = Vec3::new(0.0, 14.0, 14.0);
        scene.camera = crate::scene::RenderCamera {
            view: Mat4::look_at_rh(position, Vec3::ZERO, Vec3::Y),
            position,
            ..origin_camera(PX, PX)
        };
        for (x, y) in [(0, 0), (PX - 1, 0)] {
            assert!(ray_at(&scene, x, y).y < 0.0, "the sky is out of frame");
        }
        scene.sun = Some(test_sun(Vec3::new(0.2, -0.6, 0.8), Vec3::ONE, 0.002));
        scene.meshes = vec![
            ground(400.0),
            cube(Vec3::new(0.0, 1.0, 0.0), Vec3::splat(2.0), [0.5; 4]),
        ]
        .into();
        scene.post = Some(PostData {
            shafts: 8.0,
            fog_density: 0.05,
            ..exact_post()
        });
        renderer.render(&scene, size()).expect("frame").rgba
    };
    let bare = frame(None);
    let data = clouds(0.8, 3.0);
    assert_eq!(
        frame(Some(CloudData {
            shadow: 0.0,
            ..data
        })),
        bare
    );
    assert_ne!(frame(Some(data)), bare, "the layer reaches this frame");
}

/// With full cover the band under the horizon fade is the cloud colour, with half cover half way to
/// it, and below the horizon nothing changes.
#[test]
fn needs_gpu_overcast_reaches_the_horizon() {
    let Some(renderer) = skip_or_renderer("overcast_reaches_the_horizon") else {
        return;
    };
    let level = |clouds| {
        let mut scene = sky(clouds);
        scene.camera.view = Mat4::look_at_rh(Vec3::ZERO, Vec3::NEG_Z, Vec3::Y);
        scene
    };
    let render = |clouds| renderer.render(&level(clouds), size()).expect("frame");
    let bare = render(None);
    let full = render(Some(clouds(1.0, 3.0)));
    let half = render(Some(clouds(0.5, 3.0)));
    let scene = level(None);
    let (mut band, mut ground) = (0, 0);
    for y in 0..PX {
        for x in 0..PX {
            let dir = ray_at(&scene, x, y);
            let was = pixel(&bare, x, y);
            let (is, mid) = (pixel(&full, x, y), pixel(&half, x, y));
            if dir.y < 0.0 {
                ground += 1;
                assert_eq!(is, was, "({x}, {y}) is below the horizon");
                assert_eq!(mid, was, "({x}, {y}) is below the horizon");
            } else if dir.y < 0.03 {
                band += 1;
                assert!(was[2] > 150, "({x}, {y}) is bare sky: {was:?}");
                assert!(is[0] > 200 && is[2] < 8, "({x}, {y}) is overcast: {is:?}");
                let (red, blue) = (linear_from_srgb8(mid[0]), linear_from_srgb8(mid[2]));
                assert!(
                    (red - 0.4).abs() < 0.03 && (blue - 0.3).abs() < 0.03,
                    "({x}, {y}) is half way: {mid:?}"
                );
            }
        }
    }
    assert!(band > 100 && ground > 1000, "band {band}, ground {ground}");
}

/// The ground agrees with the CPU twin: lit as without clouds where the share is 1, as with no sun
/// where it is 0 (both away from cloud edges), and on a soft edge that share of the way between them.
///
/// On the RTX 3090, 5 of the 2148 soft-edge pixels are more than 2 levels off, the worst by 7, all at
/// a share between 0.1 and 0.9: the softness-0.05 ramp is steep enough there for the `f32` rounding
/// of the hit position to show.
#[test]
fn needs_gpu_the_cloud_shadow_matches_the_cpu_twin() {
    let Some(renderer) = skip_or_renderer("the_cloud_shadow_matches_the_cpu_twin") else {
        return;
    };
    let data = small_clouds(0.5);
    let mut scene = sunlit_ground();
    let lit = renderer.render(&scene, size()).expect("lit");
    let dark = renderer
        .render(&sunless(sunlit_ground()), size())
        .expect("dark");
    scene.clouds = Some(data);
    let shaded = renderer.render(&scene, size()).expect("shaded");

    let inverse = scene.depth_view_proj().inverse();
    let to_sun = (-scene.sun.as_ref().expect("a sun").direction).to_array();
    let share = |x: u32, y: u32| {
        let ndc = |p: u32| (p as f32 + 0.5) / PX as f32 * 2.0 - 1.0;
        let far = inverse * Vec3::new(ndc(x), -ndc(y), 1.0).extend(1.0);
        let eye = scene.camera.position;
        let dir = far.truncate() / far.w - eye;
        let hit = eye - dir * (eye.y / dir.y);
        cloud_sun_share([hit.x, 0.0, hit.z], to_sun, &data)
    };
    let (mut clear, mut cloud) = (0, 0);
    let (mut soft, mut off, mut worst) = (0, 0, 0);
    for y in 1..PX - 1 {
        for x in 1..PX - 1 {
            let centre = share(x, y);
            if centre > 0.0 && centre < 1.0 {
                soft += 1;
                let mut step = 0;
                for (is, lit, dark) in pixel(&shaded, x, y)
                    .into_iter()
                    .zip(pixel(&lit, x, y))
                    .zip(pixel(&dark, x, y))
                    // Alpha is not light.
                    .map(|((is, lit), dark)| (is, lit, dark))
                    .take(3)
                {
                    let (lit, dark) = (linear_from_srgb8(lit), linear_from_srgb8(dark));
                    let want = srgb8_round((dark + (lit - dark) * f64::from(centre)) as f32);
                    step = step.max((i32::from(is) - want).abs());
                }
                off += u32::from(step > 2);
                worst = worst.max(step);
            }
            let around: Vec<f32> = (y - 1..=y + 1)
                .flat_map(|j| (x - 1..=x + 1).map(move |i| (i, j)))
                .map(|(i, j)| share(i, j))
                .collect();
            if around.iter().all(|&s| s == 1.0) {
                clear += 1;
                assert_eq!(pixel(&shaded, x, y), pixel(&lit, x, y), "({x}, {y}) is lit");
            } else if around.iter().all(|&s| s == 0.0) {
                cloud += 1;
                assert_eq!(
                    pixel(&shaded, x, y),
                    pixel(&dark, x, y),
                    "({x}, {y}) is in cloud shadow"
                );
            }
        }
    }
    assert!(clear > 500 && cloud > 500, "clear {clear}, cloud {cloud}");
    println!("soft cloud edge: {soft} pixels, {off} over 2 levels, worst {worst}");
    assert!(soft > 200, "{soft} pixels on a soft edge");
    assert!(
        off <= 10 && worst <= 8,
        "soft edges off the twin: {off} pixels over 2 levels, worst {worst}"
    );
    assert_ne!(lit.rgba, dark.rgba, "the sun lights the ground");
}

/// The cloud shadow on distant ground does not shimmer as the clouds drift. A low sun on a slope
/// stretches the point looked up on the layer several metres per metre of ground, so a far pixel spans
/// tens of metres of cloud. The ground reads the full-detail field, and nearly all of what one tick
/// changes is the clouds moving, which no filter would remove.
///
/// Mean absolute difference per channel byte between the two ticks, on the RTX 3090: 0.227. The CPU
/// twin of the sun term alone, which runs higher than the shaded frame, gives 0.299 sampled at pixel
/// centres, 0.242 supersampled 8×8 (the ideal antialiased frame) and 0.207 band-limited to the pixel.
/// The bound is read against the supersampled ideal, not against the sky's horizon bound.
#[test]
fn needs_gpu_ground_cloud_shadow_does_not_shimmer() {
    const BOUND: f64 = 0.28;
    let Some(renderer) = skip_or_renderer("ground_cloud_shadow_does_not_shimmer") else {
        return;
    };
    // A 30 degree slope three kilometres out, facing the camera and a sun 10 degrees up behind it.
    let slope = Quat::from_rotation_x(30.0_f32.to_radians());
    let elevation = 10.0_f32.to_radians();
    let frame = |clouds: Option<CloudData>| {
        let mut scene = sunlit_ground();
        scene.camera = crate::scene::RenderCamera {
            view: Mat4::look_at_rh(Vec3::ZERO, Vec3::NEG_Z, Vec3::Y),
            // About 1.4 mrad a pixel, as in the horizon test.
            projection: Mat4::perspective_rh(10.0_f32.to_radians(), 1.0, 1.0, 10_000.0),
            position: Vec3::ZERO,
        };
        scene.sun = Some(test_sun(
            Vec3::new(0.0, -elevation.sin(), -elevation.cos()),
            Vec3::ONE,
            0.005,
        ));
        scene.meshes = vec![MeshInstance {
            model: Mat4::from_translation(Vec3::new(0.0, 0.0, -3000.0))
                * Mat4::from_quat(slope)
                * Mat4::from_scale(Vec3::new(2000.0, 1.0, 2000.0)),
            normal_matrix: Mat3::from_quat(slope),
            ..ground(1.0)
        }]
        .into();
        scene.clouds = clouds;
        renderer.render(&scene, size()).expect("frame").rgba
    };
    let lit = frame(None);
    assert!(
        lit.chunks(4).all(|p| p[0] > 100),
        "sunlit ground fills the frame"
    );
    let a = frame(Some(clouds(0.5, 3.0)));
    let b = frame(Some(clouds(0.5, 3.0 + 1.0 / 60.0)));
    let shaded = a
        .chunks(4)
        .zip(lit.chunks(4))
        .filter(|(a, l)| a != l)
        .count();
    assert!(
        shaded > 1000 && shaded < (PX * PX) as usize - 1000,
        "the frame holds sun and cloud shadow: {shaded}"
    );
    assert_ne!(a, b, "the clouds drifted");
    let mean = a
        .iter()
        .zip(&b)
        .map(|(&a, &b)| f64::from(a.abs_diff(b)))
        .sum::<f64>()
        / a.len() as f64;
    println!("ground cloud shadow difference over one tick: {mean}");
    assert!(mean <= BOUND, "the ground shimmers: {mean}");
}

/// A wrapped mesh (the second sun term) and the terrain: full cover takes the whole sun, zero cover
/// none of it.
#[test]
fn needs_gpu_full_cover_takes_the_sun_off_wrap_and_terrain() {
    let Some(renderer) = skip_or_renderer("full_cover_takes_the_sun_off_wrap_and_terrain") else {
        return;
    };
    let wrapped = || {
        let mut scene = sunlit_ground();
        scene.meshes = vec![MeshInstance {
            wrap: 0.8,
            ..ground(400.0)
        }]
        .into();
        scene
    };
    let terrain = || {
        let mut scene = sunlit_ground();
        scene.meshes = vec![].into();
        scene.terrain = Some(super::terrain::plane_terrain(Vec3::ZERO));
        scene
    };
    let scenes: [(&str, &dyn Fn() -> RenderScene); 2] = [("wrap", &wrapped), ("terrain", &terrain)];
    for (name, build) in scenes {
        let frame = |scene: RenderScene| renderer.render(&scene, size()).expect("frame").rgba;
        let under = |cover| {
            let mut scene = build();
            scene.clouds = Some(small_clouds(cover));
            frame(scene)
        };
        let lit = frame(build());
        let dark = frame(sunless(build()));
        assert_ne!(lit, dark, "{name}: the sun lights it");
        assert_eq!(under(0.0), lit, "{name}: zero cover");
        assert_eq!(under(1.0), dark, "{name}: full cover");
    }
}

/// Both shaft marches (the orthographic camera takes the layered one): full cover leaves nothing to
/// scatter, zero cover or zero shadow everything.
#[test]
fn needs_gpu_clouds_gate_the_shafts() {
    let Some(renderer) = skip_or_renderer("clouds_gate_the_shafts") else {
        return;
    };
    for ortho in [false, true] {
        let frame = |clouds: Option<CloudData>, intensity: f32| {
            let mut scene = shafts_scene(PX, PX);
            if ortho {
                scene.camera.projection = Mat4::orthographic_rh(-5.0, 5.0, -5.0, 5.0, 0.1, 1000.0);
            }
            scene.post = Some(shafts_post(intensity));
            scene.clouds = clouds;
            renderer.render(&scene, size()).expect("frame").rgba
        };
        assert_ne!(
            frame(None, 8.0),
            frame(None, 0.0),
            "ortho {ortho}: the shafts show"
        );
        assert_eq!(
            frame(Some(small_clouds(0.0)), 8.0),
            frame(None, 8.0),
            "ortho {ortho}"
        );
        let unshading = CloudData {
            shadow: 0.0,
            ..small_clouds(1.0)
        };
        assert_eq!(
            frame(Some(unshading), 8.0),
            frame(None, 8.0),
            "ortho {ortho}"
        );
        assert_eq!(
            frame(Some(small_clouds(1.0)), 8.0),
            frame(Some(small_clouds(1.0)), 0.0),
            "ortho {ortho}"
        );
    }
}

/// The beams fall through the gaps: with clouds, the share of the clear in-scatter each part of the
/// frame keeps matches a fine CPU integral of the sun's share along its eye ray. Uniform fog and no
/// casters, so the clouds are all that shades the march.
///
/// Mean absolute error of the kept share over 8×8-pixel blocks, on the RTX 3090: 0.183 with five
/// shares spread over the whole march, 0.047 with shares a quarter cell of layer apart, and 0.040 looking
/// at the sun, where it is 0.080 without the plane rule (a sample past the layer keeps the share where
/// the ray left it).
#[test]
fn needs_gpu_shafts_resolve_the_cloud_gaps() {
    for at_sun in [false, true] {
        shafts_resolve_the_cloud_gaps(at_sun);
    }
}

/// With `at_sun`, the camera looks straight at the sun, where the march's share is the same along the
/// whole eye ray.
fn shafts_resolve_the_cloud_gaps(at_sun: bool) {
    const BOUND: f64 = 0.06;
    const DENSITY: f32 = 0.003;
    const BLOCK: u32 = 8;
    let Some(renderer) = skip_or_renderer("shafts_resolve_the_cloud_gaps") else {
        return;
    };
    let data = CloudData {
        offset: [0.0; 2],
        inv_scale: 1.0 / 120.0,
        altitude: 300.0,
        ..clouds(0.5, 0.0)
    };
    let position = Vec3::new(0.0, 2.0, 0.0);
    let mut scene = RenderScene::empty((PX, PX));
    scene.camera = crate::scene::RenderCamera {
        view: Mat4::look_at_rh(position, position + Vec3::NEG_Z, Vec3::Y),
        position,
        ..origin_camera(PX, PX)
    };
    // A low sun ahead of the camera, in the forward lobe.
    let elevation = 20.0_f32.to_radians();
    if at_sun {
        let toward = Vec3::new(0.0, elevation.sin(), -elevation.cos());
        scene.camera.view = Mat4::look_at_rh(position, position + toward, Vec3::Y);
    }
    scene.sun = Some(test_sun(
        Vec3::new(0.0, -elevation.sin(), elevation.cos()),
        Vec3::ONE,
        0.002,
    ));
    scene.post = Some(PostData {
        fog_density: DENSITY,
        fog_color: [0.0; 3],
        shafts: 0.5,
        ..exact_post()
    });
    // What the shafts add, in linear light.
    let term = |clouds: Option<CloudData>| -> Vec<f64> {
        let mut on = scene.clone();
        on.clouds = clouds;
        let mut off = on.clone();
        off.post.as_mut().expect("post").shafts = 0.0;
        let on = renderer.render(&on, size()).expect("shafts on");
        let off = renderer.render(&off, size()).expect("shafts off");
        on.rgba
            .chunks(4)
            .zip(off.rgba.chunks(4))
            .map(|(on, off)| {
                assert!(on[0] < 255, "the term clips");
                linear_from_srgb8(on[0]) - linear_from_srgb8(off[0])
            })
            .collect()
    };
    let clear = term(None);
    let cloudy = term(Some(data));

    let to_sun = (-scene.sun.as_ref().expect("a sun").direction).to_array();
    let expected = |x: u32, y: u32| {
        const SAMPLES: u32 = 1024;
        let ray = ray_at(&scene, x, y);
        let (mut kept, mut total) = (0.0_f64, 0.0_f64);
        for i in 0..SAMPLES {
            let t = (i as f32 + 0.5) / SAMPLES as f32 * 3.0 / DENSITY;
            let weight = f64::from((-DENSITY * t).exp());
            // Past the layer's plane the share is the one where the ray left through it.
            let t = if ray.y > 0.0 {
                t.min((data.altitude - position.y) / ray.y * 0.999)
            } else {
                t
            };
            let share = cloud_sun_share((position + ray * t).to_array(), to_sun, &data);
            kept += weight * f64::from(share);
            total += weight;
        }
        kept / total
    };

    let (mut error, mut blocks) = (0.0, 0);
    let (mut least, mut most) = (1.0_f64, 0.0_f64);
    for top in (0..PX).step_by(BLOCK as usize) {
        for left in (0..PX).step_by(BLOCK as usize) {
            let pixels: Vec<(u32, u32)> = (top..top + BLOCK)
                .flat_map(|y| (left..left + BLOCK).map(move |x| (x, y)))
                .collect();
            let at = |x: u32, y: u32| (y * PX + x) as usize;
            // A dim in-scatter is too coarse in 8 bits to divide.
            if pixels.iter().any(|&(x, y)| clear[at(x, y)] < 0.08) {
                continue;
            }
            let (mut got, mut want) = (0.0, 0.0);
            for &(x, y) in &pixels {
                got += cloudy[at(x, y)] / clear[at(x, y)];
                want += expected(x, y);
            }
            let (got, want) = (got / pixels.len() as f64, want / pixels.len() as f64);
            error += (got - want).abs();
            blocks += 1;
            least = least.min(want);
            most = most.max(want);
        }
    }
    let error = error / f64::from(blocks);
    println!(
        "shaft cloud share error: {error} over {blocks} blocks, kept {least}..{most}, at the sun {at_sun}"
    );
    assert!(blocks > 100, "{blocks} blocks carry the in-scatter");
    assert!(
        most - least >= 0.5,
        "the frame spans the gaps: {least}..{most}"
    );
    assert!(error <= BOUND, "the beams miss the gaps: {error}");
}

/// Under full cover the ambient is even: a top and a side face seen at one angle shade alike, in the
/// cloud's colour.
#[test]
fn needs_gpu_overcast_ambient_is_even() {
    let Some(renderer) = skip_or_renderer("overcast_ambient_is_even") else {
        return;
    };
    let scene = |clouds| {
        let mut scene = sunless(sky(clouds));
        // 45 degrees down onto a cube: its top and front faces have the same `n · v`.
        let position = Vec3::new(0.0, 10.0, 10.0);
        scene.camera = crate::scene::RenderCamera {
            view: Mat4::look_at_rh(position, Vec3::ZERO, Vec3::Y),
            projection: Mat4::orthographic_rh(-3.0, 3.0, -3.0, 3.0, 0.1, 100.0),
            position,
        };
        let env = scene.environment.as_mut().expect("an environment");
        env.sky_zenith = [0.1, 0.2, 0.9];
        env.sky_horizon = [0.3, 0.3, 0.3];
        env.sky_ground = [0.02, 0.02, 0.02];
        scene.meshes = vec![cube(Vec3::ZERO, Vec3::splat(2.0), [0.7, 0.7, 0.7, 1.0])].into();
        scene
    };
    let faces = |clouds| {
        let scene = scene(clouds);
        let image = renderer.render(&scene, size()).expect("frame");
        [Vec3::Y, Vec3::Z].map(|at| {
            let (x, y) = pixel_of(&scene, at, PX, PX);
            pixel(&image, x, y)
        })
    };
    let [clear_top, clear_side] = faces(None);
    assert_ne!(clear_top, clear_side, "the clear sky is directional");
    let [top, side] = faces(Some(clouds(1.0, 3.0)));
    assert!(
        top.iter().zip(side).all(|(&a, b)| a.abs_diff(b) <= 1),
        "even: {top:?} vs {side:?}"
    );
    assert!(top[0] > top[2], "the red cloud's colour: {top:?}");
    assert_ne!(top, clear_top);
    assert_ne!(side, clear_side);
}
