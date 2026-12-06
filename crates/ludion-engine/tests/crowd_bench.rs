//! The crowd fight bench: 500 fighters swinging in front of the close camera while 1,500 march, at
//! 1920 x 1080, on the bench config (the engine's nav defaults).
//!
//! **Pass check.** `profile_whole_frame` times each frame the way a game draws it: `tick`
//! (`advance_live`), `extract` (the scene at 1920 x 1080) and `render`, one `render_frame` with
//! reused textures and buffers and a GPU wait; with span timing on, every second frame also writes
//! pass timestamps, and comparing the halves' wait shows the timestamps' cost. Its `serial` and
//! `overlapped` composites, over the untimed frames only, and what each leaves out, are defined once
//! on `WholeFrameProfile`. The verdict is `check_budget` with `whole_frame_p99_ms = 16.7`: at least
//! 99% of untimed serial frames at or under 16.7 ms (nearest rank). `overlapped` is reported, never decides, and a failed verdict never
//! fails the test. The tick is split on the same clock into its systems plus the time before,
//! between and after them; `profile_engine`'s costs stay a separate run. Render is split into
//! prepare, encode, queue submit, wait (what the CPU still waits on the GPU after submit) and other;
//! prepare into its named phases, and a timed frame's wait into its GPU span and the queue latency
//! no pass covers. `nvidia-smi`, where it runs, samples the GPU's P-state and clocks once idle and
//! every 250 ms through the whole-frame loop, its warmup frames included. That power state is recorded as `gpu_state`: read it
//! before comparing two runs, since a different P-state moves wait and span.
//!
//! **Stalls.** An untimed twin engine repeats the same ticks and tracks how far each marcher walks;
//! a world hash proves it ran the ticks the pass check timed.
//!
//! **Costs.** `profile_engine` on the same engine, then on a fighters-only-motors engine, read into a
//! per-part table; the GPU frame cost is the report's frame span. `profile_engine` also hashes the
//! world and extracts again every tick, so its sim numbers never feed the pass check.
//!
//! **Motor budget.** The all-motors report is checked against `budgets/pinned-<box>-crowd-motors.toml`
//! when the platform is pinned and the file exists; over it fails the test.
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
use std::process::{Child, Command, Stdio};
use std::thread::JoinHandle;

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::par;
use ludion_engine::{
    Budget, CompositeTiming, Engine, ProfileReport, WholeFrameProfile, WholeFrameTiming,
    check_budget, profile_engine, profile_whole_frame,
};
use ludion_renderer::{Gpu, Renderer};
use serde_json::{Value, json};

use ludion_core::ids::EntityId;
use ludion_engine::Transform;

use crate::bench_rows::platform_budget;
use crate::crowd_driver::{CrowdConfig, Motors, build, soldiers};
use crate::crowd_scene::{
    FIGHT_WATCH, MARCH_MIN, MOST_FIGHTERS, fighters, fighters_with_target, in_view,
};

const SCHEMA_VERSION: u32 = 5;
pub const WIDTH: u32 = 1920;
pub const HEIGHT: u32 = 1080;
pub const WARMUP_TICKS: usize = 1200;
pub const UNCOUNTED_FRAMES: usize = 30;
const MEASURED_FRAMES: usize = 1200;
const PROFILE_FRAMES: u64 = 600;
const PROFILE_WARMUP: u64 = 60;
/// A 60 Hz frame, in milliseconds: the pass check's `whole_frame_p99_ms`.
pub const FRAME_MS: f64 = 16.7;
/// What the composites leave out, as the JSON says it; `WholeFrameProfile`'s doc is the authority.
pub const LEAVES_OUT: &str = "serial = tick + extract + render, waiting for the GPU every frame, \
    while a game overlaps CPU and GPU work; overlapped = max(tick + extract, render) estimates only \
    the sim/render-thread overlap and still adds render CPU and GPU time. Both leave out freeing the \
    scene, the window copy, the display wait, the presenter, input, audio and other programs \
    (WholeFrameProfile).";

/// The adapter's name and backend; `L2003` with no adapter.
pub fn adapter() -> Result<Value, Diagnostic> {
    let renderer = Renderer::from_gpu(Gpu::request()?.share()?)?;
    Ok(json!({ "name": renderer.adapter_name(), "backend": renderer.adapter_backend() }))
}

/// p50, p99 (nearest rank, as `TimingTail`) and worst of one column.
pub struct Stats {
    pub p50: f64,
    pub p99: f64,
    pub worst: f64,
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
    }
}

