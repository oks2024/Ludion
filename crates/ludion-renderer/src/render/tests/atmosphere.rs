//! The physical atmosphere behind the dev-only evaluation switch.

use super::*;

const PX: u32 = 128;

/// A sky-only frame looking along `look`, lit by a white sun travelling along `sun_travel`.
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
    scene.sun = Some(test_sun(sun_travel, Vec3::ONE, 0.005));
    scene.post = Some(exact_post());
    scene
}

/// Blue overhead under a high sun, red along the horizon toward a low one.
///
/// The frame is 8-bit, so a NaN or an infinity cannot be read back as one; the composite writes a
/// NaN as black, which the all-lit check catches.
#[test]
fn needs_gpu_atmosphere_spike_is_blue_overhead_and_red_at_sunset() {
    let Some(mut renderer) = skip_or_renderer("atmosphere_spike_is_blue_overhead") else {
        return;
    };
    renderer.set_atmosphere_spike(true);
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

    let elevation = 3.0_f32.to_radians();
    let travel = Vec3::new(0.0, -elevation.sin(), elevation.cos());
    let sunset = renderer
        .render(&sky(Vec3::NEG_Z, Vec3::Y, travel), size)
        .expect("sunset");
    // A few rows above the middle: the sky just over the horizon, under the sun.
    let horizon = pixel(&sunset, PX / 2, PX / 2 - 4);
    assert!(horizon[0] > horizon[2], "horizon {horizon:?}");
}
