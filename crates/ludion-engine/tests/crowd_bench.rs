//! The crowd fight bench: 500 fighters swinging in front of the close camera while 1,500 march, at
//! 1920 x 1080, on the bench config (the engine's nav defaults).
//!
//! **Pass check.** Each measured frame times, with one clock, `tick` (`advance_live`), `extract`
//! (`extract_present_scene`) and `render`: one `render_frame` that prepares and records the frame,
//! submits it once, and waits for the GPU. Textures, buffers and timing queries are reused from frame
//! to frame, as a game's draw path reuses them. Per-pass timestamp writes are included; a game does
//! not have those. Left out: reading the timestamps back, freeing the extracted scene, copying the
//! picture to the window, waiting for the display, the presenter thread, input, sound and other
//! programs.
//!
//! `serial` = tick + extract + render decides pass or fail: at least 99% of frames at or under
//! 16.7 ms. `serial` waits for the GPU every frame, while a game lets the CPU and GPU overlap.
//! `overlapped` = max(tick + extract, render) estimates that overlap only between the sim and render
//! threads; it still adds render CPU and GPU time together. It is reported, never decides. The bench
//! reports only: no pinned numbers exist yet, so a slow result never fails the test.
//!
//! **Old clock.** For comparison only, a second engine repeats the same ticks timed with
//! `dump_timings_json`, which creates textures, buffers and queries on each frame, submits twice,
//! waits twice and writes JSON. It runs after the pass check, never decides, and a world hash
//! proves both clocks timed the same ticks.
//!
//! **Costs.** `profile_engine` on the same engine, then on a fighters-only-motors engine, read into a
//! per-part table. `profile_engine` also hashes the world and extracts again every tick, so its
//! numbers never feed the pass check.
//!
//! Prints a short table and writes `target/crowd-bench-<os>.json`. Ignored by default; run it
//! explicitly, in release, on each pinned machine:
//!
//! ```text
//! cargo test -p ludion-engine --release --test it -- crowd_bench --ignored --nocapture
//! ```
//!
//! The wall-clock spans are observation-only and never feed sim state.

use std::path::Path;
use std::time::{Duration, Instant};

use ludion_core::diagnostics::Diagnostic;
use ludion_core::par;
use ludion_core::time::FrameIndex;
use ludion_engine::{Engine, ProfileReport, profile_engine};
use ludion_renderer::{
    FrameSinks, FrameSize, FrameTiming, Gpu, PassTimingRing, Renderer, StreamReadback,
};
use serde_json::{Value, json};

use ludion_core::ids::EntityId;
use ludion_engine::Transform;

use crate::crowd_driver::{CrowdConfig, Motors, build, soldiers};
use crate::crowd_scene::{
    FIGHT_WATCH, MARCH_MIN, MOST_FIGHTERS, fighters, fighters_with_target, in_view,
};

const SCHEMA_VERSION: u32 = 2;
pub const WIDTH: u32 = 1920;
pub const HEIGHT: u32 = 1080;
pub const WARMUP_TICKS: usize = 1200;
pub const UNCOUNTED_FRAMES: usize = 30;
const MEASURED_FRAMES: usize = 1200;
const PROFILE_FRAMES: u64 = 600;
const PROFILE_WARMUP: u64 = 60;
/// A 60 Hz frame, in milliseconds.
pub const FRAME_MS: f64 = 16.7;
/// The share of `serial` frames that must fit [`FRAME_MS`] to pass.
const PASS_SHARE: f64 = 0.99;
pub const LEAVES_OUT: &str = "serial times one tick, one extract, then one render that prepares and \
    records the frame, submits it once and waits for the GPU, back to back, with textures, buffers \
    and timing queries reused; its render includes per-pass timestamp writes a game does not have. \
    It leaves out reading the timestamps back, freeing the extracted scene, copying the picture to \
    the window, waiting for the display, the presenter thread, input, sound and other programs. \
    serial waits for the GPU every frame, while a game lets the CPU and GPU overlap; overlapped \
    estimates that only between the sim and render threads and still adds render CPU and GPU time \
    together.";
/// Why the old clock is reported beside the pass check.
const OLD_CLOCK_WHY: &str = "dump_timings_json creates textures, buffers and queries on each \
    frame, submits twice, waits twice and writes JSON, which a game does not do, so its times are \
    shown for comparison only.";

#[allow(clippy::disallowed_methods)]
pub fn now() -> Instant {
    Instant::now()
}

#[allow(clippy::disallowed_methods)]
pub fn lap(start: Instant) -> Duration {
    start.elapsed()
}