pub fn stats_json(samples: &[f64]) -> Value {
    if samples.is_empty() {
        return Value::Null;
    }
    let s = stats(samples);
    json!({ "p50_ms": s.p50, "p99_ms": s.p99, "worst_ms": s.worst, "n": samples.len() })
}

/// A composite read straight off the profile, with its share at or under [`FRAME_MS`].
fn composite_json(c: &CompositeTiming, share: f64, n: usize) -> Value {
    json!({
        "median_ms": c.median_ms,
        "p99_ms": c.tail.p99_ms,
        "worst_ms": c.tail.max_ms,
        "worst_frame": c.tail.max_frame,
        "n": n,
        "share_within_16_7_ms": share,
    })
}

/// The whole frame's composites and columns, as the bench JSON carries them.
pub fn whole_frame_json(whole: &WholeFrameProfile) -> Value {
    // The composites read untimed frames only, so `n` counts those.
    let serial_share = WholeFrameProfile::share_within(&whole.serial_ms(), FRAME_MS);
    let overlapped_share = WholeFrameProfile::share_within(&whole.overlapped_ms(), FRAME_MS);
    let n = whole.serial_ms().len();
    json!({
        "serial": composite_json(&whole.serial, serial_share, n),
        "overlapped": composite_json(&whole.overlapped, overlapped_share, n),
        "tick": stats_json(&whole.tick_ms),
        "extract": stats_json(&whole.extract_ms),
        "render": stats_json(&whole.render_ms),
        "tick_split": tick_split_json(whole),
        "render_split": {
            "prepare": stats_json(&whole.render_prepare_ms),
            "encode": stats_json(&whole.render_encode_ms),
            "queue_submit": stats_json(&whole.render_queue_submit_ms),
            "wait": stats_json(&whole.render_wait_ms),
            "other": stats_json(&whole.render_other_ms()),
            "prepare_phases": prepare_phases_json(whole),
            "prepare_other": stats_json(&whole.prepare_unattributed_ms()),
            "wait_untimed": stats_json(&wait_by_timing(whole, false)),
            "wait_timed": stats_json(&wait_by_timing(whole, true)),
            "gpu_span": stats_json(&somes(&whole.render_gpu_span_ms)),
            "queue_latency": stats_json(&somes(&whole.render_queue_latency_ms())),
        },
    })
}

/// Every prepare phase's time; no threshold.
fn prepare_phases_json(whole: &WholeFrameProfile) -> Value {
    whole
        .prepare_phase_names
        .iter()
        .zip(&whole.prepare_phase_ms)
        .filter(|(_, row)| !row.is_empty())
        .map(|(name, row)| {
            let s = stats(row);
            json!({ "name": name, "p50_ms": s.p50, "p99_ms": s.p99, "worst_ms": s.worst })
        })
        .collect()
}

/// The wait of the frames that wrote timestamps or of the others.
fn wait_by_timing(whole: &WholeFrameProfile, timed: bool) -> Vec<f64> {
    whole
        .render_wait_ms
        .iter()
        .enumerate()
        .filter(|(f, _)| whole.timed.get(*f).copied().unwrap_or(false) == timed)
        .map(|(_, ms)| *ms)
        .collect()
}

/// The sampled entries of an optional column.
pub fn somes(column: &[Option<f64>]) -> Vec<f64> {
    column.iter().flatten().copied().collect()
}

/// Every system's tick time and the remainder around them; no threshold.
fn tick_split_json(whole: &WholeFrameProfile) -> Value {
    let systems: Vec<Value> = whole
        .system_names
        .iter()
        .zip(&whole.system_ms)
        .map(|(name, row)| {
            let s = stats(row);
            json!({ "name": name, "p50_ms": s.p50, "p99_ms": s.p99, "worst_ms": s.worst })
        })
        .collect();
    json!({
        "systems": systems,
        "systems_sum": stats_json(&systems_sum_ms(whole)),
        "before_systems": stats_json(&whole.before_systems_ms),
        "between_systems": stats_json(&whole.between_systems_ms),
        "after_systems": stats_json(&whole.after_systems_ms),
        "unattributed": stats_json(&whole.unattributed_ms()),
    })
}

/// Per-frame sum of every system's tick time.
fn systems_sum_ms(whole: &WholeFrameProfile) -> Vec<f64> {
    (0..whole.tick_ms.len())
        .map(|f| whole.system_ms.iter().map(|row| row[f]).sum())
        .collect()
}

