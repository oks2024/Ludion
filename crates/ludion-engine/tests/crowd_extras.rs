//! Extra costs of the crowd fight, each measured apart from the pass check in `crowd_bench.rs`: sun
//! cascades, a raised camera, static entities and checkpoints. Every arm is the fight that
//! `crowd_bench.rs` measures (`CrowdConfig::bench(Motors::All).fighting()`, 1,200 warm-up ticks) with one change made to the
//! scene text, so the arms never touch the crowd driver.
//!
//! - **Cameras and cascades.** The close fight camera and a raised one, each with the anchored sun
//!   box and with one and four cascades.
//! - **Floor share.** `close-4-floor-nocast`: close-4 with the 512 m floor out of the shadow maps
//!   (`Visibility: cast_shadows: false`), to measure the floor's share of each tile. A measurement,
//!   not a look change.
//! - **Static entities.** 0, 5,000 and 20,000 one-metre `Static` cubes behind the close camera, and
//!   5,000 without `Static`. The static arms run back to back under one loop, `0` included, and each
//!   reports the extract's `WalkCounts` (`walk`) and every phase's p50 or median delta against the `0`
//!   arm (`delta_vs_0`), over the existing extract phases and render prepare phases.
//! - **Checkpoints.** A director captures at `frame % 60 == 10` and restores at `frame % 60 == 40`.
//!
//! Each arm times its frames with `profile_whole_frame`, the pass check's loop: `serial`,
//! `overlapped`, `tick`, `extract` and `render`; the composites and what they leave out are
//! defined once on `WholeFrameProfile`. The camera arms time 1,200 frames with span timing, so the
//! composites still read 600 untimed frames: an arm with the anchored box under `Span`, a cascaded
//! arm under `SpanAndCascades`, which splits the sun's cascades on every second timed frame and
//! samples each cull view's casters after the loop. Each camera arm's JSON carries a `cascades`
//! block (per tile GPU and CPU record times, the `shadow` hull against the unsplit `shadow`, the
//! cull pass, the per-view skinned and rigid counts) and the GPU state `nvidia-smi` sampled over its
//! loop (`gpu_state`, beside the run's idle `gpu_idle`; `null` without `nvidia-smi`). The static arms
//! time 600 frames with no timestamp writes and sample the GPU state the same way. Each arm then
//! reads one `profile_engine` report, whose frame span is the GPU cost. The checkpoints arm times
//! only `profile_engine`. None of these numbers decides pass or fail;
//! `ludion devdocs profiling-cascades` says how to read them.
//!
//! `LUDION_CROWD_ARMS` selects the arms: a comma list of `base`, `close-1`, `close-4`,
//! `close-4-floor-nocast`, `raised-0`, `raised-1`, `raised-4` and `statics`. Unset or `all` runs every
//! camera arm and the static and checkpoint sections; a named selection runs only those camera arms
//! (`statics` adds the static section), and the checkpoint key, and the static key without
//! `statics`, are `null`.
//!
//! Prints a short table and writes `target/crowd-extras-<os>.json`. Ignored by default; run it
//! explicitly, in release, on each pinned machine:
//!
//! ```text
//! cargo test -p ludion-engine --release --test it -- crowd_extras --ignored --nocapture
//! LUDION_CROWD_ARMS=statics cargo test -p ludion-engine --release --test it -- crowd_extras --ignored --nocapture
//! LUDION_CROWD_ARMS=base,close-4 cargo test -p ludion-engine --release --test it -- crowd_extras --ignored --nocapture
//! ```
//!
//! The wall-clock spans are observation-only and never feed sim state.

use std::fmt::Write as _;
use std::path::Path;
use std::sync::{Arc, Mutex};

use ludion_core::par;
use ludion_ecs::{SystemCtx, World};
use ludion_engine::extract_observer::{ExtractObserver, ExtractPhase, WalkCounts};
use ludion_engine::{
    CheckpointConfig, Checkpoints, Engine, ProfileReport, RestoreOutcome, WholeFrameProfile,
    WholeFrameTiming, profile_engine, profile_whole_frame,
};
use serde_json::{Value, json};