pub fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1_000.0
}

/// p50, p99 (nearest rank), worst, and the share at or under [`FRAME_MS`].
pub struct Stats {
    pub p50: f64,
    pub p99: f64,
    pub worst: f64,
    pub share: f64,
}

/// The nearest-rank percentile: the `ceil(p * n)`-th smallest.
fn percentile(sorted: &[f64], p: f64) -> f64 {
    let rank = (p * sorted.len() as f64).ceil() as usize;
    sorted[rank.clamp(1, sorted.len()) - 1]
}

pub fn stats(samples: &[f64]) -> Stats {
    let mut sorted = samples.to_vec();
    sorted.sort_by(f64::total_cmp);
    Stats {
        p50: percentile(&sorted, 0.5),
        p99: percentile(&sorted, 0.99),
        worst: *sorted.last().expect("at least one sample"),
        share: sorted.iter().filter(|&&v| v <= FRAME_MS).count() as f64 / sorted.len() as f64,
    }
}

pub fn stats_json(samples: &[f64], with_share: bool) -> Value {
    if samples.is_empty() {
        return Value::Null;
    }
    let s = stats(samples);
    let mut out =
        json!({ "p50_ms": s.p50, "p99_ms": s.p99, "worst_ms": s.worst, "n": samples.len() });
    if with_share {
        out["share_within_16_7_ms"] = json!(s.share);
    }
    out
}

/// One measured frame's spans.
#[derive(Default)]
pub struct Frames {
    pub tick: Vec<f64>,
    pub extract: Vec<f64>,
    pub render: Vec<f64>,
    pub gpu: Vec<f64>,
    pub serial: Vec<f64>,
    pub overlapped: Vec<f64>,
}

/// Fails the bench when the scene is not the fight it claims to measure.
fn assert_fighting(engine: &mut Engine, when: &str) {
    let targeted = fighters_with_target(engine.world_mut());
    assert!(
        targeted >= MOST_FIGHTERS,
        "{when}: {targeted} fighters hold a target (at least {MOST_FIGHTERS})"
    );
    let (fighters_in, _) = in_view(engine);
    assert!(
        fighters_in >= MOST_FIGHTERS,
        "{when}: {fighters_in} fighters are in view (at least {MOST_FIGHTERS})"
    );
}

/// Every marching soldier (not a fighter), in id order.
pub fn marchers(engine: &mut Engine) -> Vec<EntityId> {
    let world = engine.world_mut();
    let fighting = fighters(world);
    soldiers(world)
        .into_iter()
        .filter(|id| fighting.binary_search(id).is_err())
        .collect()
}

/// Marchers that walk [`MARCH_MIN`] or less in any [`FIGHT_WATCH`]-frame window, from one path
/// length per marcher per frame.
fn stalls(steps: &[Vec<f32>]) -> usize {
    steps
        .iter()
        .filter(|path| {
            path.windows(FIGHT_WATCH)
                .any(|w| w.iter().sum::<f32>() <= MARCH_MIN)
        })
        .count()
}

pub fn xz(engine: &Engine, ids: &[EntityId]) -> Vec<[f32; 2]> {
    ids.iter()
        .map(|&id| {
            let t = engine
                .world()
                .get::<Transform>(id)
                .ok()
                .flatten()
                .expect("a Transform")
                .translation;
            [t[0], t[2]]
        })
        .collect()
}

/// The renderer and the rings a windowed game's draw path reuses every frame.
pub struct GameClock {
    gpu: Gpu,
    pub renderer: Renderer,
    size: FrameSize,
    ring: StreamReadback<FrameIndex>,
    timing: PassTimingRing<FrameIndex>,
}

impl GameClock {
    pub fn new(size: FrameSize) -> Result<GameClock, Diagnostic> {
        let gpu = Gpu::request()?;
        let renderer = Renderer::from_gpu(gpu.share()?)?;
        let ring = renderer.new_stream_readback(size)?;
        let timing = renderer.new_pass_timing_ring();
        Ok(GameClock {
            gpu,
            renderer,
            size,
            ring,
            timing,
        })
    }

    /// Renders with `engine`'s quality and anti-aliasing.
    pub fn set_quality_of(&mut self, engine: &Engine) {
        let setting = engine.quality();
        self.renderer.set_quality(setting.quality, setting.params);
        self.renderer.set_anti_aliasing(engine.anti_aliasing());
    }

    fn wait_for_gpu(&self) {
        self.gpu
            .device()
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("the GPU finishes");
    }

