//! Extra costs of the crowd fight, each measured apart from the pass check in `crowd_bench.rs`: sun
//! cascades, a raised camera, static entities and checkpoints. Every arm is the fight that
//! `crowd_bench.rs` measures (`CrowdConfig::bench(Motors::All).fighting()`, 1,200 warm-up ticks) with one change made to the
//! scene text, so the arms never touch the crowd driver.
//!
//! - **Cameras and cascades.** The close fight camera and a raised one, each with the anchored sun
//!   box and with one and four cascades.
//! - **Static entities.** 5,000 and 20,000 one-metre `Static` cubes behind the close camera, and
//!   5,000 without `Static`.
//! - **Checkpoints.** A director captures at `frame % 60 == 10` and restores at `frame % 60 == 40`.
//!
//! Each arm times `serial`, `overlapped`, `tick`, `extract`, `render` and `gpu` with the pass check's
//! clock, then reads one `profile_engine` report. `render` is one `render_frame` that prepares and
//! records the frame, submits it once, and waits for the GPU, with textures, buffers and timing
//! queries reused; per-pass timestamp writes are included, which a game does not have. Left out:
//! reading the timestamps back, freeing the extracted scene, copying the picture to the window,
//! waiting for the display, the presenter thread, input, sound and other programs. `serial` waits
//! for the GPU every frame, while a game lets the CPU and GPU overlap; `overlapped` estimates that
//! only between the sim and render threads and still adds render CPU and GPU time together. The
//! checkpoints arm times only `profile_engine`. None of these numbers decides pass or fail.
//!
//! Prints a short table and writes `target/crowd-extras-<os>.json`. Ignored by default; run it
//! explicitly, in release, on each pinned machine:
//!
//! ```text
//! cargo test -p ludion-engine --release --test it -- crowd_extras --ignored --nocapture
//! ```
//!
//! The wall-clock spans are observation-only and never feed sim state.

use std::fmt::Write as _;
use std::path::Path;

use ludion_core::par;
use ludion_ecs::{SystemCtx, World};
use ludion_engine::{
    CheckpointConfig, Checkpoints, Engine, ProfileReport, RestoreOutcome, profile_engine,
};
use ludion_renderer::FrameSize;
use serde_json::{Value, json};

use crate::crowd_bench::{
    FRAME_MS, Frames, GameClock, HEIGHT, LEAVES_OUT, UNCOUNTED_FRAMES, WARMUP_TICKS, WIDTH, frame,
    print_row, stats, stats_json,
};
use crate::crowd_driver::{CrowdConfig, Motors, builder, scene};
use crate::crowd_scene::in_view;

const SCHEMA_VERSION: u32 = 2;
const MEASURED_FRAMES: usize = 600;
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