use crate::crowd_bench::{
    FRAME_MS, GpuSampler, HEIGHT, LEAVES_OUT, UNCOUNTED_FRAMES, WARMUP_TICKS, WIDTH, adapter,
    gpu_state_json, gpu_state_once, print_gpu_state, print_whole_frame, somes, stats, stats_json,
    whole_frame_json,
};
use crate::crowd_driver::{CrowdConfig, Motors, builder, scene};
use crate::crowd_scene::in_view;

const SCHEMA_VERSION: u32 = 7;
/// The static arms' frames, none timed.
const MEASURED_FRAMES: usize = 600;
/// The camera arms' frames: every second one is timed, so the composites read `MEASURED_FRAMES`.
const CAMERA_FRAMES: usize = 1200;
/// The camera-arm selector; see the module docs.
const ARMS_ENV: &str = "LUDION_CROWD_ARMS";
/// The selector token that runs the static section.
const STATICS_ARM: &str = "statics";
const PROFILE_FRAMES: u64 = 120;
const PROFILE_WARMUP: u64 = 10;
const CHECKPOINT_FRAMES: u64 = 1200;
const CYCLE: u64 = 60;
const CAPTURE_AT: u64 = 10;
const RESTORE_AT: u64 = 40;
const SHADOW_DISTANCE: f32 = 100.0;

/// The close fight camera, as the driver writes it.
const CLOSE: Pose = Pose {
    at: [-8.0, 16.0, 18.0],
    pitch: -52.0,
};
const RAISED: Pose = Pose {
    at: [-8.0, 60.0, 75.0],
    pitch: -42.0,
};

/// Static cubes sit in rows of this many, this far apart, from just past `STATIC_FIRST_Z`: behind
/// the close camera, which looks toward -z.
const STATIC_COLUMNS: usize = 200;
const STATIC_SPACING: f32 = 1.5;
const STATIC_FIRST_Z: f32 = 131.0;

/// The camera arms: name, camera, sun cascades (`0` keeps the anchored box) and whether the floor
/// casts shadows.
const VIEWS: [(&str, Pose, u32, bool); 7] = [
    ("base", CLOSE, 0, true),
    ("close-1", CLOSE, 1, true),
    ("close-4", CLOSE, 4, true),
    ("close-4-floor-nocast", CLOSE, 4, false),
    ("raised-0", RAISED, 0, true),
    ("raised-1", RAISED, 1, true),
    ("raised-4", RAISED, 4, true),
];

/// What [`ARMS_ENV`] selects.
struct Selection {
    /// The camera arms, in [`VIEWS`] order.
    views: Vec<(&'static str, Pose, u32, bool)>,
    statics: bool,
    checkpoints: bool,
}

/// The camera arms [`ARMS_ENV`] selects, in [`VIEWS`] order, whether the static section runs (every
/// arm, or the `statics` token) and whether the checkpoint section runs (every arm only). Panics on a
/// name that is not an arm.
fn selected_arms() -> Selection {
    let selection = std::env::var(ARMS_ENV).unwrap_or_default();
    let selection = selection.trim();
    if selection.is_empty() || selection == "all" {
        return Selection {
            views: VIEWS.to_vec(),
            statics: true,
            checkpoints: true,
        };
    }
    let names: Vec<&str> = selection
        .split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .collect();
    for name in &names {
        assert!(
            *name == STATICS_ARM || VIEWS.iter().any(|(arm, ..)| arm == name),
            "{ARMS_ENV} names `{name}`, which is not an arm; the arms are {}, {STATICS_ARM}, or `all`",
            VIEWS.map(|(arm, ..)| arm).join(", ")
        );
    }
    let arms = VIEWS
        .into_iter()
        .filter(|(arm, ..)| names.contains(arm))
        .collect();
    Selection {
        views: arms,
        statics: names.contains(&STATICS_ARM),
        checkpoints: false,
    }
}

#[derive(Clone, Copy)]
struct Pose {
    at: [f32; 3],
    pitch: f32,
}

impl Pose {
    /// The camera's `Transform` and `Camera` lead-in exactly as the driver's `view` writes it.
    fn text(self) -> String {
        let mut out = String::from("      Transform:\n        translation:\n");
        for x in self.at {
            let _ = writeln!(out, "          - {x:?}");
        }
        out.push_str("        rotation:\n");
        for x in [self.pitch, 0.0, 0.0] {
            let _ = writeln!(out, "          - {x:?}");
        }
        out.push_str("      Camera:\n");
        out
    }

