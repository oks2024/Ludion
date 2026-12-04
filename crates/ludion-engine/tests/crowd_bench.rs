//! The crowd fight bench: 500 fighters swinging in front of the close camera while 1,500 march, at
//! 1920 x 1080, on the bench config (the engine's nav defaults).
//!
//! **Pass check.** `profile_whole_frame` times each frame the way a game draws it: `tick`
//! (`advance_live`), `extract` (the scene at 1920 x 1080) and `render`, one `render_frame` with
//! reused textures and buffers, no timestamp writes, and a GPU wait. Its `serial` and `overlapped`
//! composites, and what each leaves out, are defined once on `WholeFrameProfile`. The verdict is
//! `check_budget` with `whole_frame_p99_ms = 16.7`: at least 99% of serial frames at or under
//! 16.7 ms (nearest rank). `overlapped` is reported, never decides, and a failed verdict never
//! fails the test. The tick is split on the same clock into its systems plus the time before,
//! between and after them; `profile_engine`'s costs stay a separate run. Render is split into
//! prepare, encode, queue submit, wait (what the CPU still waits on the GPU after submit) and other.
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

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::par;
use ludion_engine::{
    Budget, CompositeTiming, Engine, ProfileReport, WholeFrameProfile, check_budget,
    profile_engine, profile_whole_frame,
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

const SCHEMA_VERSION: u32 = 4;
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

fn stats_json(samples: &[f64]) -> Value {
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
    let serial_share = WholeFrameProfile::share_within(&whole.serial_ms(), FRAME_MS);
    let overlapped_share = WholeFrameProfile::share_within(&whole.overlapped_ms(), FRAME_MS);
    let n = whole.frames.len();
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
        },
    })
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
    print_row("  encode", &whole.render_encode_ms);
    print_row("  queue submit", &whole.render_queue_submit_ms);
    print_row("  wait", &whole.render_wait_ms);
    print_row("  other", &whole.render_other_ms());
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

    let (whole, quality, all_report, fighters_report, (stalled, marching)) =
        par::with_threads(threads, || {
            let config = CrowdConfig::bench(Motors::All).fighting();
            let mut engine = warm(config);
            let quality = engine.quality().descriptor(engine.anti_aliasing());
            let whole =
                profile_whole_frame(&mut engine, MEASURED_FRAMES as u64, UNCOUNTED_FRAMES as u64)
                    .expect("times the crowd")
                    .expect("an adapter renders the crowd");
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
            (whole, quality, all_report, fighters_report, stalled)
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
