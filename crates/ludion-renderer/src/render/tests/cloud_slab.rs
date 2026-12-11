//! The marched clouds behind the dev-only evaluation switch.

use super::*;
use crate::cloud_slab::{CloudSpikeKind, SlabMarch};
use crate::clouds::CloudData;

const PX: u32 = 128;

fn clouds(cover: f32) -> CloudData {
    CloudData {
        offset: [0.0; 2],
        inv_scale: 1.0 / 200.0,
        cover,
        softness: 0.2,
        altitude: 1000.0,
        color: [0.2, 0.2, 0.22],
        shadow: 1.0,
    }
}

/// A sky-only frame looking along `look`, with a white sun 55 degrees up behind the camera's -z.
fn sky(look: Vec3, up: Vec3, clouds: Option<CloudData>) -> RenderScene {
    let mut scene = RenderScene::empty((PX, PX));
    scene.camera = crate::scene::RenderCamera {
        view: Mat4::look_at_rh(Vec3::ZERO, look, up),
        ..origin_camera(PX, PX)
    };
    scene.environment = Some(crate::scene::EnvironmentData {
        sky_zenith: [0.1, 0.2, 0.6],
        sky_horizon: [0.4, 0.5, 0.7],
        sky_ground: [0.2, 0.2, 0.2],
        sun_disc_size: 0.0,
        sun_disc_intensity: 1.0,
        ambient: [0.0; 3],
        ibl_intensity: 1.0,
    });
    scene.sun = Some(test_sun(Vec3::new(0.0, -1.0, 0.7), Vec3::ONE, 0.005));
    scene.post = Some(exact_post());
    scene.clouds = clouds;
    scene
}

/// No cover marches to exactly the background; full cover is a grey ceiling.
///
/// The frame is 8-bit, so a NaN cannot be read back as one; the composite writes it as black, which
/// the lower bound on the overcast pixel catches.
#[test]
fn needs_gpu_cloud_spikes_clear_is_the_background_and_overcast_is_grey() {
    let Some(mut renderer) = skip_or_renderer("cloud_spikes_clear_is_the_background") else {
        return;
    };
    for kind in [CloudSpikeKind::Slab, CloudSpikeKind::Volume] {
        renderer.set_cloud_spike(Some((kind, SlabMarch::default_for(kind))));
        for atmosphere in [false, true] {
            renderer.set_atmosphere_spike(atmosphere);
            check_clear_and_overcast(&mut renderer, kind, atmosphere);
        }
    }
}

fn check_clear_and_overcast(renderer: &mut Renderer, kind: CloudSpikeKind, atmosphere: bool) {
    let size = FrameSize::native(PX, PX);
    // Low enough to take in the horizon band as well as the marched sky.
    let look = Vec3::new(0.0, 0.4, -1.0);
    let none = renderer
        .render(&sky(look, Vec3::Y, None), size)
        .expect("none");
    let clear = renderer
        .render(&sky(look, Vec3::Y, Some(clouds(0.0))), size)
        .expect("clear");
    assert!(clear.rgba == none.rgba, "{kind:?}, atmosphere {atmosphere}");

    let overcast = renderer
        .render(&sky(Vec3::Y, Vec3::Z, Some(clouds(1.0))), size)
        .expect("overcast");
    let zenith = pixel(&overcast, PX / 2, PX / 2);
    let [r, g, b, _] = zenith.map(i32::from);
    let (low, high) = (r.min(g).min(b), r.max(g).max(b));
    assert!(
        low > 10 && high < 250,
        "{kind:?}, atmosphere {atmosphere}: {zenith:?}"
    );
    assert!(
        high - low < 40,
        "{kind:?}, atmosphere {atmosphere}: {zenith:?}"
    );
    // Looking at the sun: the overcast hides it, and its own ceiling is darker than the disc.
    let toward_sun = Vec3::new(0.0, 1.0, -0.7);
    let at_sun = |renderer: &mut Renderer, cover| {
        let mut scene = sky(toward_sun, Vec3::Z, Some(clouds(cover)));
        let environment = scene.environment.as_mut().expect("environment");
        environment.sun_disc_size = 5.0;
        environment.sun_disc_intensity = 8.0;
        let image = renderer.render(&scene, size).expect("at the sun");
        let [r, g, b, _] = pixel(&image, PX / 2, PX / 2).map(u32::from);
        r + g + b
    };
    let (open, hidden) = (at_sun(renderer, 0.0), at_sun(renderer, 1.0));
    assert!(
        hidden < open,
        "{kind:?}, atmosphere {atmosphere}: {hidden} under cloud, {open} clear"
    );
}
