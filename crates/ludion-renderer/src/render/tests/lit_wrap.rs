//! `ParticleInstance.light_wrap`: a lit particle level with its light, as seen from the camera.

use super::*;

const SIDE: u32 = 64;
const AT: Vec3 = Vec3::new(0.0, 0.0, -5.0);
/// Both lamps stand this far from the particle: beside it, and between it and the camera.
const BESIDE: Vec3 = Vec3::new(2.0, 0.0, -5.0);
const IN_FRONT: Vec3 = Vec3::new(0.0, 0.0, -3.0);

/// What lights the particle: a lamp at a point, or the sun travelling along a direction.
#[derive(Clone, Copy)]
enum Source {
    None,
    Lamp(Vec3),
    Sun(Vec3),
}

fn centre(renderer: &Renderer, source: Source, shadowed: bool, wrap: f32) -> [u8; 3] {
    let mut scene = RenderScene::empty((SIDE, SIDE));
    scene.camera = origin_camera(SIDE, SIDE);
    scene.ambient = [0.1; 3];
    scene.post = Some(exact_post());
    match source {
        Source::None => {}
        Source::Lamp(at) => {
            let mut lamp = point_light(at, 0.5, 30.0);
            lamp.shadow = Some(crate::scene::LocalShadowData {
                bias: 0.05,
                near: 0.1,
                distance: None,
                fade: 0.0,
            });
            scene.lights = vec![lamp];
        }
        Source::Sun(direction) => {
            scene.sun = Some(test_sun(direction, Vec3::splat(0.4), 0.002));
        }
    }
    let mut p = particle(AT, 2.0, [1.0; 4], 0.0);
    p.lit = true;
    p.shadowed = shadowed;
    p.light_wrap = wrap;
    scene.particles = vec![p];
    let image = renderer
        .render(&scene, FrameSize::native(SIDE, SIDE))
        .expect("render");
    rgb_at(&image, SIDE / 2, SIDE / 2)
}

/// At wrap 0 a light level with the particle leaves only the ambient; at 1 it counts as one in
/// front at the same distance. Lamp and sun, with and without the shadow taps. Skips with no GPU.
#[test]
fn needs_gpu_light_wrap_lights_a_particle_level_with_its_light() {
    let Some(renderer) = skip_or_renderer("light_wrap_lights_a_particle_level_with_its_light")
    else {
        return;
    };
    let cases = [
        ("lamp", Source::Lamp(BESIDE), Source::Lamp(IN_FRONT)),
        ("sun", Source::Sun(Vec3::NEG_X), Source::Sun(Vec3::NEG_Z)),
    ];
    for shadowed in [false, true] {
        let ambient = centre(&renderer, Source::None, shadowed, 0.0);
        for (what, beside, front) in cases {
            let flat = centre(&renderer, beside, shadowed, 0.0);
            let half = centre(&renderer, beside, shadowed, 0.5);
            let wrapped = centre(&renderer, beside, shadowed, 1.0);
            let head_on = centre(&renderer, front, shadowed, 0.0);
            eprintln!(
                "{what} shadowed={shadowed}: ambient {ambient:?}, beside at 0 {flat:?}, 0.5 {half:?}, 1 {wrapped:?}, in front {head_on:?}"
            );
            assert_eq!(flat, ambient, "{what} {shadowed}");
            assert_eq!(wrapped, head_on, "{what} {shadowed}");
            assert!(head_on[0] > ambient[0] + 20, "{what} {shadowed}");
            assert!(
                ambient[0] < half[0] && half[0] < wrapped[0],
                "{what} {shadowed}"
            );
        }
    }
}