/// The tick's split: systems at p50 >= 0.05 ms or p99 >= 0.2 ms, worst p99 first, then the sum
/// of every system and the remainder.
fn print_tick_split(whole: &WholeFrameProfile) {
    println!("  tick split");
    let mut shown: Vec<(&str, &[f64], f64)> = whole
        .system_names
        .iter()
        .zip(&whole.system_ms)
        .filter(|(_, row)| !row.is_empty())
        .filter_map(|(name, row)| {
            let s = stats(row);
            (s.p50 >= 0.05 || s.p99 >= 0.2).then_some((name.as_str(), row.as_slice(), s.p99))
        })
        .collect();
    shown.sort_by(|a, b| b.2.total_cmp(&a.2));
    for (name, row, _) in shown {
        print_row(&format!("  {name}"), row);
    }
    print_row("  systems sum", &systems_sum_ms(whole));
    print_row("  before", &whole.before_systems_ms);
    print_row("  between", &whole.between_systems_ms);
    print_row("  after", &whole.after_systems_ms);
    print_row("  unattributed", &whole.unattributed_ms());
}

/// The prepare split: phases at p50 >= 0.02 ms or p99 >= 0.1 ms, worst p99 first, then the
/// prepare time outside them.
fn print_prepare_split(whole: &WholeFrameProfile) {
    let mut shown: Vec<(&str, &[f64], f64)> = whole
        .prepare_phase_names
        .iter()
        .zip(&whole.prepare_phase_ms)
        .filter(|(_, row)| !row.is_empty())
        .filter_map(|(name, row)| {
            let s = stats(row);
            (s.p50 >= 0.02 || s.p99 >= 0.1).then_some((name.as_str(), row.as_slice(), s.p99))
        })
        .collect();
    shown.sort_by(|a, b| b.2.total_cmp(&a.2));
    for (name, row, _) in shown {
        print_row(&format!("    {name}"), row);
    }
    print_row("    prepare other", &whole.prepare_unattributed_ms());
}

fn print_row(name: &str, samples: &[f64]) {
    if samples.is_empty() {
        println!("  {name:<26} (none)");
        return;
    }
    let s = stats(samples);
    println!(
        "  {name:<26} p50 {:>7.3}  p99 {:>7.3}  worst {:>7.3} ms",
        s.p50, s.p99, s.worst
    );
}

fn print_composite(name: &str, c: &CompositeTiming, share: f64) {
    println!(
        "  {name:<26} med {:>7.3}  p99 {:>7.3}  worst {:>7.3} ms (frame {})  <=16.7 ms {:.2}%",
        c.median_ms,
        c.tail.p99_ms,
        c.tail.max_ms,
        c.tail.max_frame,
        share * 100.0
    );
}

/// The whole frame's rows: both composites, then tick, extract and render, each split.
pub fn print_whole_frame(whole: &WholeFrameProfile) {
    print_composite(
        "serial",
        &whole.serial,
        WholeFrameProfile::share_within(&whole.serial_ms(), FRAME_MS),
    );
    print_composite(
        "overlapped",
        &whole.overlapped,
        WholeFrameProfile::share_within(&whole.overlapped_ms(), FRAME_MS),
    );
    print_row("tick", &whole.tick_ms);
    print_tick_split(whole);
    print_row("extract", &whole.extract_ms);
    print_row("render", &whole.render_ms);
    print_row("  prepare", &whole.render_prepare_ms);
    print_prepare_split(whole);
    print_row("  encode", &whole.render_encode_ms);
    print_row("  queue submit", &whole.render_queue_submit_ms);
    print_row("  wait", &whole.render_wait_ms);
    print_row("    wait (untimed frames)", &wait_by_timing(whole, false));
    print_row("    wait (timed frames)", &wait_by_timing(whole, true));
    print_row("    gpu span", &somes(&whole.render_gpu_span_ms));
    print_row(
        "    queue latency",
        &somes(&whole.render_queue_latency_ms()),
    );
    print_row("  other", &whole.render_other_ms());
}

/// The `nvidia-smi` query the GPU state sampler runs: P-state, graphics and memory clocks (MHz),
/// utilization (%) and memory used (MiB).
const GPU_QUERY: [&str; 2] = [
    "--query-gpu=pstate,clocks.gr,clocks.mem,utilization.gpu,memory.used",
    "--format=csv,noheader,nounits",
];