    /// The timing sample of the frame just rendered. The first collect submits its resolve, so a
    /// wait lets the map land before the next one.
    fn drain(&mut self) -> (FrameIndex, FrameTiming) {
        for _ in 0..3 {
            if let Some(sample) = self.renderer.collect_pass_timings(&mut self.timing) {
                return sample;
            }
            self.wait_for_gpu();
        }
        panic!("no pass timing sample after three collects");
    }
}

pub fn frame(engine: &mut Engine, clock: &mut GameClock, frames: &mut Frames) {
    let start = now();
    engine.advance_live();
    let tick = ms(lap(start));
    let start = now();
    let (scene, _) = engine.extract_present_scene().expect("extracts");
    let extract = ms(lap(start));
    let stamp = engine.frame();
    let start = now();
    clock
        .renderer
        .render_frame(
            &scene,
            clock.size,
            &mut clock.ring,
            stamp,
            Some(&mut clock.timing),
            FrameSinks {
                readback: false,
                present: None,
            },
        )
        .expect("renders");
    clock.wait_for_gpu();
    let render = ms(lap(start));
    let (got, sample) = clock.drain();
    assert_eq!(got, stamp, "the timing sample is this frame's");
    if let Some(gpu) = sample.frame_gpu_time_ms {
        frames.gpu.push(gpu);
    }
    frames.tick.push(tick);
    frames.extract.push(extract);
    frames.render.push(render);
    frames.serial.push(tick + extract + render);
    frames.overlapped.push((tick + extract).max(render));
}

fn frame_old_clock(engine: &mut Engine, renderer: &Renderer, size: FrameSize, frames: &mut Frames) {
    let start = now();
    engine.advance_live();
    let tick = ms(lap(start));
    let start = now();
    let (scene, _) = engine.extract_present_scene().expect("extracts");
    let extract = ms(lap(start));
    let start = now();
    let timings = renderer
        .dump_timings_json(&scene, size)
        .expect("renders with timings");
    let render = ms(lap(start));
    let timings: Value = serde_json::from_str(&timings).expect("timings JSON");
    if let Some(gpu) = timings.get("frame_gpu_time_ms").and_then(Value::as_f64) {
        frames.gpu.push(gpu);
    }
    frames.tick.push(tick);
    frames.extract.push(extract);
    frames.render.push(render);
    frames.serial.push(tick + extract + render);
    frames.overlapped.push((tick + extract).max(render));
}

fn warm(config: CrowdConfig) -> Engine {
    let mut engine = build(config);
    engine.set_render_size(WIDTH, HEIGHT);
    for _ in 0..WARMUP_TICKS {
        engine.advance_live();
    }
    engine
}

/// A part's median and p99 over its systems' per-frame sums.
fn part(report: &ProfileReport, systems: &[String]) -> Value {
    let samples = report
        .samples
        .as_ref()
        .expect("offline reports carry samples");
    let columns: Vec<&Vec<f64>> = systems
        .iter()
        .map(|name| {
            let at = samples
                .system_names
                .iter()
                .position(|s| s == name)
                .unwrap_or_else(|| panic!("no samples for `{name}`"));
            &samples.system_ms[at]
        })
        .collect();
    let frames = columns.first().map_or(0, |c| c.len());
    let sums: Vec<f64> = (0..frames)
        .map(|f| columns.iter().map(|c| c[f]).sum())
        .collect();
    let mut out = if sums.is_empty() {
        json!({})
    } else {
        let s = stats(&sums);
        json!({ "median_ms": s.p50, "p99_ms": s.p99 })
    };
    out["systems"] = json!(
        systems
            .iter()
            .map(|name| {
                let r = crate::bench_rows::row(report, name);
                json!({ "name": name, "median_ms": r.median, "p99_ms": r.p99 })
            })
            .collect::<Vec<_>>()
    );
    out
}

