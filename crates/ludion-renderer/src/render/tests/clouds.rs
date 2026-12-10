//! Clouds: GPU tests over the cloud layer in the sky pass.

use super::*;
use crate::clouds::{CloudData, cloud_density, drift_offset};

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

/// The twin's density where pixel `(x, y)`'s ray meets the layer.
fn twin_at(scene: &RenderScene, data: &CloudData, x: u32, y: u32) -> f32 {
    let ndc = |p: u32| (p as f32 + 0.5) / PX as f32 * 2.0 - 1.0;
    let far = scene.depth_view_proj().inverse() * Vec3::new(ndc(x), -ndc(y), 1.0).extend(1.0);
    let dir = (far.truncate() / far.w - scene.camera.position).normalize();
    assert!(dir.y > 0.12, "the whole frame is above the horizon fade");
    let hit = scene.camera.position + dir * ((data.altitude - scene.camera.position.y) / dir.y);
    cloud_density([hit.x, hit.z], data)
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
