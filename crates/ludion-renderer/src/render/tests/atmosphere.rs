//! The physical atmosphere behind the dev-only evaluation switch.

use super::*;
use crate::CloudMode;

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

/// A sky from 10 km up, clouds above the eye: around an origin up there it is the sky drawn around
/// zero. The atmosphere's colour and the cloud layer read the eye's altitude.
#[test]
fn needs_gpu_the_sky_from_ten_kilometres_holds_still_when_the_origin_rises() {
    let Some(mut renderer) = skip_or_renderer("sky_from_ten_kilometres") else {
        return;
    };
    renderer.set_atmosphere_spike(true);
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
            scene.clouds = Some(crate::CloudData {
                offset: [120.0, -340.0],
                inv_scale: 1.0 / 400.0,
                cover: 0.55,
                softness: 1.0,
                altitude: 10_600.0 - origin,
                color: [0.45, 0.46, 0.48],
                shadow: 1.0,
                mode,
            });
            renderer.render(&scene, size).expect("renders").rgba
        };
        let (zero, moved, at_eye) = (draw(0.0), draw(10_240.0), draw(10_000.0));
        let worst = |a: &[u8]| a.iter().zip(&moved).map(|(a, b)| a.abs_diff(*b)).max();
        println!(
            "{mode:?} sky from 10 km: {:?} levels from zero's, {:?} from the eye's",
            worst(&zero),
            worst(&at_eye)
        );
        // The zero reference's own ray is the rough one: its eye is 10 km from its origin.
        assert!(worst(&zero) <= Some(16), "{mode:?}: {:?}", worst(&zero));
        assert!(worst(&at_eye) <= Some(2), "{mode:?}: {:?}", worst(&at_eye));
    }
}
