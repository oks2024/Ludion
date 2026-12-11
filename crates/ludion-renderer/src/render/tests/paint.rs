//! The painterly filter: absent at zero, deterministic, edge-preserving, faded by distance, and the
//! owner of the grain when it is the last output pass, at full and at reduced `paint_scale`.

use super::*;
use crate::graph::RenderScale;
use crate::scene::PostData;

const N: u32 = 128;
/// The filter radius the fixtures ask for, in pixels of an `N`-high frame.
const RADIUS: u32 = 4;

fn post(paint: f32) -> PostData {
    PostData {
        paint,
        paint_size: RADIUS as f32 / N as f32,
        dither: false,
        ..PostData::default()
    }
}

/// Boxes filling the pixel columns `columns` of the frame at distance `distance`: a 2x2-pixel checker
/// of `light` over `dark`, or flat `light` without `checker`.
fn panel(
    meshes: &mut Vec<MeshInstance>,
    distance: f32,
    columns: std::ops::Range<i32>,
    checker: bool,
) {
    let pixel = 2.0 * distance * 30.0_f32.to_radians().tan() / N as f32;
    let centre = |column: f32, row: f32, depth: f32| {
        Vec3::new(
            (column - N as f32 / 2.0) * pixel,
            (N as f32 / 2.0 - row) * pixel,
            -depth,
        )
    };
    let thin = distance * 1e-3;
    let width = (columns.end - columns.start) as f32;
    let flat = if checker { [0.1; 3] } else { [0.8; 3] };
    meshes.push(film_box(
        centre(
            columns.start as f32 + width / 2.0,
            N as f32 / 2.0,
            distance + 2.0 * thin,
        ),
        Vec3::new(width * pixel, N as f32 * pixel, thin),
        flat,
    ));
    if !checker {
        return;
    }
    for row in (0..N as i32).step_by(2) {
        for column in columns.clone().step_by(2) {
            if (row / 2 + column / 2) % 2 == 0 {
                meshes.push(film_box(
                    centre(column as f32 + 1.0, row as f32 + 1.0, distance),
                    Vec3::new(2.0 * pixel, 2.0 * pixel, thin),
                    [0.4; 3],
                ));
            }
        }
    }
}

fn scene_of(meshes: Vec<MeshInstance>) -> RenderScene {
    let mut scene = RenderScene::empty((N, N));
    scene.camera = origin_camera(N, N);
    scene.ambient = [0.0, 0.0, 0.0];
    scene.meshes = meshes.into();
    scene
}

/// A checker on the left half, a flat bright panel on the right.
fn split_scene() -> RenderScene {
    let mut meshes = Vec::new();
    panel(&mut meshes, 10.0, 0..N as i32 / 2, true);
    panel(&mut meshes, 10.0, N as i32 / 2..N as i32, false);
    scene_of(meshes)
}

/// Everything at `full` but the painterly stage's extent.
fn paint_at(renderer: &mut Renderer, paint_scale: f32) {
    renderer.set_quality(
        Quality::FULL,
        QualityParams {
            paint_scale,
            ..QualityParams::FULL
        },
    );
}

fn frame(renderer: &Renderer, scene: &mut RenderScene, post: PostData) -> RenderedImage {
    scene.post = Some(post);
    renderer
        .render(scene, FrameSize::native(N, N))
        .expect("render")
}

/// The mean and variance of the luma over a window.
fn stats(img: &RenderedImage, xs: std::ops::Range<u32>, ys: std::ops::Range<u32>) -> (f64, f64) {
    let values: Vec<f64> = ys
        .flat_map(|y| xs.clone().map(move |x| (x, y)))
        .map(|(x, y)| f64::from(luma(img, x, y)))
        .collect();
    let mean = values.iter().sum::<f64>() / values.len() as f64;
    let variance = values.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / values.len() as f64;
    (mean, variance)
}

#[test]
fn composite_keeps_the_film_only_when_no_pass_follows_it() {
    assert!(!later_pass_owns_film(false, false, false));
    for (paint, smaa, resample) in [
        (true, false, false),
        (false, true, false),
        (false, false, true),
        (true, true, true),
    ] {
        assert!(later_pass_owns_film(paint, smaa, resample));
    }
}

const FILTER_WGSL: &str = include_str!("../../shaders/paint_filter.wgsl");

/// The numbers of every `ctor(…)` literal of the `const` table `name`, in order.
fn wgsl_table(name: &str, ctor: &str) -> Vec<f64> {
    let (_, rest) = FILTER_WGSL
        .split_once(&format!("const {name}:"))
        .expect(name);
    let (body, _) = rest.split_once("\n);").expect(name);
    let (_, entries) = body.split_once("(\n").expect(name);
    entries
        .split(&format!("{ctor}("))
        .skip(1)
        .flat_map(|entry| entry.split_once(')').expect(name).0.split(','))
        .map(|number| number.trim().parse().expect(name))
        .collect()
}

