//! The far field: GPU tests over the star field and the nebula in the sky pass.

use super::*;
use crate::clouds::{CloudData, CloudMode, drift_offset};
use crate::{NebulaData, StarsData};

const PX: u32 = 128;

fn size() -> FrameSize {
    FrameSize::native(PX, PX)
}

pub(super) fn stars(seed: u32) -> StarsData {
    StarsData {
        seed,
        density: 1.0,
        brightness: 4.0,
        tint_variation: 0.5,
    }
}

pub(super) fn nebula(coverage: f32) -> NebulaData {
    NebulaData {
        seed: 3,
        colors: [[0.4, 0.05, 0.6], [0.05, 0.3, 0.5]],
        coverage,
        scale: 30.0,
    }
}

/// A sky of one flat `gradient`, `fov` degrees tall, turned `yaw` radians to the right and `pitch`
/// up.
pub(super) fn sky(gradient: [f32; 3], fov: f32, yaw: f32, pitch: f32) -> RenderScene {
    let mut scene = RenderScene::empty((PX, PX));
    let forward = Vec3::new(
        pitch.cos() * yaw.sin(),
        pitch.sin(),
        -pitch.cos() * yaw.cos(),
    );
    scene.camera = crate::scene::RenderCamera {
        view: Mat4::look_at_rh(Vec3::ZERO, forward, Vec3::Y),
        projection: Mat4::perspective_rh(fov.to_radians(), 1.0, 0.1, 1000.0),
        position: Vec3::ZERO,
    };
    scene.environment = Some(crate::scene::EnvironmentData {
        sky_zenith: gradient,
        sky_horizon: gradient,
        sky_ground: gradient,
        sun_disc_size: 0.0,
        sun_disc_intensity: 1.0,
        ambient: [0.0; 3],
        ibl_intensity: 1.0,
    });
    scene.post = Some(exact_post());
    scene
}

const BLACK: [f32; 3] = [0.0; 3];
const DUSK: [f32; 3] = [0.02, 0.03, 0.08];

/// The frame's summed linear radiance.
fn radiance(image: &RenderedImage) -> f64 {
    image
        .rgba
        .chunks_exact(4)
        .flat_map(|p| &p[..3])
        .map(|&v| {
            let c = f64::from(v) / 255.0;
            if c <= 0.040_45 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        })
        .sum()
}

#[test]
fn needs_gpu_zero_density_and_coverage_draw_nothing() {
    let Some(renderer) = skip_or_renderer("zero_density_and_coverage_draw_nothing") else {
        return;
    };
    let bare = sky(DUSK, 40.0, 0.0, 0.3);
    let mut zero = bare.clone();
    zero.stars = Some(StarsData {
        density: 0.0,
        ..stars(1)
    });
    zero.nebula = Some(nebula(0.0));
    let bare = renderer.render(&bare, size()).expect("bare");
    let zero = renderer.render(&zero, size()).expect("zero");
    assert_eq!(bare.rgba, zero.rgba);
}

/// How many stars are lit left of column `width`, over black: each counts once, at its brightest
/// pixel.
fn lit_stars(image: &RenderedImage, width: u32) -> u32 {
    let luma = |x: u32, y: u32| {
        let p = pixel(image, x, y);
        u32::from(p[0]) + u32::from(p[1]) + u32::from(p[2])
    };
    let peak = |x: u32, y: u32| {
        let here = luma(x, y);
        here > 90 && (y - 1..=y + 1).all(|j| (x - 1..=x + 1).all(|i| luma(i, j) <= here))
    };
    (1..PX - 1)
        .map(|y| (1..width.min(PX - 1)).filter(|&x| peak(x, y)).count() as u32)
        .sum()
}

/// A turn by exactly sixteen pixels carries the stars sixteen pixels over: they belong to the
/// directions, not to the screen.
///
/// Mean absolute difference per channel byte over the shared 112 columns, on the RTX 3090:
/// 0.0044, with 14 lit stars.
#[test]
fn needs_gpu_stars_hold_still_under_rotation() {
    const BOUND: f64 = 0.02;
    const SHIFT: u32 = 16;
    let Some(renderer) = skip_or_renderer("stars_hold_still_under_rotation") else {
        return;
    };
    let fov = 4.0_f32;
    let frame = |yaw| {
        let mut scene = sky(BLACK, fov, yaw, 0.0);
        scene.stars = Some(stars(7));
        renderer.render(&scene, size()).expect("stars")
    };
    let before = frame(0.0);
    let after = frame((SHIFT as f32 * fov / PX as f32).to_radians());

    let (mut total, mut count) = (0u64, 0u64);
    for y in 0..PX {
        for x in 0..PX - SHIFT {
            let (was, is) = (pixel(&before, x + SHIFT, y), pixel(&after, x, y));
            for c in 0..3 {
                total += u64::from(was[c].abs_diff(is[c]));
                count += 1;
            }
        }
    }
    let lit = lit_stars(&before, PX - SHIFT);
    let mae = total as f64 / count as f64;
    eprintln!("rotation: mae {mae:.4}, {lit} lit stars");
    assert!(lit >= 5, "only {lit} lit stars");
    assert!(mae <= BOUND, "mae {mae} > {BOUND}");
}