/// The per-part cost table read off one report.
fn costs(report: &ProfileReport) -> Value {
    let names: Vec<String> = report.sim.systems.iter().map(|s| s.name.clone()).collect();
    let named = |wanted: &[&str]| -> Vec<String> {
        wanted
            .iter()
            .filter(|w| names.iter().any(|n| n == *w))
            .map(|w| (*w).to_owned())
            .collect()
    };
    let physics: Vec<String> = names
        .iter()
        .filter(|n| n.starts_with("physics"))
        .cloned()
        .collect();
    let extract = report.sim.sequential.iter().find(|s| s.name == "extract");
    json!({
        "pathfinding_and_steering": part(report, &named(&["nav_update", "nav_steer", "spatial3d_rebuild"])),
        "motors": part(report, &named(&["crowd_move"])),
        "physics": part(report, &physics),
        "fighting": part(report, &named(&["crowd_fight", "crowd_march"])),
        "animation": { "skin_pose_median_ms": report.skin.as_ref().map(|s| s.pose_median_ms) },
        "extract": {
            "median_ms": extract.map(|e| e.median_ms),
            "p99_ms": extract.and_then(|e| e.tail.as_ref()).map(|t| t.p99_ms),
            "phases": report.extract.as_ref().map(|e| {
                e.phases
                    .iter()
                    .map(|p| json!({ "phase": p.phase, "median_ms": p.median_ms }))
                    .collect::<Vec<_>>()
            }),
        },
        "gpu": {
            "frame_median_ms": report.gpu.frame_median_ms,
            "frame_p99_ms": report.gpu.frame_tail.as_ref().map(|t| t.p99_ms),
            "passes": report.gpu.passes.iter().map(|p| json!({ "name": p.name, "median_ms": p.median_ms })).collect::<Vec<_>>(),
        },
    })
}

pub fn print_row(name: &str, samples: &[f64], with_share: bool) {
    if samples.is_empty() {
        println!("  {name:<14} (none)");
        return;
    }
    let s = stats(samples);
    let share = if with_share {
        format!("  <=16.7 ms {:.2}%", s.share * 100.0)
    } else {
        String::new()
    };
    println!(
        "  {name:<14} p50 {:>7.3}  p99 {:>7.3}  worst {:>7.3} ms{share}",
        s.p50, s.p99, s.worst
    );
}

fn print_costs(label: &str, costs: &Value) {
    println!("  costs, {label} (median / p99 ms):");
    for key in ["pathfinding_and_steering", "motors", "physics", "fighting"] {
        println!(
            "    {key:<25} {} / {}",
            costs[key]["median_ms"], costs[key]["p99_ms"]
        );
    }
    println!(
        "    {:<25} {}",
        "animation (skin median)", costs["animation"]["skin_pose_median_ms"]
    );
    println!(
        "    {:<25} {} / {}",
        "extract", costs["extract"]["median_ms"], costs["extract"]["p99_ms"]
    );
    println!(
        "    {:<25} {} / {}",
        "gpu frame", costs["gpu"]["frame_median_ms"], costs["gpu"]["frame_p99_ms"]
    );
}