fn wgsl_scalar(name: &str) -> f64 {
    let (_, rest) = FILTER_WGSL
        .split_once(&format!("const {name}: f32 = "))
        .expect(name);
    rest.split_once(';').expect(name).0.parse().expect(name)
}

#[test]
fn the_filters_tap_tables_are_the_sector_polynomial_at_the_ring_places() {
    let (zeta, eta) = (wgsl_scalar("PAINT_ZETA"), wgsl_scalar("PAINT_ETA"));
    let (mut places, mut weights) = (Vec::new(), Vec::new());
    for ring in 0..4 {
        let radius = ((f64::from(ring) + 0.5) / 4.0).sqrt();
        for spoke in 0..16 {
            let turned = f64::from(spoke) * 22.5 + f64::from(ring % 2) * 11.25;
            let (sin, cos) = turned.to_radians().sin_cos();
            let (x, y) = (radius * cos, radius * sin);
            places.extend([x, y]);

            let mut sector = [0.0_f64; 8];
            let (mut vx, mut vy) = (x, y);
            for turn in 0..2 {
                let xx = zeta - eta * vx * vx;
                let yy = zeta - eta * vy * vy;
                for (quarter, z) in [vy + xx, -vx + yy, -vy + xx, vx + yy].iter().enumerate() {
                    sector[turn + 2 * quarter] = z.max(0.0).powi(2);
                }
                (vx, vy) = (
                    (vx - vy) * std::f64::consts::FRAC_1_SQRT_2,
                    (vx + vy) * std::f64::consts::FRAC_1_SQRT_2,
                );
            }
            let falloff = (1.0 - 0.2 * (x * x + y * y)).powi(4);
            let total: f64 = sector.iter().sum();
            weights.extend(sector.map(|w| w * falloff / total));
        }
    }
    for (name, ctor, expected) in [
        ("PAINT_AT", "vec2<f32>", places),
        ("PAINT_TAPS", "vec4<f32>", weights),
    ] {
        let written = wgsl_table(name, ctor);
        assert_eq!(written.len(), expected.len(), "{name}");
        for (i, (w, e)) in written.iter().zip(&expected).enumerate() {
            assert!((w - e).abs() < 1e-8, "{name} number {i}: {w}, not {e}");
        }
    }
    for tap in 0..64 {
        let call = format!(
            "PAINT_AT[{tap}], PAINT_TAPS[{}], PAINT_TAPS[{}]);",
            2 * tap,
            2 * tap + 1
        );
        assert_eq!(FILTER_WGSL.matches(&call).count(), 1, "{call}");
    }
}

#[test]
fn needs_gpu_paint_at_zero_is_the_unpainted_frame() {
    let Some(renderer) = skip_or_renderer("paint_at_zero_is_the_unpainted_frame") else {
        return;
    };
    let mut scene = split_scene();
    let unauthored = frame(
        &renderer,
        &mut scene,
        PostData {
            dither: false,
            ..PostData::default()
        },
    );
    let zero = frame(
        &renderer,
        &mut scene,
        PostData {
            paint_near: 5.0,
            ..post(0.0)
        },
    );
    assert_eq!(unauthored.rgba, zero.rgba);
}

#[test]
fn needs_gpu_a_painted_frame_reproduces() {
    let Some(renderer) = skip_or_renderer("a_painted_frame_reproduces") else {
        return;
    };
    let mut scene = split_scene();
    let first = frame(&renderer, &mut scene, post(1.0));
    let second = frame(&renderer, &mut scene, post(1.0));
    assert_eq!(first.rgba, second.rgba);
}

#[test]
fn needs_gpu_paint_flattens_detail_and_keeps_the_edge() {
    let Some(renderer) = skip_or_renderer("paint_flattens_detail_and_keeps_the_edge") else {
        return;
    };
    let mut scene = split_scene();
    let plain = frame(&renderer, &mut scene, post(0.0));
    let painted = frame(&renderer, &mut scene, post(1.0));
    let split = N / 2;

    let (_, before) = stats(&plain, 16..48, 16..112);
    let (checker, after) = stats(&painted, 16..48, 16..112);
    assert!(before > 100.0, "the checker must have detail: {before}");
    assert!(after < before / 4.0, "variance {before} -> {after}");

    for y in 16..112 {
        for x in split + 2 * RADIUS..N - 2 * RADIUS {
            let drift = pixel_drift(&painted, &plain, x, y);
            assert!(drift <= 1, "flat pixel ({x}, {y}) moved {drift}");
        }
    }

    let (flat, _) = stats(&painted, split + 16..split + 32, 16..112);
    let (left, _) = stats(&painted, split - 3..split - 2, 16..112);
    let (right, _) = stats(&painted, split + 2..split + 3, 16..112);
    assert!(
        right - left > (flat - checker) * 0.5,
        "the split blurred: {left} | {right}, regions {checker} | {flat}"
    );
}

