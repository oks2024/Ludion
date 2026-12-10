//! Clouds: GPU tests over the cloud layer in the sky pass, on the sun, in the shafts and in the
//! ambient.

use super::*;
use crate::clouds::{CloudData, cloud_density_lod, cloud_sun_share, drift_offset};

const PX: u32 = 128;
const SCALE: f32 = 200.0;

fn size() -> FrameSize {
    FrameSize::native(PX, PX)
}

/// Red clouds, so they cannot be mistaken for the blue sky.
fn clouds(cover: f32, seconds: f64) -> CloudData {
    CloudData {
        offset: drift_offset([20.0, 5.0], 1, SCALE, seconds),
        inv_scale: 1.0 / SCALE,
        cover,
        softness: 0.05,
        altitude: 1000.0,
        color: [0.8, 0.0, 0.0],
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
fn ray_at(scene: &RenderScene, x: u32, y: u32) -> Vec3 {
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
fn small_clouds(cover: f32) -> CloudData {
    CloudData {
        offset: drift_offset([0.0; 2], 1, 15.0, 0.0),
        inv_scale: 1.0 / 15.0,
        altitude: 100.0,
        ..clouds(cover, 0.0)
    }
}

/// Grey ground seen from above under a slanted white sun, with no `Environment`.
fn sunlit_ground() -> RenderScene {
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

/// Away from cloud edges the ground agrees with the CPU twin: lit as without clouds where the share is
/// 1, as with no sun where it is 0.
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
    for y in 1..PX - 1 {
        for x in 1..PX - 1 {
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
    assert_ne!(lit.rgba, dark.rgba, "the sun lights the ground");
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
/// scatter, zero cover everything.
#[test]
fn needs_gpu_clouds_gate_the_shafts() {
    let Some(renderer) = skip_or_renderer("clouds_gate_the_shafts") else {
        return;
    };
    for ortho in [false, true] {
        let frame = |cover: Option<f32>, intensity: f32| {
            let mut scene = shafts_scene(PX, PX);
            if ortho {
                scene.camera.projection = Mat4::orthographic_rh(-5.0, 5.0, -5.0, 5.0, 0.1, 1000.0);
            }
            scene.post = Some(shafts_post(intensity));
            scene.clouds = cover.map(small_clouds);
            renderer.render(&scene, size()).expect("frame").rgba
        };
        assert_ne!(
            frame(None, 8.0),
            frame(None, 0.0),
            "ortho {ortho}: the shafts show"
        );
        assert_eq!(frame(Some(0.0), 8.0), frame(None, 8.0), "ortho {ortho}");
        assert_eq!(
            frame(Some(1.0), 8.0),
            frame(Some(1.0), 0.0),
            "ortho {ortho}"
        );
    }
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
