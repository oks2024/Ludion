//! `Engine::render_rgba` is `render_png` without the encoder, and `PngCompression::Fast` changes the
//! file's bytes, never its pixels. The GPU test skips (printing why) with no adapter.

use ludion_engine::{Engine, PngCompression, RenderedImage};

const SCENE: &str = "format: 1\nentities:\n  - components:\n      Transform:\n        \
    translation:\n          - 0.0\n          - 0.0\n          - 4.0\n      Camera: {}\n  \
    - components:\n      Transform: {}\n      Mesh:\n        shape: sphere\n";

fn decoded(png: &[u8]) -> (u32, u32, Vec<u8>) {
    ludion_assets::decode_png(png, "frame.png").expect("a PNG")
}

#[test]
fn needs_gpu_render_rgba_holds_the_pixels_render_png_encodes() {
    let mut engine = Engine::builder().build().expect("the game builds");
    engine.load_inline_scene(SCENE).expect("the scene loads");
    let image = match engine.render_rgba(160, 90) {
        Ok(image) => image,
        Err(e) if ludion_core::require_gpu::is_no_adapter(std::slice::from_ref(&e)) => {
            eprintln!("[render_rgba] SKIPPED: no GPU adapter available");
            return;
        }
        Err(e) => panic!("render failed: {e:?}"),
    };
    assert_eq!((image.width, image.height), (160, 90));
    assert_eq!(image.rgba.len(), 160 * 90 * 4);
    let first = &image.rgba[..4];
    assert!(
        image.rgba.chunks_exact(4).any(|pixel| pixel != first),
        "the scene draws something"
    );
    assert_eq!(
        image.encode_png().unwrap(),
        engine.render_png(160, 90).unwrap()
    );

    let fast = image.encode_png_with(PngCompression::Fast).unwrap();
    assert_eq!(decoded(&fast), (160, 90, image.rgba));
}

/// A 1080p frame with flat areas, gradients and fine noise.
fn frame() -> RenderedImage {
    let (width, height) = (1920u32, 1080u32);
    let mut seed = 1u32;
    let rgba = (0..height)
        .flat_map(|y| (0..width).map(move |x| (x, y)))
        .flat_map(|(x, y)| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = if y > height / 2 {
                (seed >> 29) as u8
            } else {
                0
            };
            [(x / 8) as u8, (y / 5) as u8 + noise, 90 + noise, 255]
        })
        .collect();
    RenderedImage {
        width,
        height,
        rgba,
    }
}

#[test]
fn fast_compression_is_deterministic_and_lossless() {
    let image = frame();
    let fast = image.encode_png_with(PngCompression::Fast).unwrap();
    assert_eq!(fast, image.encode_png_with(PngCompression::Fast).unwrap());
    assert_eq!(
        image.encode_png().unwrap(),
        image.encode_png_with(PngCompression::Balanced).unwrap(),
        "the default is unchanged"
    );
    assert_eq!(decoded(&fast), (image.width, image.height, image.rgba));
}