#[test]
#[ignore = "release-mode GPU benchmark; run explicitly (see the module docs)"]
fn needs_gpu_crowd_pass_check() {
    let size = FrameSize::native(WIDTH, HEIGHT);
    let mut clock = match GameClock::new(size) {
        Ok(clock) => clock,
        Err(d) if ludion_core::require_gpu::is_no_adapter(std::slice::from_ref(&d)) => {
            eprintln!("SKIPPED crowd_pass_check: no GPU adapter");
            return;
        }
        Err(d) => panic!("renderer init failed: {d:?}"),
    };
    let threads = par::threads();

    let (frames, old, quality, all_report, fighters_report, (stalled, marching)) =
        par::with_threads(threads, || {
            let config = CrowdConfig::bench(Motors::All).fighting();
            let mut engine = warm(config);
            clock.set_quality_of(&engine);
            let quality = engine.quality().descriptor(engine.anti_aliasing());

            let mut uncounted = Frames::default();
            for _ in 0..UNCOUNTED_FRAMES {
                frame(&mut engine, &mut clock, &mut uncounted);
            }
            assert_fighting(&mut engine, "before measuring");
            let marching = marchers(&mut engine);
            let mut last = xz(&engine, &marching);
            let mut steps = vec![Vec::with_capacity(MEASURED_FRAMES); marching.len()];
            let mut frames = Frames::default();
            for _ in 0..MEASURED_FRAMES {
                frame(&mut engine, &mut clock, &mut frames);
                let now = xz(&engine, &marching);
                for ((path, a), b) in steps.iter_mut().zip(&last).zip(&now) {
                    let (dx, dz) = (b[0] - a[0], b[1] - a[1]);
                    path.push(ludion_core::math::sqrt(dx * dx + dz * dz));
                }
                last = now;
            }
            assert_fighting(&mut engine, "after measuring");
            let measured_hash = engine.world_hash().expect("hashes the world");
            let stalled = (stalls(&steps), marching.len());

            let all_report = profile_engine(
                &mut engine,
                "crowd fight, all motors".into(),
                PROFILE_FRAMES,
                PROFILE_WARMUP,
            )
            .expect("profiles the crowd");
            let mut fighters = warm(CrowdConfig::bench(Motors::Fighters).fighting());
            let fighters_report = profile_engine(
                &mut fighters,
                "crowd fight, fighter motors".into(),
                PROFILE_FRAMES,
                PROFILE_WARMUP,
            )
            .expect("profiles the crowd");

            let mut again = warm(config);
            let mut old_uncounted = Frames::default();
            for _ in 0..UNCOUNTED_FRAMES {
                frame_old_clock(&mut again, &clock.renderer, size, &mut old_uncounted);
            }
            assert_fighting(&mut again, "before the old clock");
            let mut old = Frames::default();
            for _ in 0..MEASURED_FRAMES {
                frame_old_clock(&mut again, &clock.renderer, size, &mut old);
            }
            assert_eq!(
                again.world_hash().expect("hashes the world"),
                measured_hash,
                "the old clock timed the same ticks as the pass check"
            );
            (frames, old, quality, all_report, fighters_report, stalled)
        });

    let release = !cfg!(debug_assertions);
    let serial = stats(&frames.serial);
    let verdict = if !release {
        "not valid: debug build"
    } else if serial.share >= PASS_SHARE {
        "pass"
    } else {
        "fail"
    };
    let all_costs = costs(&all_report);
    let fighters_costs = costs(&fighters_report);

    println!(
        "crowd bench: {} ({}), {threads} threads, {}, {WIDTH}x{HEIGHT}, {MEASURED_FRAMES} frames",
        clock.renderer.adapter_name(),
        clock.renderer.adapter_backend(),
        if release { "release" } else { "debug" },
    );
    print_row("serial", &frames.serial, true);
    print_row("overlapped", &frames.overlapped, true);
    print_row("tick", &frames.tick, false);
    print_row("extract", &frames.extract, false);
    print_row("render", &frames.render, false);
    print_row("gpu", &frames.gpu, false);
    println!("  old clock (dump_timings_json; never decides):");
    print_row("old serial", &old.serial, true);
    print_row("old overlapped", &old.overlapped, true);
    print_row("old tick", &old.tick, false);
    print_row("old extract", &old.extract, false);
    print_row("old render", &old.render, false);
    print_row("old gpu", &old.gpu, false);
    println!(
        "  verdict: {verdict} ({:.2}% of serial frames <= {FRAME_MS} ms, {:.0}% needed)",
        serial.share * 100.0,
        PASS_SHARE * 100.0
    );
    println!(
        "  stalls: {stalled} of {marching} marchers walked {MARCH_MIN} m or less in some \
         {FIGHT_WATCH}-frame window"
    );
    print_costs("all motors", &all_costs);
    print_costs("fighter motors", &fighters_costs);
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
        "frames": {
            "warmup_ticks": WARMUP_TICKS,
            "uncounted": UNCOUNTED_FRAMES,
            "measured": MEASURED_FRAMES,
            "profile": PROFILE_FRAMES,
            "profile_warmup": PROFILE_WARMUP,
        },
        "pass_check": {
            "verdict": verdict,
            "stalled_marchers": stalled,
            "marchers": marching,
            "stall_rule": format!("{MARCH_MIN} m or less in some {FIGHT_WATCH}-frame window of the measured frames"),
            "limit_ms": FRAME_MS,
            "share_needed": PASS_SHARE,
            "serial": stats_json(&frames.serial, true),
            "overlapped": stats_json(&frames.overlapped, true),
            "tick": stats_json(&frames.tick, false),
            "extract": stats_json(&frames.extract, false),
            "render": stats_json(&frames.render, false),
            "gpu": stats_json(&frames.gpu, false),
        },
        "old_clock": {
            "decides": false,
            "why": OLD_CLOCK_WHY,
            "serial": stats_json(&old.serial, true),
            "overlapped": stats_json(&old.overlapped, true),
            "tick": stats_json(&old.tick, false),
            "extract": stats_json(&old.extract, false),
            "render": stats_json(&old.render, false),
            "gpu": stats_json(&old.gpu, false),
        },
        "costs": { "all_motors": all_costs, "fighter_motors": fighters_costs },
        "reports": { "all_motors": all_report, "fighter_motors": fighters_report },
        "serial_leaves_out": LEAVES_OUT,
    });
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target")
        .join(format!("crowd-bench-{os}.json"));
    std::fs::write(
        &path,
        serde_json::to_string_pretty(&report).expect("serializes"),
    )
    .expect("writes the bench report");
    println!("  wrote {}", path.display());
}
