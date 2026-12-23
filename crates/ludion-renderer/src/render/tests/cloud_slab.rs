//! The marched clouds: the slab `Clouds.mode: slab` draws, and the volume behind its dev switch.

use super::*;
use crate::cloud_slab::{CloudMarchKind, SlabMarch};
use crate::clouds::{CloudData, CloudMode};

const PX: u32 = 128;

fn clouds(cover: f32, mode: CloudMode) -> CloudData {
    CloudData {
        offset: [0.0; 2],
        inv_scale: 1.0 / 200.0,
        cover,
        softness: 0.2,
        altitude: 1000.0,
        color: [0.2, 0.2, 0.22],
        shadow: 1.0,
        mode,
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

/// A slab layer at this cover.
fn layer(cover: f32) -> Option<CloudData> {
    Some(clouds(cover, CloudMode::Slab))
}

/// A flat frame bakes nothing; the first slab frame bakes its textures, and no atmosphere tables under
/// the gradient sky.
#[test]
fn needs_gpu_slab_mode_bakes_on_demand() {
    let Some(renderer) = skip_or_renderer("slab_mode_bakes_on_demand") else {
        return;
    };
    let size = FrameSize::native(PX, PX);
    let look = Vec3::new(0.0, 0.4, -1.0);
    for flat in [None, Some(clouds(0.5, CloudMode::Flat))] {
        renderer
            .render(&sky(look, Vec3::Y, flat), size)
            .expect("flat");
        assert!(
            renderer.cloud_march.get().is_none(),
            "a flat frame bakes nothing"
        );
        assert!(renderer.atmosphere.get().is_none());
    }
    renderer
        .render(&sky(look, Vec3::Y, layer(0.5)), size)
        .expect("slab");
    assert!(renderer.cloud_march.get().is_some(), "the slab frame bakes");
    assert!(renderer.atmosphere.get().is_none(), "no atmosphere tables");
}

/// A lit scene under a sky: ground, a block, a sprite, fog and shafts, every term a layer could reach.
fn lit_scene(layer: Option<CloudData>, ortho: bool) -> RenderScene {
    let mut scene = sky(Vec3::new(0.0, 0.35, -1.0), Vec3::Y, layer);
    let position = Vec3::new(0.0, 3.0, 12.0);
    scene.camera = crate::scene::RenderCamera {
        view: Mat4::look_at_rh(position, position + Vec3::new(0.0, 0.35, -1.0), Vec3::Y),
        position,
        ..origin_camera(PX, PX)
    };
    if ortho {
        scene.camera.projection = Mat4::orthographic_rh(-8.0, 8.0, -8.0, 8.0, 0.1, 1000.0);
    }
    scene.sun = Some(test_sun(Vec3::new(0.2, -0.6, 0.8), Vec3::ONE, 0.002));
    scene.meshes = vec![
        ground(40.0),
        cube(Vec3::new(0.0, 1.0, 0.0), Vec3::splat(2.0), [0.5; 4]),
    ]
    .into();
    scene.sprites = vec![sized_sprite(
        Vec3::new(3.0, 2.0, 3.0),
        2.0,
        [1.0, 0.5, 0.2, 1.0],
        false,
    )];
    scene.post = Some(PostData {
        shafts: 8.0,
        fog_density: 0.05,
        ..exact_post()
    });
    scene
}

/// `cover: 0` marches to nothing: the frame is the one with no layer, byte for byte.
#[test]
fn needs_gpu_zero_cover_slab_leaves_a_lit_scene_alone() {
    let Some(renderer) = skip_or_renderer("zero_cover_slab_leaves_a_lit_scene_alone") else {
        return;
    };
    for ortho in [false, true] {
        let frame = |layer| {
            renderer
                .render(&lit_scene(layer, ortho), FrameSize::native(PX, PX))
                .expect("frame")
                .rgba
        };
        assert_eq!(frame(None), frame(layer(0.0)), "ortho {ortho}");
        assert_ne!(
            frame(None),
            frame(layer(0.8)),
            "ortho {ortho}: the layer reaches this frame"
        );
    }
}

/// The slab stands on the altitude, so a camera under it, near or far, sees it and one at or above sees
/// nothing, as with the flat layer.
#[test]
fn needs_gpu_slab_is_seen_from_just_under_its_base() {
    let Some(renderer) = skip_or_renderer("slab_is_seen_from_just_under_its_base") else {
        return;
    };
    let size = FrameSize::native(PX, PX);
    let frame = |height: f32, cover: f32| {
        let mut scene = sky(Vec3::Y, Vec3::Z, layer(cover));
        scene.camera.position = Vec3::new(0.0, height, 0.0);
        scene.camera.view = Mat4::look_at_rh(
            scene.camera.position,
            scene.camera.position + Vec3::Y,
            Vec3::Z,
        );
        renderer.render(&scene, size).expect("frame").rgba
    };
    let altitude = 1000.0;
    for height in [altitude - 0.4 * 200.0, altitude - 1.0] {
        assert_ne!(frame(height, 1.0), frame(height, 0.0), "from {height}");
    }
    assert_eq!(frame(altitude, 1.0), frame(altitude, 0.0), "from the base");
    assert_eq!(
        frame(altitude + 50.0, 1.0),
        frame(altitude + 50.0, 0.0),
        "from above"
    );
    // At or above the altitude the slab is not marched, so the frame is the flat layer's.
    let as_mode = |height: f32, mode: CloudMode| {
        let mut scene = sky(Vec3::Y, Vec3::Z, Some(clouds(1.0, mode)));
        scene.camera.position = Vec3::new(0.0, height, 0.0);
        scene.camera.view = Mat4::look_at_rh(
            scene.camera.position,
            scene.camera.position + Vec3::Y,
            Vec3::Z,
        );
        renderer.render(&scene, size).expect("frame").rgba
    };
    for height in [altitude, altitude + 50.0] {
        assert_eq!(
            as_mode(height, CloudMode::Slab),
            as_mode(height, CloudMode::Flat),
            "slab against flat from {height}"
        );
    }
}

/// An orthographic camera sees the sky along one direction, so the slab is one colour; a sprite still
/// draws over it.
#[test]
fn needs_gpu_ortho_slab_is_one_colour_under_a_sprite() {
    let Some(renderer) = skip_or_renderer("ortho_slab_is_one_colour_under_a_sprite") else {
        return;
    };
    let look = Vec3::new(0.0, 0.5, -1.0).normalize();
    let mut scene = sky(look, Vec3::Y, layer(0.54));
    scene.camera.projection = Mat4::orthographic_rh(-8.0, 8.0, -8.0, 8.0, 0.1, 1000.0);
    let bare = renderer
        .render(&scene, FrameSize::native(PX, PX))
        .expect("bare");
    let corner = pixel(&bare, 2, 2);
    for (x, y) in [(PX - 3, 2), (2, PX - 3), (PX - 3, PX - 3), (PX / 2, PX / 2)] {
        assert_eq!(pixel(&bare, x, y), corner, "a different colour at {x},{y}");
    }
    scene.sprites = vec![sized_sprite(look * 20.0, 6.0, [1.0, 0.0, 0.0, 1.0], false)];
    let over = renderer
        .render(&scene, FrameSize::native(PX, PX))
        .expect("over");
    assert_ne!(
        pixel(&over, PX / 2, PX / 2),
        corner,
        "the sprite draws over the sky"
    );
    assert_eq!(pixel(&over, 2, 2), corner);
}

/// Easing the weather moves no frame by much more than its neighbours do: the cover cut and the cover
/// threshold have no step in them.
#[test]
fn needs_gpu_cover_eases_without_a_jump() {
    let Some(renderer) = skip_or_renderer("cover_eases_without_a_jump") else {
        return;
    };
    let size = FrameSize::native(PX, PX);
    let up = 12.0_f32.to_radians();
    let frame = |cover: f32| {
        let mut scene = sky(Vec3::new(0.0, up.sin(), -up.cos()), Vec3::Y, layer(cover));
        scene.camera.projection = Mat4::perspective_rh(10.0_f32.to_radians(), 1.0, 0.1, 1000.0);
        renderer.render(&scene, size).expect("frame").rgba
    };
    let distance = |a: &[u8], b: &[u8]| {
        a.iter()
            .zip(b)
            .map(|(a, b)| f64::from(a.abs_diff(*b)))
            .sum::<f64>()
            / a.len() as f64
    };
    for from in [0.22_f32, 0.82] {
        let frames: Vec<_> = (0..=12).map(|i| frame(from + 0.005 * i as f32)).collect();
        let mut steps: Vec<f64> = frames.windows(2).map(|w| distance(&w[0], &w[1])).collect();
        let worst = steps.iter().copied().fold(0.0, f64::max);
        steps.sort_by(f64::total_cmp);
        let median = steps[steps.len() / 2];
        println!("cover {from}: median step {median}, worst {worst}");
        assert!(
            worst <= 2.0 * median + 0.05,
            "cover {from}: a step of {worst} against a median {median}"
        );
    }
}

/// The share of the sky behind the layer that gets through it (1 clear, 0 closed) at each pixel of a
/// frame looking at a bright sun disc: the frame with the disc minus the frame without it, over the same
/// difference with no layer. The disc is not a light (the sun's colour is zero) and the ambient the
/// layer takes from the sky does not read the disc, so the clouds' own radiance cancels out, whatever
/// it is, and only the background they hide is left.
fn transmittance(renderer: &Renderer, data: CloudData, position: Vec3, elevation: f32) -> Vec<f64> {
    let look = Vec3::new(0.0, elevation.sin(), -elevation.cos());
    let frame = |data: Option<CloudData>, disc: bool| {
        let mut scene = sky(look, Vec3::Y, data);
        scene.camera.position = position;
        scene.camera.view = Mat4::look_at_rh(position, position + look, Vec3::Y);
        scene.camera.projection = Mat4::perspective_rh(5.0_f32.to_radians(), 1.0, 0.1, 1000.0);
        scene.sun = Some(test_sun(-look, Vec3::ZERO, 0.005));
        let environment = scene.environment.as_mut().expect("environment");
        environment.sun_disc_size = if disc { 20.0 } else { 0.001 };
        environment.sun_disc_intensity = 0.5;
        renderer
            .render(&scene, FrameSize::native(PX, PX))
            .expect("frame")
    };
    let channel = |image: &RenderedImage| -> Vec<f64> {
        image
            .rgba
            .chunks(4)
            .map(|p| linear_from_srgb8(p[1]))
            .collect()
    };
    let (bare_on, bare_off) = (channel(&frame(None, true)), channel(&frame(None, false)));
    let (on, off) = (
        channel(&frame(Some(data), true)),
        channel(&frame(Some(data), false)),
    );
    (0..on.len())
        .map(|i| ((on[i] - off[i]) / (bare_on[i] - bare_off[i])).clamp(0.0, 1.0))
        .collect()
}

/// The sky the slab leaves clear at a low angle stays near the flat layer's: a ray there crosses many
/// scales of cloud sideways and, uncut, would close every gap. Masses of 200 m at 1000 m, a narrow camera
/// 12 degrees up, ten offsets; a pixel is clear where under 0.3 of the sky is hidden.
///
/// The share is measured against a sun disc behind the layer (see [`transmittance`]), since the clouds'
/// own brightness at cover 0.54 is mostly the sky's and cannot stand for their opacity. On the
/// RTX 3090: 0.22 clear with the cut, 0.04 without it.
#[test]
fn needs_gpu_slab_keeps_gaps_at_a_low_angle() {
    const FLOOR: f64 = 0.1;
    let Some(renderer) = skip_or_renderer("slab_keeps_gaps_at_a_low_angle") else {
        return;
    };
    let data = CloudData {
        softness: 0.2,
        ..clouds(0.54, CloudMode::Slab)
    };
    let (mut clear, mut total) = (0usize, 0usize);
    for i in 0..10 {
        let share = transmittance(
            &renderer,
            data,
            Vec3::new(437.0 * i as f32, 0.0, 191.0 * i as f32),
            12.0_f32.to_radians(),
        );
        clear += share.iter().filter(|&&t| t > 0.7).count();
        total += share.len();
    }
    let clear = clear as f64 / total as f64;
    println!("slab clear share at 12 degrees: {clear}");
    assert!(
        clear > FLOOR,
        "the slab closed the sky at a low angle: {clear} clear"
    );
}

/// A sunless overcast seen from below is the layer's `color`, as the flat layer draws it: the slab's
/// shaded side takes `color` as the cover closes.
#[test]
fn needs_gpu_slab_overcast_matches_the_flat_layer() {
    let Some(renderer) = skip_or_renderer("slab_overcast_matches_the_flat_layer") else {
        return;
    };
    let zenith = |mode| {
        let mut scene = sky(Vec3::Y, Vec3::Z, Some(clouds(1.0, mode)));
        scene.sun = None;
        scene.post = Some(PostData {
            exposure: 0.5,
            ..exact_post()
        });
        let image = renderer
            .render(&scene, FrameSize::native(PX, PX))
            .expect("frame");
        linear_from_srgb8(pixel(&image, PX / 2, PX / 2)[1])
    };
    let (flat, slab) = (zenith(CloudMode::Flat), zenith(CloudMode::Slab));
    println!("sunless overcast at the zenith: flat {flat}, slab {slab}");
    assert!(
        (slab - flat).abs() <= 0.1 * flat,
        "the slab's overcast is {slab} against the flat layer's {flat}"
    );
}

/// No cover marches to exactly the background; full cover is a grey ceiling.
///
/// The frame is 8-bit, so a NaN cannot be read back as one; the composite writes it as black, which
/// the lower bound on the overcast pixel catches.
#[test]
fn needs_gpu_marched_clouds_clear_is_the_background_and_overcast_is_grey() {
    let Some(mut renderer) = skip_or_renderer("marched_clouds_clear_is_the_background") else {
        return;
    };
    for atmosphere in [false, true] {
        // The slab through the layer's mode, the volume through the switch over a flat layer.
        renderer.set_cloud_volume(None);
        check_clear_and_overcast(&renderer, CloudMode::Slab, "slab", atmosphere);
        renderer.set_cloud_volume(Some(SlabMarch::default_for(CloudMarchKind::Volume)));
        check_clear_and_overcast(&renderer, CloudMode::Flat, "volume", atmosphere);
    }
}

fn check_clear_and_overcast(renderer: &Renderer, mode: CloudMode, kind: &str, atmosphere: bool) {
    let size = FrameSize::native(PX, PX);
    let layer = |cover| Some(clouds(cover, mode));
    let sky = |look, up, clouds| {
        let mut scene = sky(look, up, clouds);
        if atmosphere {
            scene.sky = crate::scene::SkyMode::Atmosphere { sun: Vec3::ONE };
        }
        scene
    };
    // Low enough to take in the horizon band as well as the marched sky.
    let look = Vec3::new(0.0, 0.4, -1.0);
    let none = renderer
        .render(&sky(look, Vec3::Y, None), size)
        .expect("none");
    let clear = renderer
        .render(&sky(look, Vec3::Y, layer(0.0)), size)
        .expect("clear");
    assert!(clear.rgba == none.rgba, "{kind}, atmosphere {atmosphere}");

    let overcast = renderer
        .render(&sky(Vec3::Y, Vec3::Z, layer(1.0)), size)
        .expect("overcast");
    let zenith = pixel(&overcast, PX / 2, PX / 2);
    let [r, g, b, _] = zenith.map(i32::from);
    let (low, high) = (r.min(g).min(b), r.max(g).max(b));
    assert!(
        low > 10 && high < 250,
        "{kind}, atmosphere {atmosphere}: {zenith:?}"
    );
    assert!(
        high - low < 40,
        "{kind}, atmosphere {atmosphere}: {zenith:?}"
    );
    // Looking at the sun: the overcast hides it, and its own ceiling is darker than the disc.
    let toward_sun = Vec3::new(0.0, 1.0, -0.7);
    let at_sun = |cover| {
        let mut scene = sky(toward_sun, Vec3::Z, layer(cover));
        let environment = scene.environment.as_mut().expect("environment");
        environment.sun_disc_size = 5.0;
        environment.sun_disc_intensity = 8.0;
        let image = renderer.render(&scene, size).expect("at the sun");
        let [r, g, b, _] = pixel(&image, PX / 2, PX / 2).map(u32::from);
        r + g + b
    };
    let (open, hidden) = (at_sun(0.0), at_sun(1.0));
    assert!(
        hidden < open,
        "{kind}, atmosphere {atmosphere}: {hidden} under cloud, {open} clear"
    );
}

/// The slab marched in its own pass at `cloud_scale` of the render extent, with `steps` view steps.
fn tier(renderer: &mut Renderer, cloud_scale: f32, steps: u32) {
    renderer.set_quality(
        Quality::FULL,
        QualityParams {
            cloud_scale,
            cloud_steps: steps,
            ..QualityParams::FULL
        },
    );
}

fn slab_off(renderer: &mut Renderer, quality: Quality, params: QualityParams) {
    renderer.set_quality(
        Quality {
            cloud_slab: false,
            ..quality
        },
        params,
    );
}

fn lit(renderer: &Renderer, layer: Option<CloudData>) -> Vec<u8> {
    renderer
        .render(&lit_scene(layer, false), FrameSize::native(PX, PX))
        .expect("frame")
        .rgba
}

/// A machine with `cloud_slab` off draws a slab layer as the flat one, byte for byte, and builds none
/// of the march's textures, also when it was switched off before its first slab frame; switching it on
/// builds them then. Neither way builds the atmosphere's tables, which only the atmosphere sky reads.
#[test]
fn needs_gpu_slab_off_draws_the_flat_layer_and_builds_nothing() {
    let Some(mut renderer) = skip_or_renderer("slab_off_draws_the_flat_layer") else {
        return;
    };
    for (quality, params) in [
        (Quality::FULL, QualityParams::FULL),
        (Quality::LOW, QualityParams::LOW),
    ] {
        slab_off(&mut renderer, quality, params);
        let flat = lit(&renderer, Some(clouds(0.6, CloudMode::Flat)));
        let slab = lit(&renderer, layer(0.6));
        assert!(
            slab == flat,
            "a slab layer under cloud_slab off is the flat layer"
        );
        assert!(renderer.cloud_march.get().is_none(), "no slab bake");
        assert!(renderer.atmosphere.get().is_none(), "no atmosphere tables");
    }

    // A fresh renderer switched from full to low before its first slab frame.
    let Some(mut fresh) = skip_or_renderer("slab_off_before_the_first_frame") else {
        return;
    };
    fresh.set_quality(Quality::FULL, QualityParams::FULL);
    fresh.set_quality(Quality::LOW, QualityParams::LOW);
    let low_slab = lit(&fresh, layer(0.6));
    let low_flat = lit(&fresh, Some(clouds(0.6, CloudMode::Flat)));
    assert!(low_slab == low_flat);
    assert!(fresh.cloud_march.get().is_none() && fresh.atmosphere.get().is_none());

    fresh.set_quality(Quality::FULL, QualityParams::FULL);
    lit(&fresh, layer(0.6));
    assert!(
        fresh.cloud_march.get().is_some(),
        "switching on builds the slab"
    );
}

/// A layer with no cover is the frame with no layer, byte for byte.
#[test]
fn needs_gpu_half_resolution_zero_cover_leaves_the_frame_alone() {
    let Some(mut renderer) = skip_or_renderer("half_resolution_zero_cover") else {
        return;
    };
    tier(&mut renderer, 0.5, 64);
    for ortho in [false, true] {
        let frame = |layer| {
            renderer
                .render(&lit_scene(layer, ortho), FrameSize::native(PX, PX))
                .expect("frame")
                .rgba
        };
        assert!(frame(None) == frame(layer(0.0)), "ortho {ortho}");
        assert!(
            frame(None) != frame(layer(0.8)),
            "ortho {ortho}: the layer reaches the frame"
        );
    }
}

/// A thin column and rails against the sky, with the exact post: the geometry's pixels, and the frame's.
fn thin(layer: Option<CloudData>) -> RenderScene {
    let mut scene = sky(Vec3::new(0.0, 0.5, -1.0), Vec3::Y, layer);
    scene.camera.position = Vec3::new(0.0, 2.0, 0.0);
    scene.camera.view = Mat4::look_at_rh(
        scene.camera.position,
        scene.camera.position + Vec3::new(0.0, 0.5, -1.0),
        Vec3::Y,
    );
    scene.meshes = (0..7)
        .map(|i| {
            cube(
                Vec3::new(-6.0 + 2.0 * i as f32, 8.0, -20.0),
                Vec3::new(0.05 + 0.12 * (i % 3) as f32, 14.0, 0.05),
                [0.5; 4],
            )
        })
        .collect::<Vec<_>>()
        .into();
    scene
}

/// The pixels a thin geometry covers.
fn covered(renderer: &Renderer) -> Vec<bool> {
    let size = FrameSize::native(PX, PX);
    let with = renderer.render(&thin(None), size).expect("with").rgba;
    let mut empty = thin(None);
    empty.meshes = Vec::new().into();
    let without = renderer.render(&empty, size).expect("without").rgba;
    with.chunks(4)
        .zip(without.chunks(4))
        .map(|(a, b)| a != b)
        .collect()
}

/// The march ignores geometry and the composite runs under the full-resolution
/// depth test, so every pixel the geometry covers is the pixel the full-resolution march draws.
#[test]
fn needs_gpu_half_resolution_leaves_covered_pixels_alone() {
    let Some(mut renderer) = skip_or_renderer("half_resolution_covered_pixels") else {
        return;
    };
    let mask = covered(&renderer);
    assert!(
        mask.iter().filter(|&&m| m).count() > 20,
        "the columns cover pixels"
    );
    let frame = |renderer: &Renderer| {
        renderer
            .render(&thin(layer(0.7)), FrameSize::native(PX, PX))
            .expect("frame")
            .rgba
    };
    tier(&mut renderer, 1.0, 64);
    let full = frame(&renderer);
    tier(&mut renderer, 0.5, 64);
    let half = frame(&renderer);
    assert!(
        half != full,
        "the sky differs, so the comparison means something"
    );
    for (i, covered) in mask.iter().enumerate() {
        if *covered {
            assert_eq!(half[4 * i..4 * i + 4], full[4 * i..4 * i + 4], "pixel {i}");
        }
    }
}

/// The march skips the texels geometry covers on every side; a frame without the skip has the same bytes.
#[test]
fn needs_gpu_the_covered_texel_skip_changes_no_byte() {
    let Some(mut renderer) = skip_or_renderer("covered_texel_skip") else {
        return;
    };
    let frame = |renderer: &Renderer| {
        renderer
            .render(&thin(layer(0.7)), FrameSize::native(PX, PX))
            .expect("frame")
            .rgba
    };
    for scale in [0.5, 0.75, 0.25] {
        tier(&mut renderer, scale, 64);
        renderer.cloud_skip = true;
        let skipped = frame(&renderer);
        renderer.cloud_skip = false;
        let marched = frame(&renderer);
        assert!(skipped == marched, "scale {scale}");
    }
}

/// An orthographic camera sees one direction, so half-resolution clouds are one colour too.
#[test]
fn needs_gpu_half_resolution_ortho_slab_is_one_colour() {
    let Some(mut renderer) = skip_or_renderer("half_resolution_ortho_slab") else {
        return;
    };
    tier(&mut renderer, 0.5, 64);
    let look = Vec3::new(0.0, 0.5, -1.0).normalize();
    let mut scene = sky(look, Vec3::Y, layer(0.54));
    scene.camera.projection = Mat4::orthographic_rh(-8.0, 8.0, -8.0, 8.0, 0.1, 1000.0);
    let image = renderer
        .render(&scene, FrameSize::native(PX, PX))
        .expect("frame");
    let corner = pixel(&image, 2, 2);
    for (x, y) in [(PX - 3, 2), (2, PX - 3), (PX - 3, PX - 3), (PX / 2, PX / 2)] {
        assert_eq!(pixel(&image, x, y), corner, "a different colour at {x},{y}");
    }
}

/// Rain and a reflection probe with the march at half the render extent: the sky draw reads the march
/// before the rain map, so the rain is what it is with no layer at all.
#[test]
fn needs_gpu_half_resolution_clouds_keep_the_rain_and_probe_inputs() {
    let Some(mut renderer) = skip_or_renderer("half_resolution_rain_and_probes") else {
        return;
    };
    tier(&mut renderer, 0.5, 64);
    let rainy = |layer| {
        let mut scene = lit_scene(layer, false);
        scene.rain = Some(super::rain::rain(1.0));
        scene.probes = vec![crate::ProbeData {
            entity: ludion_core::ids::EntityId::new(1, 0),
            position: Vec3::new(0.0, 4.0, 0.0),
            world_position: Vec3::new(0.0, 4.0, 0.0),
            rotation: ludion_core::math::glam::Quat::IDENTITY,
            volume: crate::ProbeVolume::Box {
                extent: Vec3::new(15.0, 5.0, 6.0),
            },
            blend: 0.0,
            priority: 0,
        }];
        renderer
            .render(&scene, FrameSize::native(PX, PX))
            .expect("a rain frame at half resolution")
            .rgba
    };
    let none = rainy(None);
    assert!(
        none == rainy(layer(0.0)),
        "the rain frame is the one with no layer"
    );
    assert!(none != lit(&renderer, None), "the rain is drawn");
    assert!(
        none != rainy(layer(0.8)),
        "the layer reaches the rain frame"
    );
}

/// A rain that draws nothing still schedules its map, which the sky draw has to step over to reach the
/// march.
#[test]
fn needs_gpu_slab_clouds_under_a_rain_that_draws_nothing() {
    let Some(renderer) = skip_or_renderer("slab_under_an_empty_rain") else {
        return;
    };
    let mut scene = lit_scene(layer(0.8), false);
    scene.rain = Some(crate::rain::RainData {
        per_tile: 0,
        splash_rate: 0.0,
        wetness: 0.0,
        ..super::rain::rain(1.0)
    });
    let empty = renderer
        .render(&scene, FrameSize::native(PX, PX))
        .expect("a slab frame under an empty rain")
        .rgba;
    let dry = lit(&renderer, layer(0.8));
    assert!(empty == dry, "an empty rain leaves the slab frame alone");
    assert!(dry != lit(&renderer, None), "the layer reaches the frame");
}

/// A secondary view smaller than the frame marches at its own extent: it is the image a frame of its
/// size draws through its camera, and the main frame is the one without the view.
#[test]
fn needs_gpu_slab_in_a_view_of_another_size() {
    const VIEW_PX: u32 = 64;
    let Some(mut renderer) = skip_or_renderer("slab_in_a_view_of_another_size") else {
        return;
    };
    tier(&mut renderer, 0.5, 64);
    let look = Vec3::new(0.0, 0.4, -1.0);
    let main = sky(look, Vec3::Y, layer(0.6));
    let camera = crate::scene::RenderCamera {
        view: Mat4::look_at_rh(Vec3::ZERO, Vec3::new(1.0, 0.6, 0.0), Vec3::Y),
        ..origin_camera(VIEW_PX, VIEW_PX)
    };
    let mut viewed = main.clone();
    viewed.views = vec![crate::scene::RenderViewData {
        name: "feed".into(),
        size: (VIEW_PX, VIEW_PX),
        camera,
        layers: u32::MAX,
        lights: u32::MAX,
        sun: true,
        background: None,
        unlit: false,
        fog: true,
        post: crate::scene::ViewPost::Scene,
        screen_effects: Vec::new(),
    }];

    let size = FrameSize::native(PX, PX);
    let alone = renderer.render(&main, size).expect("main").rgba;
    let with_view = renderer.render(&viewed, size).expect("viewed").rgba;
    assert!(with_view == alone, "the view leaves the main frame alone");

    let view = renderer.render_view(&viewed, 0).expect("view").rgba;
    let mut direct = main.clone();
    direct.camera = camera;
    let small = FrameSize::native(VIEW_PX, VIEW_PX);
    let framed = renderer.render(&direct, small).expect("direct").rgba;
    assert!(view == framed, "the view is its camera's frame");
    direct.clouds = None;
    let bare = renderer.render(&direct, small).expect("bare").rgba;
    assert!(view != bare, "the layer reaches the view");
}

/// Under `render_scale` the march follows the render extent: the layer lands where it does at native,
/// and no cover is still no layer.
#[test]
fn needs_gpu_slab_at_a_render_scale_below_one() {
    let Some(mut renderer) = skip_or_renderer("slab_at_a_render_scale_below_one") else {
        return;
    };
    tier(&mut renderer, 0.5, 64);
    let scaled = FrameSize {
        output: (PX, PX),
        render: (PX * 3 / 4, PX * 3 / 4),
    };
    let frame = |layer, size| {
        renderer
            .render(&sky(Vec3::new(0.0, 0.5, -1.0), Vec3::Y, layer), size)
            .expect("frame")
            .rgba
    };
    let distance = |a: &[u8], b: &[u8]| {
        a.iter()
            .zip(b)
            .map(|(a, b)| f64::from(a.abs_diff(*b)))
            .sum::<f64>()
            / a.len() as f64
    };
    let none = frame(None, scaled);
    assert!(frame(layer(0.0), scaled) == none, "no cover, no layer");
    let slab = frame(layer(0.54), scaled);
    let native = frame(layer(0.54), FrameSize::native(PX, PX));
    let (off_native, off_bare) = (distance(&slab, &native), distance(&slab, &none));
    println!("render scale 0.75: {off_native} off native, {off_bare} off no layer");
    assert!(
        off_native < 0.5 * off_bare,
        "{off_native} off native against {off_bare} off no layer"
    );
}

/// One renderer taken up through the slab's altitude and back draws what it drew before.
#[test]
fn needs_gpu_slab_comes_back_after_a_flight_above_it() {
    let Some(mut renderer) = skip_or_renderer("slab_comes_back_after_a_flight") else {
        return;
    };
    tier(&mut renderer, 0.5, 64);
    let frame = |height: f32| {
        let mut scene = sky(Vec3::Y, Vec3::Z, layer(0.7));
        let position = Vec3::new(0.0, height, 0.0);
        scene.camera.position = position;
        scene.camera.view = Mat4::look_at_rh(position, position + Vec3::Y, Vec3::Z);
        renderer
            .render(&scene, FrameSize::native(PX, PX))
            .expect("frame")
            .rgba
    };
    let below = frame(0.0);
    let above = frame(1050.0);
    assert!(above != below, "above the slab there is no cloud overhead");
    assert!(frame(0.0) == below, "back below, the first image");
}

/// The tier can change in play: the step counts reach the march, and the baked textures stay the same.
#[test]
fn needs_gpu_a_quality_change_in_play_changes_the_steps_without_a_rebake() {
    let Some(mut renderer) = skip_or_renderer("quality_change_in_play") else {
        return;
    };
    let size = FrameSize::native(PX, PX);
    let frame = |renderer: &Renderer| {
        renderer
            .render(&sky(Vec3::new(0.0, 0.4, -1.0), Vec3::Y, layer(0.6)), size)
            .expect("frame")
            .rgba
    };
    tier(&mut renderer, 1.0, 64);
    let before = frame(&renderer);
    let baked = renderer.cloud_march.get().expect("baked") as *const _;
    tier(&mut renderer, 1.0, 6);
    let coarse = frame(&renderer);
    assert!(coarse != before, "six steps draw another image");
    assert!(std::ptr::eq(
        renderer.cloud_march.get().expect("baked"),
        baked
    ));
    tier(&mut renderer, 1.0, 64);
    assert!(frame(&renderer) == before, "back to the first image");
}

/// The dev volume switch ignores the tier: the same bytes at every preset.
#[test]
fn needs_gpu_the_volume_switch_ignores_the_tier() {
    let Some(mut renderer) = skip_or_renderer("volume_switch_ignores_the_tier") else {
        return;
    };
    renderer.set_cloud_volume(Some(SlabMarch::default_for(CloudMarchKind::Volume)));
    let size = FrameSize::native(PX, PX);
    let frame = |renderer: &Renderer| {
        renderer
            .render(
                &sky(
                    Vec3::new(0.0, 0.4, -1.0),
                    Vec3::Y,
                    Some(clouds(0.6, CloudMode::Flat)),
                ),
                size,
            )
            .expect("frame")
            .rgba
    };
    let full = frame(&renderer);
    for (quality, params) in [
        (Quality::MEDIUM, QualityParams::MEDIUM),
        (Quality::LOW, QualityParams::LOW),
    ] {
        renderer.set_quality(quality, params);
        assert!(frame(&renderer) == full);
    }
}

/// The march at half the render extent is a function of the frame alone: neighbouring drift offsets differ
/// about as little as they do at the render extent, and distant ones differ far more.
#[test]
fn needs_gpu_half_resolution_clouds_drift_without_flicker() {
    let Some(mut renderer) = skip_or_renderer("half_resolution_drift") else {
        return;
    };
    let size = FrameSize::native(PX, PX);
    let at = |renderer: &Renderer, metres: f32| {
        let mut data = clouds(0.54, CloudMode::Slab);
        data.offset = [metres, 0.0];
        renderer
            .render(&sky(Vec3::new(0.0, 0.5, -1.0), Vec3::Y, Some(data)), size)
            .expect("frame")
            .rgba
    };
    let distance = |a: &[u8], b: &[u8]| {
        a.iter()
            .zip(b)
            .map(|(a, b)| f64::from(a.abs_diff(*b)))
            .sum::<f64>()
            / a.len() as f64
    };
    let steps = |renderer: &Renderer| {
        (
            distance(&at(renderer, 100.0), &at(renderer, 101.0)),
            distance(&at(renderer, 100.0), &at(renderer, 160.0)),
        )
    };
    // The reference is the march at scale 1.0, set here and not read from a preset.
    tier(&mut renderer, 1.0, 64);
    let (full_one, _) = steps(&renderer);
    tier(&mut renderer, 0.5, 64);
    let (half_one, half_far) = steps(&renderer);
    println!("one tick: full {full_one}, half {half_one}; sixty ticks: half {half_far}");
    assert!(
        half_one <= 1.5 * full_one + 0.05,
        "half {half_one} against full {full_one}"
    );
    assert!(
        half_far > 10.0 * half_one,
        "the clouds move: {half_far} against {half_one}"
    );
}

/// Half resolution at 64 steps stays close to the render extent at 256 steps on a sky frame.
#[test]
fn needs_gpu_half_resolution_is_close_to_the_render_extent_on_a_sky_frame() {
    let Some(mut renderer) = skip_or_renderer("half_resolution_is_close_to_the_render_extent")
    else {
        return;
    };
    let size = FrameSize::native(PX, PX);
    let frame = |renderer: &Renderer| {
        renderer
            .render(&sky(Vec3::new(0.0, 0.5, -1.0), Vec3::Y, layer(0.54)), size)
            .expect("frame")
            .rgba
    };
    // The reference is the march at scale 1.0, set here and not read from a preset.
    tier(&mut renderer, 1.0, 256);
    let full = frame(&renderer);
    tier(&mut renderer, 0.5, 64);
    let half = frame(&renderer);
    let mean = full
        .iter()
        .zip(&half)
        .map(|(a, b)| f64::from(a.abs_diff(*b)))
        .sum::<f64>()
        / full.len() as f64;
    println!("half against the render extent: mean absolute difference {mean}");
    // Measured 4.50 on this 128 px frame, where half resolution is 64 px across.
    assert!(
        mean < 6.0,
        "half resolution drifted from the render extent by {mean}"
    );
}
