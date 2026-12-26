//! The motion blur acceptance, held on the staged gallery scene at 320x180: the followed object
//! stays sharp while the background streaks, the wheel's ring blurs around a sharp hub, tick 0 has
//! none, and a tick renders the same bytes every time.
//!
//! Each test skips (printing why) when no adapter is available. Cuts are `tick_motion`'s.

use ludion_engine::Engine;
use ludion_protocol::Command;
use ludion_protocol::command::SimStepParams;

const SCENE: &str = include_str!("../../../examples/gallery/staged/motion-blur.yaml");
const SIZE: (u32, u32) = (320, 180);
const TICK: u64 = 60;
/// The wheel's centre in the frame at [`TICK`].
const HUB: (i32, i32) = (225, 80);

/// The scene's PNG after `ticks` from a fresh engine, or `None` (printing why) with no GPU.
fn png(scene: &str, ticks: u64) -> Option<Vec<u8>> {
    let mut engine = Engine::builder().build().expect("the game builds");
    engine.load_inline_scene(scene).expect("the scene loads");
    engine
        .execute(Command::SimStep(SimStepParams { ticks, hash: false }))
        .expect("the sim steps");
    match engine.render_png(SIZE.0, SIZE.1) {
        Ok(png) => Some(png),
        Err(e) if ludion_core::require_gpu::is_no_adapter(std::slice::from_ref(&e)) => {
            eprintln!("[motion-blur scene] SKIPPED: no GPU adapter available");
            None
        }
        Err(e) => panic!("render failed: {e:?}"),
    }
}

fn unblurred() -> String {
    let off = SCENE.replace("shutter: 0.5", "shutter: 0.0");
    assert_ne!(
        off, SCENE,
        "the scene authors the shutter this test turns off"
    );
    off
}

fn rgba(bytes: &[u8]) -> Vec<u8> {
    let mut reader = png::Decoder::new(std::io::Cursor::new(bytes))
        .read_info()
        .expect("a PNG");
    let mut pixels = vec![0; reader.output_buffer_size().expect("a bounded image")];
    reader.next_frame(&mut pixels).expect("a frame");
    assert_eq!(pixels.len(), (SIZE.0 * SIZE.1 * 4) as usize, "RGBA8");
    pixels
}

/// The largest channel difference of each pixel `keep` selects.
fn differences(a: &[u8], b: &[u8], keep: impl Fn(i32, i32) -> bool) -> Vec<u8> {
    let width = SIZE.0 as usize;
    a.chunks_exact(4)
        .zip(b.chunks_exact(4))
        .enumerate()
        .filter(|&(i, _)| keep((i % width) as i32, (i / width) as i32))
        .map(|(_, (a, b))| {
            a.iter()
                .zip(b)
                .map(|(a, b)| a.abs_diff(*b))
                .max()
                .unwrap_or(0)
        })
        .collect()
}

/// How many of `pixels` moved by more than rounding.
fn changed(pixels: &[u8]) -> usize {
    pixels.iter().filter(|&&d| d > 2).count()
}

#[test]
fn needs_gpu_the_followed_object_and_the_hub_stay_sharp_while_the_rest_blurs() {
    let (Some(on), Some(off)) = (png(SCENE, TICK), png(&unblurred(), TICK)) else {
        return;
    };
    let (on, off) = (rgba(&on), rgba(&off));

    let followed = differences(&on, &off, |x, y| {
        (75..110).contains(&x) && (78..100).contains(&y)
    });
    assert_eq!(
        followed.iter().max(),
        Some(&0),
        "the followed object's interior"
    );

    let background = differences(&on, &off, |x, y| x < 140 && y < 60);
    assert!(
        changed(&background) > 500,
        "background: {}",
        changed(&background)
    );

    let from_hub = |x: i32, y: i32| (x - HUB.0).pow(2) + (y - HUB.1).pow(2);
    let hub = differences(&on, &off, |x, y| from_hub(x, y) <= 4);
    assert!(hub.iter().max() <= Some(&1), "hub: {hub:?}");
    let ring = differences(&on, &off, |x, y| {
        (33 * 33..=41 * 41).contains(&from_hub(x, y))
    });
    assert!(changed(&ring) > 300, "ring: {}", changed(&ring));
}

/// Settings a presentation system may write blur the frame as a sim entity's do.
#[test]
fn needs_gpu_blur_authored_on_a_presentation_entity_is_the_sim_entitys() {
    let presented = |scene: &str| {
        let moved = scene.replace(
            "  - name: look\n",
            "  - name: look\n    presentation: true\n",
        );
        assert_ne!(moved, scene, "the scene names its look entity");
        moved
    };
    let (Some(on), Some(off)) = (
        png(&presented(SCENE), TICK),
        png(&presented(&unblurred()), TICK),
    ) else {
        return;
    };
    assert!(on != off, "the shutter changes nothing");
    assert!(
        Some(on) == png(SCENE, TICK),
        "the sim entity's blur differs"
    );
}

#[test]
fn needs_gpu_tick_zero_has_no_blur() {
    let (Some(on), Some(off)) = (png(SCENE, 0), png(&unblurred(), 0)) else {
        return;
    };
    assert!(on == off, "tick 0 differs from the shutter-0 render");
}

#[test]
fn needs_gpu_a_tick_renders_the_same_bytes_from_two_engines() {
    let (Some(first), Some(second)) = (png(SCENE, TICK), png(SCENE, TICK)) else {
        return;
    };
    assert!(first == second, "the two renders differ");
}