/// The far field belongs to the directions: the same view from 500 m off, level or above, draws the
/// same stars and nebula to the byte. The view is narrow enough to resolve single stars.
#[test]
fn needs_gpu_stars_ignore_the_cameras_position() {
    let Some(renderer) = skip_or_renderer("stars_ignore_the_cameras_position") else {
        return;
    };
    let frame = |position: Vec3, nebula: Option<NebulaData>| {
        let mut scene = sky(BLACK, 4.0, 0.4, 0.3);
        // `moved_by` keeps the view's rotation bit for bit.
        scene.camera = scene.camera.moved_by(-position);
        scene.stars = Some(stars(7));
        scene.nebula = nebula;
        renderer.render(&scene, size()).expect("stars")
    };
    let lit = lit_stars(&frame(Vec3::ZERO, None), PX);
    assert!(lit >= 5, "only {lit} lit stars");
    let home = frame(Vec3::ZERO, Some(nebula(0.5))).rgba;
    for position in [Vec3::new(500.0, 0.0, 300.0), Vec3::new(0.0, 500.0, 0.0)] {
        let moved = frame(position, Some(nebula(0.5))).rgba;
        let differing = home.iter().zip(&moved).filter(|(a, b)| a != b).count();
        assert_eq!(
            differing, 0,
            "{differing} channel bytes differ at {position}"
        );
    }
}

/// A far plane in the millions leaves no far-plane `w` to divide the far field's ray by.
#[test]
fn needs_gpu_stars_draw_with_a_distant_far_plane() {
    let Some(renderer) = skip_or_renderer("stars_draw_with_a_distant_far_plane") else {
        return;
    };
    let frame = |far| {
        let mut scene = sky(BLACK, 4.0, 0.4, 0.3);
        scene.camera.projection = Mat4::perspective_rh(4.0_f32.to_radians(), 1.0, 0.1, far);
        scene.stars = Some(stars(7));
        renderer.render(&scene, size()).expect("stars")
    };
    let (near, distant) = (frame(1000.0), frame(3.0e6));
    assert!(lit_stars(&near, PX) >= 5);
    let worst = near
        .rgba
        .iter()
        .zip(&distant.rgba)
        .map(|(a, b)| a.abs_diff(*b))
        .max();
    assert!(worst <= Some(2), "worst channel difference {worst:?}");
}

/// The sun/moon disc is a body in front of the far field: no star and no nebula shows through its
/// solid part, on either sky draw.
#[test]
fn needs_gpu_the_disc_hides_the_far_field() {
    // The disc is 2 degrees across in a 4 degree view; its edge is soft over the outer twelfth.
    const SOLID_PX: f32 = 28.0;
    let Some(renderer) = skip_or_renderer("the_disc_hides_the_far_field") else {
        return;
    };
    let pitch = 0.3_f32;
    for mode in [CloudMode::Flat, CloudMode::Slab] {
        let mut disc = sky(BLACK, 4.0, 0.0, pitch);
        let toward = Vec3::new(0.0, pitch.sin(), -pitch.cos());
        disc.sun = Some(test_sun(-toward, Vec3::ONE, 0.005));
        if let Some(env) = &mut disc.environment {
            env.sun_disc_size = 2.0;
            // Dim, so light added behind it would show rather than clip.
            env.sun_disc_intensity = 0.25;
        }
        disc.clouds = Some(layer(0.0, mode));
        let mut starred = disc.clone();
        starred.stars = Some(stars(7));
        starred.nebula = Some(nebula(1.0));
        let disc = renderer.render(&disc, size()).expect("disc");
        let starred = renderer.render(&starred, size()).expect("starred");

        let (mut inside, mut outside) = (0, 0);
        for y in 0..PX {
            for x in 0..PX {
                let half = PX as f32 / 2.0;
                let r = (x as f32 + 0.5 - half).hypot(y as f32 + 0.5 - half);
                let differs = pixel(&disc, x, y) != pixel(&starred, x, y);
                inside += u32::from(differs && r < SOLID_PX);
                outside += u32::from(differs && r > 40.0);
            }
        }
        assert_eq!(inside, 0, "{mode:?}: pixels of the disc show the far field");
        assert!(
            outside > 1000,
            "{mode:?}: the far field is drawn: {outside}"
        );
    }
}