/// A running `nvidia-smi` sampler. Dropping it kills and reaps the child on every exit path; its
/// stdout is read on a thread so a full pipe never blocks the sampler or the bench.
pub struct GpuSampler {
    child: Option<Child>,
    reader: Option<JoinHandle<Vec<String>>>,
}

impl GpuSampler {
    /// Starts sampling every 250 ms; `None` when `nvidia-smi` cannot be spawned.
    pub fn start() -> Option<Self> {
        let mut child = Command::new("nvidia-smi")
            .args(GPU_QUERY)
            .arg("-lms")
            .arg("250")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let stdout = child.stdout.take()?;
        let reader = std::thread::spawn(move || {
            use std::io::BufRead;
            std::io::BufReader::new(stdout)
                .lines()
                .map_while(Result::ok)
                .collect()
        });
        Some(Self {
            child: Some(child),
            reader: Some(reader),
        })
    }

    /// Stops the sampler and returns every line it printed.
    pub fn finish(mut self) -> Vec<String> {
        self.stop();
        self.reader
            .take()
            .and_then(|reader| reader.join().ok())
            .unwrap_or_default()
    }

    fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for GpuSampler {
    fn drop(&mut self) {
        self.stop();
    }
}

/// One idle `nvidia-smi` sample; empty when it cannot run.
pub fn gpu_state_once() -> Vec<String> {
    Command::new("nvidia-smi")
        .args(GPU_QUERY)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| {
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// min, p50 and max of one sampled column; null when empty.
fn range_json(values: &[f64]) -> Value {
    if values.is_empty() {
        return Value::Null;
    }
    let s = stats(values);
    let min = values.iter().copied().fold(f64::INFINITY, f64::min);
    json!({ "min": min, "p50": s.p50, "max": s.worst })
}

/// The sampled GPU state: P-state counts and clock, utilization and memory ranges; null with no
/// parsable line.
pub fn gpu_state_json(lines: &[String]) -> Value {
    let mut pstates: std::collections::BTreeMap<String, usize> = Default::default();
    let mut columns: [Vec<f64>; 4] = Default::default();
    let mut samples = 0;
    for line in lines {
        let fields: Vec<&str> = line.split(',').map(str::trim).collect();
        let Some((pstate, rest)) = fields.split_first() else {
            continue;
        };
        if !pstate.starts_with('P') {
            continue;
        }
        samples += 1;
        *pstates.entry((*pstate).to_owned()).or_default() += 1;
        for (column, field) in columns.iter_mut().zip(rest) {
            if let Ok(value) = field.parse::<f64>() {
                column.push(value);
            }
        }
    }
    if samples == 0 {
        return Value::Null;
    }
    let [graphics, memory, utilization, used] = &columns;
    json!({
        "samples": samples,
        "pstates": pstates,
        "graphics_mhz": range_json(graphics),
        "memory_mhz": range_json(memory),
        "utilization_pct": range_json(utilization),
        "memory_used_mib": range_json(used),
    })
}

/// One printed line for a [`gpu_state_json`] value.
pub fn print_gpu_state(label: &str, state: &Value) {
    if state.is_null() {
        println!("  {label}: not sampled");
        return;
    }
    println!(
        "  {label}: {} samples, pstates {}, graphics {} MHz, memory {} MHz, utilization {} %",
        state["samples"],
        state["pstates"],
        state["graphics_mhz"],
        state["memory_mhz"],
        state["utilization_pct"],
    );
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
    let adapter = match adapter() {
        Ok(adapter) => adapter,
        Err(d) if ludion_core::require_gpu::is_no_adapter(std::slice::from_ref(&d)) => {
            eprintln!("SKIPPED crowd_pass_check: no GPU adapter");
            return;
        }
        Err(d) => panic!("renderer init failed: {d:?}"),
    };
    let threads = par::threads();

    let (whole, quality, all_report, fighters_report, (stalled, marching), (gpu_idle, gpu_state)) =
        par::with_threads(threads, || {
            let gpu_idle = gpu_state_json(&gpu_state_once());
            let config = CrowdConfig::bench(Motors::All).fighting();
            let mut engine = warm(config);
            let quality = engine.quality().descriptor(engine.anti_aliasing());
            let sampler = GpuSampler::start();
            // Span timing on: alternate frames give the GPU span; the composites and the verdict
            // read the untimed frames only.
            let whole = profile_whole_frame(
                &mut engine,
                MEASURED_FRAMES as u64,
                UNCOUNTED_FRAMES as u64,
                WholeFrameTiming::Span,
            )
            .expect("times the crowd")
            .expect("an adapter renders the crowd");
            let gpu_state = gpu_state_json(&sampler.map(GpuSampler::finish).unwrap_or_default());
            assert_fighting(&mut engine, "after measuring");
            let measured_hash = engine.world_hash().expect("hashes the world");

            // Stalls on an untimed twin: ticks are deterministic, so it walks the same frames.
            let mut twin = warm(config);
            for _ in 0..UNCOUNTED_FRAMES {
                twin.advance_live();
            }
            assert_fighting(&mut twin, "before measuring");
            let marching = marchers(&mut twin);
            let mut last = xz(&twin, &marching);
            let mut steps = vec![Vec::with_capacity(MEASURED_FRAMES); marching.len()];
            for _ in 0..MEASURED_FRAMES {
                twin.advance_live();
                let now = xz(&twin, &marching);
                for ((path, a), b) in steps.iter_mut().zip(&last).zip(&now) {
                    let (dx, dz) = (b[0] - a[0], b[1] - a[1]);
                    path.push(ludion_core::math::sqrt(dx * dx + dz * dz));
                }
                last = now;
            }
            assert_eq!(
                twin.world_hash().expect("hashes the world"),
                measured_hash,
                "the stall twin ran the ticks the pass check timed"
            );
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
            (
                whole,
                quality,
                all_report,
                fighters_report,
                stalled,
                (gpu_idle, gpu_state),
            )
        });

    let release = !cfg!(debug_assertions);
    let budget = Budget {
        whole_frame_p99_ms: Some(FRAME_MS),
        ..Budget::default()
    };
    let mut verdict_report = all_report.clone();
    verdict_report.whole_frame = Some(whole.clone());
    let over = check_budget(&verdict_report, &budget);
    assert!(
        over.iter().all(|d| d.code == code::BUDGET_EXCEEDED),
        "the pass check measured the whole frame: {over:?}"
    );
    let verdict = if !release {
        "not valid: debug build"
    } else if over.is_empty() {
        "pass"
    } else {
        "fail"
    };
    let all_costs = costs(&all_report);
    let fighters_costs = costs(&fighters_report);

    println!(
        "crowd bench: {} ({}), {threads} threads, {}, {WIDTH}x{HEIGHT}, {MEASURED_FRAMES} frames",
        adapter["name"].as_str().unwrap_or_default(),
        adapter["backend"].as_str().unwrap_or_default(),
        if release { "release" } else { "debug" },
    );
    print_whole_frame(&whole);
    print_gpu_state("gpu state, idle", &gpu_idle);
    print_gpu_state("gpu state", &gpu_state);
    println!(
        "  verdict: {verdict} (whole_frame_p99_ms = {FRAME_MS}; {:.2}% of serial frames <= {FRAME_MS} ms)",
        WholeFrameProfile::share_within(&whole.serial_ms(), FRAME_MS) * 100.0,
    );
    for d in &over {
        println!("    {}: {}", d.code, d.message);
    }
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
        "adapter": adapter,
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
            "budget": { "whole_frame_p99_ms": FRAME_MS },
            "diagnostics": over.iter().map(|d| json!({ "code": d.code.to_string(), "message": d.message })).collect::<Vec<_>>(),
            "stalled_marchers": stalled,
            "marchers": marching,
            "stall_rule": format!("{MARCH_MIN} m or less in some {FIGHT_WATCH}-frame window of the measured frames"),
            "limit_ms": FRAME_MS,
            "whole_frame": whole_frame_json(&whole),
        },
        "gpu_state_idle": gpu_idle,
        "gpu_state": gpu_state,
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

    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../budgets");
    let Ok(platform) = ludion_testkit::platform_dir() else {
        println!("  no pinned platform here; the motor budget check is skipped");
        return;
    };
    let Some(budget) = platform_budget(&dir, platform, "crowd-motors") else {
        println!("  no crowd-motors budget for {platform}; the motor budget check is skipped");
        return;
    };
    assert_eq!(
        all_report.sim.threads, budget.threads,
        "the motor budget was calibrated at another thread count (L4020)"
    );
    let over = check_budget(&all_report, &budget);
    assert!(over.is_empty(), "over the crowd-motors budget: {over:?}");
    println!("  motor budget: pass");
}