/// The tap count does not grow with the radius, so a large stroke spreads its taps apart: it must
/// still flatten the checker rather than alias it, and still stop at the edge.
#[test]
fn needs_gpu_a_large_stroke_flattens_and_keeps_the_edge() {
    let Some(renderer) = skip_or_renderer("a_large_stroke_flattens_and_keeps_the_edge") else {
        return;
    };
    const LARGE: u32 = 12;
    let large = |paint: f32| PostData {
        paint_size: LARGE as f32 / N as f32,
        ..post(paint)
    };
    let mut scene = split_scene();
    let plain = frame(&renderer, &mut scene, large(0.0));
    let painted = frame(&renderer, &mut scene, large(1.0));
    assert_eq!(painted.rgba, frame(&renderer, &mut scene, large(1.0)).rgba);
    let split = N / 2;

    let (_, before) = stats(&plain, 16..48, 16..112);
    let (checker, after) = stats(&painted, 16..48, 16..112);
    assert!(after < before / 4.0, "variance {before} -> {after}");

    // The ellipse reaches `2 * LARGE` along its major axis, so the flat reference sits past that.
    for y in 16..112 {
        for x in split + 2 * LARGE..N - 2 * LARGE {
            let drift = pixel_drift(&painted, &plain, x, y);
            assert!(drift <= 1, "flat pixel ({x}, {y}) moved {drift}");
        }
    }

    let (flat, _) = stats(&painted, split + 2 * LARGE..N - 2 * LARGE, 16..112);
    let (left, _) = stats(&painted, split - 3..split - 2, 16..112);
    let (right, _) = stats(&painted, split + 2..split + 3, 16..112);
    assert!(
        right - left > (flat - checker) * 0.5,
        "the split blurred: {left} | {right}, regions {checker} | {flat}"
    );
}

#[test]
fn needs_gpu_paint_near_spares_what_is_close() {
    let Some(mut renderer) = skip_or_renderer("paint_near_spares_what_is_close") else {
        return;
    };
    let mut meshes = Vec::new();
    panel(&mut meshes, 0.3, 0..N as i32 / 2, true);
    panel(&mut meshes, 40.0, N as i32 / 2..N as i32, true);
    let mut scene = scene_of(meshes);
    // The reduced path fades in `paint_blend`, at the full extent, so the near half is as crisp.
    for paint_scale in [1.0, 0.5] {
        paint_at(&mut renderer, paint_scale);
        let plain = frame(&renderer, &mut scene, post(0.0));
        let painted = frame(
            &renderer,
            &mut scene,
            PostData {
                paint_near: 30.0,
                ..post(1.0)
            },
        );
        let mut far_changed = 0;
        for y in 16..112 {
            for x in 16..48 {
                let drift = pixel_drift(&painted, &plain, x, y);
                assert!(
                    drift <= 1,
                    "{paint_scale}: near pixel ({x}, {y}) moved {drift}"
                );
                if pixel_drift(&painted, &plain, x + N / 2, y) > 4 {
                    far_changed += 1;
                }
            }
        }
        assert!(
            far_changed > 1000,
            "{paint_scale}: only {far_changed} far pixels changed"
        );
    }
}

#[test]
fn needs_gpu_paint_scale_one_is_the_full_extent_filter() {
    let Some(mut renderer) = skip_or_renderer("paint_scale_one_is_the_full_extent_filter") else {
        return;
    };
    let mut scene = split_scene();
    let default = frame(&renderer, &mut scene, post(1.0));
    paint_at(&mut renderer, 0.5);
    let half = frame(&renderer, &mut scene, post(1.0));
    assert_ne!(default.rgba, half.rgba, "the axis must reach the frame");
    paint_at(&mut renderer, 1.0);
    for _ in 0..2 {
        assert_eq!(frame(&renderer, &mut scene, post(1.0)).rgba, default.rgba);
    }
}