/// A star keeps its flux wherever it falls between pixels, so a slow turn does not make the field
/// shimmer.
///
/// Spread of the frame's summed radiance over eight turns of an eighth of a pixel, on the RTX 3090:
/// 0.0014.
#[test]
fn needs_gpu_star_flux_does_not_shimmer() {
    const BOUND: f64 = 0.02;
    let Some(renderer) = skip_or_renderer("star_flux_does_not_shimmer") else {
        return;
    };
    let fov = 20.0_f32;
    let step = (fov / PX as f32 / 8.0).to_radians();
    let sums: Vec<f64> = (0..8)
        .map(|i| {
            let mut scene = sky(BLACK, fov, i as f32 * step, 0.3);
            // A peak of 1 stays under the target's ceiling, so no flux is clipped away.
            scene.stars = Some(StarsData {
                brightness: 1.0,
                ..stars(7)
            });
            radiance(&renderer.render(&scene, size()).expect("stars"))
        })
        .collect();
    let low = sums.iter().copied().fold(f64::INFINITY, f64::min);
    let high = sums.iter().copied().fold(0.0, f64::max);
    let spread = (high - low) / high;
    eprintln!("flux: spread {spread:.5}, sums {sums:?}");
    assert!(low > 1.0, "the frame has stars: {sums:?}");
    assert!(spread <= BOUND, "spread {spread} > {BOUND}: {sums:?}");
}

#[test]
fn needs_gpu_seed_changes_the_field() {
    let Some(renderer) = skip_or_renderer("seed_changes_the_field") else {
        return;
    };
    let frame = |seed| {
        let mut scene = sky(BLACK, 20.0, 0.0, 0.3);
        scene.stars = Some(stars(seed));
        renderer.render(&scene, size()).expect("stars").rgba
    };
    let one = frame(1);
    assert_eq!(one, frame(1));
    assert_ne!(one, frame(2));
}

#[test]
fn needs_gpu_full_cloud_cover_hides_the_stars() {
    let Some(renderer) = skip_or_renderer("full_cloud_cover_hides_the_stars") else {
        return;
    };
    let mut overcast = sky(DUSK, 60.0, 0.0, 40.0_f32.to_radians());
    overcast.clouds = Some(layer(1.0, CloudMode::Flat));
    let mut starred = overcast.clone();
    starred.stars = Some(stars(7));
    starred.nebula = Some(nebula(0.8));
    let overcast = renderer.render(&overcast, size()).expect("overcast");
    let starred = renderer.render(&starred, size()).expect("starred");
    assert_eq!(overcast.rgba, starred.rgba);
}

/// The slab layer's sky draw composes the far field too.
#[test]
fn needs_gpu_slab_sky_draws_the_far_field() {
    let Some(renderer) = skip_or_renderer("slab_sky_draws_the_far_field") else {
        return;
    };
    let mut bare = sky(DUSK, 60.0, 0.0, 40.0_f32.to_radians());
    bare.clouds = Some(layer(0.0, CloudMode::Slab));
    let mut starred = bare.clone();
    starred.nebula = Some(nebula(0.8));
    let bare = renderer.render(&bare, size()).expect("bare");
    let starred = renderer.render(&starred, size()).expect("starred");
    assert!(radiance(&starred) > radiance(&bare) * 1.1);
}

#[test]
fn needs_gpu_nebula_follows_coverage() {
    let Some(renderer) = skip_or_renderer("nebula_follows_coverage") else {
        return;
    };
    let gradient = renderer
        .render(&sky(DUSK, 90.0, 0.0, 0.3), size())
        .expect("gradient");
    let at = |coverage| {
        let mut scene = sky(DUSK, 90.0, 0.0, 0.3);
        scene.nebula = Some(nebula(coverage));
        renderer.render(&scene, size()).expect("nebula")
    };
    assert_eq!(at(0.0).rgba, gradient.rgba);
    let sums = [0.0, 0.3, 0.6, 1.0].map(|c| radiance(&at(c)));
    assert!(sums.windows(2).all(|w| w[1] > w[0] * 1.02), "{sums:?}");
}

pub(super) fn layer(cover: f32, mode: CloudMode) -> CloudData {
    CloudData {
        offset: drift_offset([20.0, 5.0], [0.0; 2], 1, 200.0, 3.0, [0.0; 2]),
        inv_scale: 1.0 / 200.0,
        cover,
        softness: 0.05,
        altitude: 1000.0,
        color: [0.8, 0.0, 0.0],
        shadow: 1.0,
        mode,
    }
}
