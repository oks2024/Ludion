//! The per-cascade split of the sun's cascaded shadow pass: identical pixels, one timed entry and one
//! CPU record time per cascade, and only on a timed, split-armed frame.

use ludion_render_graph::SubPassTime;

use super::*;

const SIZE: (u32, u32) = (64, 64);
const CASCADES: [&str; 4] = [
    "shadow/cascade_0",
    "shadow/cascade_1",
    "shadow/cascade_2",
    "shadow/cascade_3",
];

fn fixture() -> RenderScene {
    sun_cascade_fixture(SIZE.0, SIZE.1, Vec3::new(0.0, 1.5, 0.0))
}

/// One streamed frame of `scene`: its image, its collected timing (when `timed`) and the ring's
/// sub-pass record times.
fn streamed_frame(
    renderer: &Renderer,
    scene: &RenderScene,
    timed: bool,
) -> (Vec<u8>, Option<FrameTiming>, Vec<SubPassTime>) {
    let size = FrameSize::native(SIZE.0, SIZE.1);
    let mut ring = renderer.new_stream_readback(size).expect("ring");
    ring.arm_segments();
    let mut timing = renderer.new_pass_timing_ring();
    let mut frames: Vec<(FrameIndex, RenderedImage)> = renderer
        .render_streamed(
            scene,
            size,
            &mut ring,
            FrameIndex(0),
            timed.then_some(&mut timing),
        )
        .expect("streamed frame")
        .into_iter()
        .collect();
    let sub_passes = ring.last_sub_passes().to_vec();
    let mut collected = None;
    // One completion releases the sample's resolve, a second its readback.
    for _ in 0..2 {
        renderer.wait_idle().expect("idle");
        while let Some(frame) = renderer.collect_streamed(&mut ring).expect("collect") {
            frames.push(frame);
        }
        if let Some((_, sample)) = renderer.collect_pass_timings(&mut timing) {
            collected = Some(sample);
        }
    }
    assert_eq!(frames.len(), 1, "the frame comes back once");
    let image = frames.pop().expect("one frame").1.rgba;
    (image, collected, sub_passes)
}

fn sub_pass_entries(timing: &FrameTiming) -> Vec<&str> {
    timing
        .passes
        .iter()
        .map(|p| p.name.as_str())
        .filter(|name| name.starts_with("shadow/"))
        .collect()
}

/// **Splitting draws the same pixels.** The four-cascade fixture rendered timed with the split armed
/// is byte-identical to the same frame unarmed and untimed.
#[test]
fn needs_gpu_split_sun_cascades_draw_identical_pixels() {
    let Some(renderer) = small_sun_renderer("split_sun_cascades_draw_identical_pixels") else {
        return;
    };
    let scene = fixture();
    let (plain, _, _) = streamed_frame(&renderer, &scene, false);
    renderer.set_split_sun_cascades(true);
    let (split, timing, _) = streamed_frame(&renderer, &scene, true);
    let timing = timing.expect("a timed frame files a sample");
    if renderer.new_pass_timing_ring().timestamps_supported() {
        assert_eq!(
            sub_pass_entries(&timing),
            CASCADES,
            "the frame really split"
        );
    }
    assert!(
        plain == split,
        "the split frame differs from the unsplit one"
    );
}

/// **A split frame reports each cascade after the graph's passes.** Each entry is timed and the
/// `shadow` entry is their hull; an unarmed timed frame lists no sub-pass entry.
#[test]
fn needs_gpu_split_sun_cascades_report_one_entry_per_cascade() {
    let Some(renderer) = small_sun_renderer("split_sun_cascades_report_one_entry_per_cascade")
    else {
        return;
    };
    if !renderer.new_pass_timing_ring().timestamps_supported() {
        eprintln!("SKIPPED: no TIMESTAMP_QUERY, so no pass splits");
        return;
    }
    let scene = fixture();
    let (_, unarmed, _) = streamed_frame(&renderer, &scene, true);
    let unarmed = unarmed.expect("a timed frame files a sample");
    assert!(
        sub_pass_entries(&unarmed).is_empty(),
        "unarmed frames do not split"
    );

    renderer.set_split_sun_cascades(true);
    let (_, timing, _) = streamed_frame(&renderer, &scene, true);
    let timing = timing.expect("a timed frame files a sample");
    let graph_passes = unarmed.passes.len();
    assert_eq!(timing.passes.len(), graph_passes + CASCADES.len());
    let tail: Vec<&str> = timing.passes[graph_passes..]
        .iter()
        .map(|p| p.name.as_str())
        .collect();
    assert_eq!(tail, CASCADES, "the cascades follow the graph's passes");
    let shadow = timing
        .passes
        .iter()
        .find(|p| p.name == "shadow")
        .and_then(|p| p.gpu_time_ms)
        .expect("the shadow pass is timed");
    for entry in &timing.passes[graph_passes..] {
        let ms = entry.gpu_time_ms.expect("every cascade is timed");
        assert!(
            ms <= shadow,
            "{} ({ms} ms) exceeds its parent's hull ({shadow} ms)",
            entry.name
        );
    }
}

/// **The anchored single-box sun never splits.** With no cascades the armed split leaves no entry.
#[test]
fn needs_gpu_anchored_sun_box_never_splits() {
    let Some(renderer) = small_sun_renderer("anchored_sun_box_never_splits") else {
        return;
    };
    let mut scene = fixture();
    scene.sun.as_mut().expect("a sun").cascades = None;
    renderer.set_split_sun_cascades(true);
    let (_, timing, sub_passes) = streamed_frame(&renderer, &scene, true);
    let timing = timing.expect("a timed frame files a sample");
    assert!(sub_pass_entries(&timing).is_empty());
    assert!(sub_passes.is_empty());
}

/// **A split frame records each cascade's CPU time.** With the segment trace armed the ring names
/// the four cascades on a split frame and nothing on an unarmed one.
#[test]
fn needs_gpu_split_sun_cascades_record_cpu_times() {
    let Some(renderer) = small_sun_renderer("split_sun_cascades_record_cpu_times") else {
        return;
    };
    let scene = fixture();
    let (_, _, unarmed) = streamed_frame(&renderer, &scene, true);
    assert!(unarmed.is_empty(), "an unarmed frame records no sub-pass");
    if !renderer.new_pass_timing_ring().timestamps_supported() {
        eprintln!("SKIPPED: no TIMESTAMP_QUERY, so no pass splits");
        return;
    }
    renderer.set_split_sun_cascades(true);
    let (_, _, split) = streamed_frame(&renderer, &scene, true);
    let names: Vec<&str> = split.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, CASCADES);
    assert!(split.iter().all(|s| s.record_ms >= 0.0));
}