    fn json(self) -> Value {
        json!({ "at": self.at, "pitch_deg": self.pitch })
    }
}

/// Replaces `from` with `to`, which must appear exactly once.
fn replace_once(text: &str, from: &str, to: &str) -> String {
    assert_eq!(
        text.matches(from).count(),
        1,
        "the crowd scene holds this text exactly once:\n{from}"
    );
    text.replacen(from, to, 1)
}

/// The fight scene with `camera` and `cascades` sun cascades (`0` keeps the anchored box), the floor
/// in or out of the shadow maps, plus `statics` one-metre cubes, `Static` or not.
fn arm_scene(
    camera: Pose,
    cascades: u32,
    floor_casts: bool,
    statics: usize,
    marked: bool,
) -> String {
    let mut text = scene(CrowdConfig::bench(Motors::All).fighting());
    if !floor_casts {
        text = replace_once(
            &text,
            "  - name: floor
    components:
",
            "  - name: floor
    components:
      Visibility:
        cast_shadows: false
",
        );
    }
    if camera.at != CLOSE.at || camera.pitch != CLOSE.pitch {
        text = replace_once(&text, &CLOSE.text(), &camera.text());
    }
    if cascades > 0 {
        text = replace_once(
            &text,
            "        shadow_extent: 48.0\n",
            &format!(
                "        cascades: {cascades}\n        shadow_distance: {SHADOW_DISTANCE:?}\n"
            ),
        );
    }
    for i in 0..statics {
        let x = (i % STATIC_COLUMNS) as f32 * STATIC_SPACING
            - (STATIC_COLUMNS / 2) as f32 * STATIC_SPACING;
        let z = STATIC_FIRST_Z + (i / STATIC_COLUMNS) as f32 * STATIC_SPACING;
        let _ = write!(
            text,
            "  - name: static-{i}\n    components:\n      Transform:\n        translation:\n          - {x:?}\n          - 0.5\n          - {z:?}\n      Mesh:\n        shape: cube\n{}",
            if marked { "      Static: {}\n" } else { "" }
        );
    }
    text
}

/// Captures "cp" at `CAPTURE_AT` and restores it at `RESTORE_AT` of every `CYCLE` frames, after the
/// warm-up. The live frame keeps counting through a restore, so the cycle follows it.
fn director(world: &mut World, ctx: &SystemCtx) {
    let frame = ctx.frame.as_u64();
    if frame < WARMUP_TICKS as u64 {
        return;
    }
    let checkpoints = world
        .resource_mut::<Checkpoints>()
        .expect("checkpoints are on");
    match frame % CYCLE {
        CAPTURE_AT => checkpoints.capture("cp"),
        RESTORE_AT => checkpoints.restore("cp"),
        _ => {}
    }
}

fn warm(text: &str, checkpoints: bool) -> Engine {
    let mut b = builder(CrowdConfig::bench(Motors::All).fighting());
    if checkpoints {
        b = b
            .checkpoints(CheckpointConfig::default())
            .system("director", director);
    }
    let mut engine = b.build().expect("the crowd engine builds");
    engine.load_inline_scene(text).expect("the arm scene loads");
    engine.set_render_size(WIDTH, HEIGHT);
    for _ in 0..WARMUP_TICKS {
        engine.advance_live();
    }
    engine
}

/// One arm's timed frames, in-view counts, profile and the GPU state over its frames.
struct Measured {
    whole: WholeFrameProfile,
    soldiers_in_view: usize,
    fighters_in_view: usize,
    report: ProfileReport,
    /// The GPU state `nvidia-smi` sampled over the arm's timed frames; `null` without `nvidia-smi`.
    gpu_state: Value,
    /// What one extract walked at this arm's scene.
    walk: WalkCounts,
}

/// Records the walk counters of every extract it observes.
#[derive(Clone, Default)]
struct Recorder(Arc<Mutex<Vec<WalkCounts>>>);

impl ExtractObserver for Recorder {
    fn begin(&mut self, _: ExtractPhase) {}
    fn end(&mut self, _: ExtractPhase) {}
    fn walk(&mut self, counts: WalkCounts) {
        self.0.lock().expect("the recorder's lock").push(counts);
    }
}

/// The walk counters of one more extract of `engine`'s scene.
fn walk_of(engine: &mut Engine) -> WalkCounts {
    let recorder = Recorder::default();
    engine.set_extract_observer(Some(Box::new(recorder.clone())));
    engine.extract_present_scene().expect("extracts");
    engine.set_extract_observer(None);
    let rows = recorder.0.lock().expect("the recorder's lock").clone();
    assert_eq!(rows.len(), 1, "one walk row per extract");
    rows[0]
}

fn time_frames(engine: &mut Engine, frames: usize, timing: WholeFrameTiming) -> WholeFrameProfile {
    profile_whole_frame(engine, frames as u64, UNCOUNTED_FRAMES as u64, timing)
        .expect("times the crowd")
        .expect("an adapter renders the crowd")
}

/// A static arm: `MEASURED_FRAMES`, none timed, the GPU state sampled over the loop.
fn measure(engine: &mut Engine, label: &str) -> Measured {
    let sampler = GpuSampler::start();
    let whole = time_frames(engine, MEASURED_FRAMES, WholeFrameTiming::Off);
    let gpu_state = gpu_state_json(&sampler.map(GpuSampler::finish).unwrap_or_default());
    profiled(engine, label, whole, gpu_state)
}

/// A camera arm: `CAMERA_FRAMES` with span timing, the cascades split when the sun has any, and the
/// GPU state sampled over the loop.
fn measure_camera(engine: &mut Engine, label: &str, cascades: u32) -> Measured {
    let timing = if cascades == 0 {
        WholeFrameTiming::Span
    } else {
        WholeFrameTiming::SpanAndCascades
    };
    let sampler = GpuSampler::start();
    let whole = time_frames(engine, CAMERA_FRAMES, timing);
    let gpu_state = gpu_state_json(&sampler.map(GpuSampler::finish).unwrap_or_default());
    profiled(engine, label, whole, gpu_state)
}

/// Completes an arm with its in-view counts and one `profile_engine` report.
fn profiled(
    engine: &mut Engine,
    label: &str,
    whole: WholeFrameProfile,
    gpu_state: Value,
) -> Measured {
    let (fighters_in_view, soldiers_in_view) = in_view(engine);
    let report = profile_engine(engine, label.into(), PROFILE_FRAMES, PROFILE_WARMUP)
        .expect("profiles the crowd");
    let walk = walk_of(engine);
    Measured {
        whole,
        soldiers_in_view,
        fighters_in_view,
        report,
        gpu_state,
        walk,
    }
}

/// The written values of pass `name`'s CPU record row, over the frames that split.
fn sub_pass_ms(whole: &WholeFrameProfile, name: &str) -> Vec<f64> {
    whole
        .render_sub_pass_names
        .iter()
        .position(|known| known == name)
        .map(|row| somes(&whole.render_sub_pass_ms[row]))
        .unwrap_or_default()
}

/// The cascade tiles' pass names, in reported order.
fn tile_names(whole: &WholeFrameProfile) -> Vec<&str> {
    whole
        .render_pass_names
        .iter()
        .map(String::as_str)
        .filter(|name| name.starts_with("shadow/"))
        .collect()
}

/// Per split frame with every tile timed, the tiles' GPU time summed.
fn tiles_sum_ms(whole: &WholeFrameProfile) -> Vec<f64> {
    let rows: Vec<&Vec<Option<f64>>> = whole
        .render_pass_names
        .iter()
        .zip(&whole.render_pass_gpu_ms)
        .filter(|(name, _)| name.starts_with("shadow/"))
        .map(|(_, row)| row)
        .collect();
    if rows.is_empty() {
        return Vec::new();
    }
    (0..whole.frames.len())
        .filter_map(|frame| rows.iter().map(|row| row[frame]).sum::<Option<f64>>())
        .collect()
}

/// The arm's `cascades` block: per tile GPU and CPU record times, the split `shadow` hull against
/// the unsplit `shadow` of the span-only frames, the cull pass and the cull tail's per-view counts.
fn cascades_json(whole: &WholeFrameProfile) -> Value {
    let hull = whole.pass_gpu_ms("shadow", true);
    let unsplit = whole.pass_gpu_ms("shadow", false);
    let tiles: Vec<Value> = tile_names(whole)
        .into_iter()
        .map(|name| {
            json!({
                "name": name,
                "gpu_ms": stats_json(&whole.pass_gpu_ms(name, true)),
                "cpu_record_ms": stats_json(&sub_pass_ms(whole, name)),
            })
        })
        .collect();
    let views: Vec<Value> = whole
        .cull_views
        .iter()
        .map(|v| {
            json!({
                "name": v.name,
                "sampled_frames": v.sampled_frames,
                "instances_median": v.instances_median,
                "drawn_median": v.drawn_median,
                "skinned_drawn_median": v.skinned_drawn_median,
                "rigid_drawn_median": v.drawn_median - v.skinned_drawn_median,
            })
        })
        .collect();
    json!({
        "tiles": tiles,
        "shadow_split_hull_ms": stats_json(&hull),
        "shadow_unsplit_ms": stats_json(&unsplit),
        "split_overhead_p50_ms": median(&hull).zip(median(&unsplit)).map(|(h, u)| h - u),
        "tiles_sum_p50_ms": median(&tiles_sum_ms(whole)),
        "cull_pass_ms": stats_json(&whole.pass_gpu_ms("cull", false)),
        "cull_views": views,
    })
}

/// The arm's per-tile table and cull-view counts.
fn print_cascades(whole: &WholeFrameProfile) {
    let p50 = |values: &[f64]| median(values).map_or("-".to_string(), |ms| format!("{ms:.3}"));
    let hull = whole.pass_gpu_ms("shadow", true);
    let unsplit = whole.pass_gpu_ms("shadow", false);
    println!(
        "    shadow p50: unsplit {}, split hull {}, tiles sum {}; cull pass {} ms",
        p50(&unsplit),
        p50(&hull),
        p50(&tiles_sum_ms(whole)),
        p50(&whole.pass_gpu_ms("cull", false)),
    );
    for name in tile_names(whole) {
        println!(
            "    {name:<18} gpu p50 {:>7}  cpu record p50 {:>7} ms",
            p50(&whole.pass_gpu_ms(name, true)),
            p50(&sub_pass_ms(whole, name)),
        );
    }
    for v in &whole.cull_views {
        println!(
            "    cull {:<12} drawn {:>7.0} of {:>7.0} (skinned {:.0}, rigid {:.0})",
            v.name,
            v.drawn_median,
            v.instances_median,
            v.skinned_drawn_median,
            v.drawn_median - v.skinned_drawn_median,
        );
    }
}

fn passes(report: &ProfileReport) -> Value {
    json!(
        report
            .gpu
            .passes
            .iter()
            .map(|p| json!({ "name": p.name, "median_ms": p.median_ms }))
            .collect::<Vec<_>>()
    )
}

fn extract_phases(report: &ProfileReport) -> Value {
    json!(report.extract.as_ref().map(|e| {
        e.phases
            .iter()
            .map(|p| json!({ "phase": p.phase, "median_ms": p.median_ms }))
            .collect::<Vec<_>>()
    }))
}

fn print_arm(name: &str, m: &Measured) {
    println!(
        "  {name}: {} soldiers, {} fighters in view",
        m.soldiers_in_view, m.fighters_in_view
    );
    print_whole_frame(&m.whole);
    print_gpu_state(&format!("{name} gpu state"), &m.gpu_state);
}

/// The median of `values`, or `None` when empty.
fn median(values: &[f64]) -> Option<f64> {
    (!values.is_empty()).then(|| stats(values).p50)
}

/// The p50 of `values`, or 0 for none.
fn p50_or_zero(values: &[f64]) -> f64 {
    median(values).unwrap_or(0.0)
}

/// Every named cost of an arm: whole-frame p50s, the extract phases and the render prepare phases.
fn arm_costs(m: &Measured) -> Vec<(String, f64)> {
    let w = &m.whole;
    let mut rows = vec![
        ("extract".to_string(), p50_or_zero(&w.extract_ms)),
        ("render".to_string(), p50_or_zero(&w.render_ms)),
    ];
    if let Some(extract) = &m.report.extract {
        for phase in &extract.phases {
            rows.push((format!("extract/{}", phase.phase), phase.median_ms));
        }
        rows.push(("extract/outside".to_string(), extract.outside_median_ms));
    }
    rows.extend([
        (
            "render/prepare".to_string(),
            p50_or_zero(&w.render_prepare_ms),
        ),
        (
            "render/encode".to_string(),
            p50_or_zero(&w.render_encode_ms),
        ),
        (
            "render/queue_submit".to_string(),
            p50_or_zero(&w.render_queue_submit_ms),
        ),
        ("render/wait".to_string(), p50_or_zero(&w.render_wait_ms)),
    ]);
    for (name, row) in w.prepare_phase_names.iter().zip(&w.prepare_phase_ms) {
        rows.push((format!("prepare/{name}"), p50_or_zero(row)));
    }
    rows
}

/// Each cost of `m` minus the same cost of `zero`, the rows whose change is at least 0.01 ms.
fn delta_vs_0(zero: &Measured, m: &Measured) -> Vec<(String, f64)> {
    let base = arm_costs(zero);
    arm_costs(m)
        .into_iter()
        .filter_map(|(name, ms)| {
            let before = base.iter().find(|(n, _)| *n == name).map_or(0.0, |r| r.1);
            let delta = ms - before;
            (delta.abs() >= 0.01).then_some((name, delta))
        })
        .collect()
}

fn walk_json(walk: &WalkCounts) -> Value {
    json!({
        "entities_walked": walk.entities_walked,
        "statics_held": walk.statics_held,
        "statics_reclassified": walk.statics_reclassified,
        "static_instances_flattened": walk.static_instances_flattened,
        "static_instances_copied": walk.static_instances_copied,
    })
}

/// The static-entity section: each static arm, the `0` arm first, and each non-zero arm's attribution
/// against it.
fn statics_section(statics: &[(&str, usize, bool, Measured)]) -> Value {
    let zero = &statics[0].3;
    println!("  static entities (extract p50 / tick p50 / serial median ms):");
    let mut static_blocks = Vec::new();
    for (name, count, marked, m) in statics {
        println!(
            "    {name:<14} {:>7.3} {:>7.3} {:>7.3}",
            stats(&m.whole.extract_ms).p50,
            stats(&m.whole.tick_ms).p50,
            m.whole.serial.median_ms
        );
        print_gpu_state(&format!("{name} gpu state"), &m.gpu_state);
        let mut block = json!({
            "arm": name,
            "statics": count,
            "static_component": marked,
            "frames": whole_frame_json(&m.whole),
            "extract_phases": extract_phases(&m.report),
            "walk": walk_json(&m.walk),
            "gpu_state": m.gpu_state,
        });
        if *count > 0 {
            let delta = delta_vs_0(zero, m);
            block["delta_baseline"] = json!("0");
            block["delta_vs_0"] = json!(
                delta
                    .iter()
                    .map(|(n, d)| (n.clone(), json!(d)))
                    .collect::<serde_json::Map<_, _>>()
            );
        }
        static_blocks.push(block);
    }
    println!("  static attribution (ms vs the 0 arm; rows under 0.01 skipped):");
    for (name, count, marked, m) in &statics[1..] {
        let what = if *marked { "statics" } else { "unmarked" };
        println!("    {name} ({count} {what}, vs the 0 arm): {:?}", m.walk);
        for (row, delta) in delta_vs_0(zero, m) {
            println!("      {row:<28} {delta:>+8.3}");
        }
    }
    json!(static_blocks)
}

/// The checkpoints section of one checkpointed `profile_engine` report.
fn checkpoint_section(checkpoint: &ProfileReport) -> Value {
    let samples = checkpoint
        .samples
        .as_ref()
        .expect("offline reports carry samples");
    let (mut on_capture, mut on_restore, mut plain): (Vec<f64>, Vec<f64>, Vec<f64>) =
        (Vec::new(), Vec::new(), Vec::new());
    for (&next, &total) in samples.frames.iter().zip(&samples.frame_total_ms) {
        // `samples.frames` holds the next frame to run; the tick that ran is one before.
        match (next - 1) % CYCLE {
            CAPTURE_AT => on_capture.push(total),
            RESTORE_AT => on_restore.push(total),
            _ => plain.push(total),
        }
    }
    let ticks = json!({
        "capture_frame_median_ms": median(&on_capture),
        "restore_frame_median_ms": median(&on_restore),
        "plain_frame_median_ms": median(&plain),
    });
    println!("  checkpoints ({CHECKPOINT_FRAMES} frames):");
    if let Some(c) = &checkpoint.checkpoints {
        for t in &c.timings {
            println!(
                "    {:<8} n {:>3}  median {:.3}  worst {:.3} ms",
                t.name, t.count, t.median_ms, t.max_ms
            );
        }
    }
    println!(
        "    tick median: capture frame {}, restore frame {}, plain frame {}",
        ticks["capture_frame_median_ms"],
        ticks["restore_frame_median_ms"],
        ticks["plain_frame_median_ms"]
    );
    json!({
        "cycle": { "frames": CYCLE, "capture_at": CAPTURE_AT, "restore_at": RESTORE_AT },
        "profile_frames": CHECKPOINT_FRAMES,
        "timings": checkpoint.checkpoints,
        "ticks": ticks,
    })
}

#[test]
#[ignore = "release-mode GPU benchmark; run explicitly (see the module docs)"]
fn needs_gpu_crowd_extras() {
    let adapter = match adapter() {
        Ok(adapter) => adapter,
        Err(d) if ludion_core::require_gpu::is_no_adapter(std::slice::from_ref(&d)) => {
            eprintln!("SKIPPED crowd_extras: no GPU adapter");
            return;
        }
        Err(d) => panic!("renderer init failed: {d:?}"),
    };
    let threads = par::threads();
    let release = !cfg!(debug_assertions);
    let valid = if release {
        "separate from the pass check"
    } else {
        "not valid: debug build"
    };

    let Selection {
        views,
        statics: run_statics,
        checkpoints: run_checkpoints,
    } = selected_arms();
    let (gpu_idle, quality, arms, statics, checkpoint) = par::with_threads(threads, || {
        let gpu_idle = gpu_state_json(&gpu_state_once());
        let mut quality = Value::Null;
        let mut arm_engine = |text: &str, checkpoints: bool| {
            let engine = warm(text, checkpoints);
            quality = json!(engine.quality().descriptor(engine.anti_aliasing()));
            engine
        };

        let mut arms = Vec::new();
        for (name, camera, cascades, floor_casts) in views {
            let mut engine = arm_engine(&arm_scene(camera, cascades, floor_casts, 0, true), false);
            let m = measure_camera(&mut engine, name, cascades);
            if cascades > 0 {
                let got = m.report.sun_cascades.as_ref().map(|c| c.count);
                assert_eq!(
                    got,
                    Some(u64::from(cascades)),
                    "{name}: the report's sun_cascades.count is the count asked for"
                );
            }
            arms.push((name, camera, cascades, floor_casts, m));
        }
        let mut statics = None;
        if run_statics {
            let statics_arms = [
                ("0", 0, true),
                ("5000", 5000, true),
                ("20000", 20000, true),
                ("5000-unmarked", 5000, false),
            ];
            let mut rows = Vec::new();
            for (name, count, marked) in statics_arms {
                let mut engine = arm_engine(&arm_scene(CLOSE, 0, true, count, marked), false);
                rows.push((name, count, marked, measure(&mut engine, name)));
            }
            statics = Some(rows);
        }
        if !run_checkpoints {
            return (gpu_idle, quality, arms, statics, None);
        }

        let mut engine = arm_engine(&arm_scene(CLOSE, 0, true, 0, true), true);
        let report = profile_engine(&mut engine, "checkpoints".into(), CHECKPOINT_FRAMES, 0)
            .expect("profiles the crowd");
        assert!(
            matches!(
                engine.world().resource::<Checkpoints>().unwrap().last_restore(),
                Some(RestoreOutcome::Restored { name, .. }) if name == "cp"
            ),
            "the last restore restored `cp`"
        );
        (gpu_idle, quality, arms, statics, Some(report))
    });

    let in_view_of = |arm: &str| {
        arms.iter()
            .find(|(name, ..)| *name == arm)
            .map(|(.., m)| m.soldiers_in_view)
    };
    if let (Some(close), Some(raised)) = (in_view_of("base"), in_view_of("raised-0")) {
        assert!(
            raised > close,
            "the raised camera sees {raised} soldiers, the close one {close}"
        );
    }
    let cull_views_of = |arm: &str| {
        arms.iter()
            .find(|(name, ..)| *name == arm)
            .map(|(.., m)| &m.whole.cull_views)
    };
    if let (Some(with_floor), Some(without)) = (
        cull_views_of("close-4"),
        cull_views_of("close-4-floor-nocast"),
    ) {
        for view in without.iter().filter(|v| v.name.starts_with("cascade_")) {
            let casting = with_floor
                .iter()
                .find(|v| v.name == view.name)
                .unwrap_or_else(|| panic!("close-4 has cull view {}", view.name));
            assert!(
                view.drawn_median <= casting.drawn_median - 1.0,
                "{}: the floor left the cascade ({} drawn without it, {} with it)",
                view.name,
                view.drawn_median,
                casting.drawn_median
            );
        }
    }

    println!(
        "crowd extras: {} ({}), {threads} threads, {}, {WIDTH}x{HEIGHT}, {CAMERA_FRAMES} camera / {MEASURED_FRAMES} static frames; {valid}",
        adapter["name"].as_str().unwrap_or_default(),
        adapter["backend"].as_str().unwrap_or_default(),
        if release { "release" } else { "debug" },
    );
    print_gpu_state("gpu idle", &gpu_idle);
    let mut camera_blocks = Vec::new();
    for (name, camera, cascades, floor_casts, m) in &arms {
        print_arm(name, m);
        print_cascades(&m.whole);
        if let Some(c) = &m.report.sun_cascades {
            println!("    sun cascades: {} of {} authored", c.count, c.authored);
        }
        camera_blocks.push(json!({
            "arm": name,
            "camera": camera.json(),
            "floor_casts": floor_casts,
            "sun": if *cascades == 0 { json!("anchored box") } else { json!({ "cascades": cascades, "shadow_distance": SHADOW_DISTANCE }) },
            "soldiers_in_view": m.soldiers_in_view,
            "fighters_in_view": m.fighters_in_view,
            "frames": whole_frame_json(&m.whole),
            "gpu_frame_median_ms": m.report.gpu.frame_median_ms,
            "gpu_passes": passes(&m.report),
            "sun_cascades": m.report.sun_cascades,
            "cascades": cascades_json(&m.whole),
            "gpu_state": m.gpu_state,
        }));
    }

    let static_blocks = statics.as_deref().map(statics_section);
    let checkpoint_block = checkpoint.as_ref().map(checkpoint_section);
    println!("  {LEAVES_OUT}");

    let os = std::env::consts::OS;
    let report = json!({
        "schema_version": SCHEMA_VERSION,
        "os": os,
        "adapter": adapter,
        "threads": threads,
        "quality": quality,
        "build": if release { "release" } else { "debug" },
        "resolution": [WIDTH, HEIGHT],
        "status": valid,
        "gpu_idle": gpu_idle,
        "frames": {
            "warmup_ticks": WARMUP_TICKS,
            "uncounted": UNCOUNTED_FRAMES,
            "measured": MEASURED_FRAMES,
            "camera_measured": CAMERA_FRAMES,
            "profile": PROFILE_FRAMES,
            "limit_ms": FRAME_MS,
        },
        "cameras_and_cascades": camera_blocks,
        "static_entities": static_blocks,
        "checkpoints": checkpoint_block,
        "serial_leaves_out": LEAVES_OUT,
    });
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target")
        .join(format!("crowd-extras-{os}.json"));
    std::fs::write(
        &path,
        serde_json::to_string_pretty(&report).expect("serializes"),
    )
    .expect("writes the extras report");
    println!("  wrote {}", path.display());
}