/// The fight scene with `camera` and `cascades` sun cascades (`0` keeps the anchored box), plus
/// `statics` one-metre cubes, `Static` or not.
fn arm_scene(camera: Pose, cascades: u32, statics: usize, marked: bool) -> String {
    let mut text = scene(CrowdConfig::bench(Motors::All).fighting());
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

/// One arm's timed frames, in-view counts and profile.
struct Measured {
    frames: Frames,
    soldiers_in_view: usize,
    fighters_in_view: usize,
    report: ProfileReport,
}

fn measure(engine: &mut Engine, clock: &mut GameClock, label: &str) -> Measured {
    let mut uncounted = Frames::default();
    for _ in 0..UNCOUNTED_FRAMES {
        frame(engine, clock, &mut uncounted);
    }
    let mut frames = Frames::default();
    for _ in 0..MEASURED_FRAMES {
        frame(engine, clock, &mut frames);
    }
    let (fighters_in_view, soldiers_in_view) = in_view(engine);
    let report = profile_engine(engine, label.into(), PROFILE_FRAMES, PROFILE_WARMUP)
        .expect("profiles the crowd");
    Measured {
        frames,
        soldiers_in_view,
        fighters_in_view,
        report,
    }
}

fn frames_json(frames: &Frames) -> Value {
    json!({
        "serial": stats_json(&frames.serial, true),
        "overlapped": stats_json(&frames.overlapped, true),
        "tick": stats_json(&frames.tick, false),
        "extract": stats_json(&frames.extract, false),
        "render": stats_json(&frames.render, false),
        "gpu": stats_json(&frames.gpu, false),
    })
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
    print_row("serial", &m.frames.serial, true);
    print_row("overlapped", &m.frames.overlapped, true);
    print_row("tick", &m.frames.tick, false);
    print_row("extract", &m.frames.extract, false);
    print_row("render", &m.frames.render, false);
    print_row("gpu", &m.frames.gpu, false);
}

/// The median of `values`, or `None` when empty.
fn median(values: &[f64]) -> Option<f64> {
    (!values.is_empty()).then(|| stats(values).p50)
}

#[test]
#[ignore = "release-mode GPU benchmark; run explicitly (see the module docs)"]
fn needs_gpu_crowd_extras() {
    let size = FrameSize::native(WIDTH, HEIGHT);
    let mut clock = match GameClock::new(size) {
        Ok(clock) => clock,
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

    let (quality, arms, statics, checkpoint) = par::with_threads(threads, || {
        let mut quality = Value::Null;
        let mut arm_engine = |text: &str, clock: &mut GameClock, checkpoints: bool| {
            let engine = warm(text, checkpoints);
            clock.set_quality_of(&engine);
            quality = json!(engine.quality().descriptor(engine.anti_aliasing()));
            engine
        };

        let views = [
            ("base", CLOSE, 0),
            ("close-1", CLOSE, 1),
            ("close-4", CLOSE, 4),
            ("raised-0", RAISED, 0),
            ("raised-1", RAISED, 1),
            ("raised-4", RAISED, 4),
        ];
        let mut arms = Vec::new();
        for (name, camera, cascades) in views {
            let mut engine = arm_engine(&arm_scene(camera, cascades, 0, true), &mut clock, false);
            let m = measure(&mut engine, &mut clock, name);
            if cascades > 0 {
                let got = m.report.sun_cascades.as_ref().map(|c| c.count);
                assert_eq!(
                    got,
                    Some(u64::from(cascades)),
                    "{name}: the report's sun_cascades.count is the count asked for"
                );
            }
            arms.push((name, camera, cascades, m));
        }

        let statics_arms = [
            ("5000", 5000, true),
            ("20000", 20000, true),
            ("5000-unmarked", 5000, false),
        ];
        let mut statics = Vec::new();
        for (name, count, marked) in statics_arms {
            let mut engine = arm_engine(&arm_scene(CLOSE, 0, count, marked), &mut clock, false);
            statics.push((name, count, marked, measure(&mut engine, &mut clock, name)));
        }

        let mut engine = arm_engine(&arm_scene(CLOSE, 0, 0, true), &mut clock, true);
        let report = profile_engine(&mut engine, "checkpoints".into(), CHECKPOINT_FRAMES, 0)
            .expect("profiles the crowd");
        assert!(
            matches!(
                engine.world().resource::<Checkpoints>().unwrap().last_restore(),
                Some(RestoreOutcome::Restored { name, .. }) if name == "cp"
            ),
            "the last restore restored `cp`"
        );
        (quality, arms, statics, report)
    });

    let close = arms[0].3.soldiers_in_view;
    let raised = arms[3].3.soldiers_in_view;
    assert!(
        raised > close,
        "the raised camera sees {raised} soldiers, the close one {close}"
    );

    println!(
        "crowd extras: {} ({}), {threads} threads, {}, {WIDTH}x{HEIGHT}, {MEASURED_FRAMES} frames; {valid}",
        clock.renderer.adapter_name(),
        clock.renderer.adapter_backend(),
        if release { "release" } else { "debug" },
    );
    let mut camera_blocks = Vec::new();
    for (name, camera, cascades, m) in &arms {
        print_arm(name, m);
        if let Some(c) = &m.report.sun_cascades {
            println!("    sun cascades: {} of {} authored", c.count, c.authored);
        }
        camera_blocks.push(json!({
            "arm": name,
            "camera": camera.json(),
            "sun": if *cascades == 0 { json!("anchored box") } else { json!({ "cascades": cascades, "shadow_distance": SHADOW_DISTANCE }) },
            "soldiers_in_view": m.soldiers_in_view,
            "fighters_in_view": m.fighters_in_view,
            "frames": frames_json(&m.frames),
            "gpu_passes": passes(&m.report),
            "sun_cascades": m.report.sun_cascades,
        }));
    }

    let base = &arms[0].3;
    let mut static_blocks = vec![json!({
        "arm": "0",
        "statics": 0,
        "frames": frames_json(&base.frames),
        "extract_phases": extract_phases(&base.report),
    })];
    println!("  static entities (extract / tick / serial p50 ms):");
    let row = |name: &str, f: &Frames| {
        println!(
            "    {name:<14} {:>7.3} {:>7.3} {:>7.3}",
            stats(&f.extract).p50,
            stats(&f.tick).p50,
            stats(&f.serial).p50
        );
    };
    row("0", &base.frames);
    for (name, count, marked, m) in &statics {
        row(name, &m.frames);
        static_blocks.push(json!({
            "arm": name,
            "statics": count,
            "static_component": marked,
            "frames": frames_json(&m.frames),
            "extract_phases": extract_phases(&m.report),
        }));
    }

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
    println!("  {LEAVES_OUT}");

    let os = std::env::consts::OS;
    let report = json!({
        "schema_version": SCHEMA_VERSION,
        "os": os,
        "adapter": { "name": clock.renderer.adapter_name(), "backend": clock.renderer.adapter_backend() },
        "threads": threads,
        "quality": quality,
        "build": if release { "release" } else { "debug" },
        "resolution": [WIDTH, HEIGHT],
        "status": valid,
        "frames": {
            "warmup_ticks": WARMUP_TICKS,
            "uncounted": UNCOUNTED_FRAMES,
            "measured": MEASURED_FRAMES,
            "profile": PROFILE_FRAMES,
            "limit_ms": FRAME_MS,
        },
        "cameras_and_cascades": camera_blocks,
        "static_entities": static_blocks,
        "checkpoints": {
            "cycle": { "frames": CYCLE, "capture_at": CAPTURE_AT, "restore_at": RESTORE_AT },
            "profile_frames": CHECKPOINT_FRAMES,
            "timings": checkpoint.checkpoints,
            "ticks": ticks,
        },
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