/// Looser bounds than the full-extent filter's: the reduced one has half the radius in texels to
/// flatten with, and its bilinear magnification spreads an edge by one reduced texel (two pixels).
#[test]
fn needs_gpu_half_extent_paint_reproduces_flattens_and_keeps_the_edge() {
    let Some(mut renderer) = skip_or_renderer("half_extent_paint_reproduces") else {
        return;
    };
    paint_at(&mut renderer, 0.5);
    let mut scene = split_scene();
    let plain = frame(&renderer, &mut scene, post(0.0));
    let painted = frame(&renderer, &mut scene, post(1.0));
    assert!(renderer.gpu.take_fault().is_none());
    assert_eq!(painted.rgba, frame(&renderer, &mut scene, post(1.0)).rgba);
    let split = N / 2;

    let (_, before) = stats(&plain, 16..48, 16..112);
    let (checker, after) = stats(&painted, 16..48, 16..112);
    assert!(after < before / 2.0, "variance {before} -> {after}");

    for y in 16..112 {
        for x in split + 2 * RADIUS + 2..N - 2 * RADIUS - 2 {
            let drift = pixel_drift(&painted, &plain, x, y);
            assert!(drift <= 1, "flat pixel ({x}, {y}) moved {drift}");
        }
    }

    let (flat, _) = stats(&painted, split + 16..split + 32, 16..112);
    let (left, _) = stats(&painted, split - 5..split - 4, 16..112);
    let (right, _) = stats(&painted, split + 4..split + 5, 16..112);
    assert!(
        right - left > (flat - checker) * 0.5,
        "the split blurred: {left} | {right}, regions {checker} | {flat}"
    );
}

/// The stroke follows the content, not the screen: after a camera pan of exactly one pixel the
/// painted frame is the painted frame of before, one pixel over. A screen-anchored pattern would
/// crawl under a moving camera.
#[test]
fn needs_gpu_a_one_pixel_pan_moves_the_strokes_with_the_picture() {
    let Some(renderer) = skip_or_renderer("a_one_pixel_pan_moves_the_strokes") else {
        return;
    };
    let mut meshes = Vec::new();
    panel(&mut meshes, 10.0, 0..N as i32, true);
    let mut scene = scene_of(meshes);
    let before = frame(&renderer, &mut scene, post(1.0));
    let pixel = 2.0 * 10.0 * 30.0_f32.to_radians().tan() / N as f32;
    scene.camera.position = Vec3::new(pixel, 0.0, 0.0);
    scene.camera.view = Mat4::from_translation(-scene.camera.position);
    let after = frame(&renderer, &mut scene, post(1.0));

    let (_, detail) = stats(&before, 16..112, 16..112);
    assert!(
        detail > 1.0,
        "the painted checker must not be flat: {detail}"
    );
    let mut moved = 0;
    for y in 16..112 {
        for x in 16..112 {
            let i = ((y * N + x) * 4) as usize;
            let drift = (0..3)
                .map(|c| after.rgba[i + c].abs_diff(before.rgba[i + 4 + c]))
                .max()
                .unwrap_or(0);
            if drift > 2 {
                moved += 1;
            }
        }
    }
    assert!(moved < 100, "{moved} of 9216 pixels did not follow the pan");
}

/// Painted and unpainted frames carry the same grain on a flat patch, wherever the last output pass
/// is: a grain applied twice would stand twice as far from the ungrained frame.
#[test]
fn needs_gpu_paint_applies_the_grain_once_in_every_tail() {
    let Some(mut renderer) = skip_or_renderer("paint_applies_the_grain_once_in_every_tail") else {
        return;
    };
    let scale = |factor: f32| FrameSize::scaled(N, N, RenderScale::new(factor).unwrap());
    let mut scene = split_scene();
    let tails = [
        ("native", AntiAliasing::Off, FrameSize::native(N, N)),
        ("smaa", AntiAliasing::Smaa, FrameSize::native(N, N)),
        ("resolve", AntiAliasing::Off, scale(2.0)),
        ("upscale", AntiAliasing::Off, scale(0.5)),
        ("smaa+resolve", AntiAliasing::Smaa, scale(2.0)),
    ];
    for (paint_scale, (tail, aa, size)) in [1.0, 0.5]
        .into_iter()
        .flat_map(|paint_scale| tails.map(|tail| (paint_scale, tail)))
    {
        paint_at(&mut renderer, paint_scale);
        renderer.set_anti_aliasing(aa);
        let mut render = |paint: f32, grain: f32| {
            scene.post = Some(PostData {
                grain,
                grain_size: 1.0 / N as f32,
                ..post(paint)
            });
            let image = renderer.render(&scene, size).expect("render");
            assert!(renderer.gpu.take_fault().is_none(), "{paint_scale} {tail}");
            image
        };
        let unpainted = render(0.0, 0.05);
        let painted = render(1.0, 0.05);
        let ungrained = render(1.0, 0.0);
        let mut grained = 0;
        for y in 16..112 {
            for x in 96..112 {
                let drift = pixel_drift(&painted, &unpainted, x, y);
                assert!(
                    drift <= 1,
                    "{paint_scale} {tail} ({x}, {y}) is {drift} steps off"
                );
                if pixel_drift(&painted, &ungrained, x, y) > 1 {
                    grained += 1;
                }
            }
        }
        assert!(
            grained > 0,
            "{paint_scale} {tail}: the grain must reach the frame"
        );
    }
}
