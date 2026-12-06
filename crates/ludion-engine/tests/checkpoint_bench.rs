//! The checkpoint cost bench (`Plan/checkpoints.md` Wave 4b): what one capture and one restore cost on
//! two arms, run one after the other in a single test.
//!
//! - **Box.** A 5 000-entity slice greybox with physics (an external game's request 0012 §6: capture <= 4 ms,
//!   restore <= 50 ms): a static floor, 400 resting rigid boxes, 600 static box colliders and 4 000
//!   non-physics props, each carrying a `Guard` (a squad/AI blackboard stand-in) that a system mutates
//!   every tick.
//! - **Crowd.** The 2 000-soldier fight of `crowd_bench.rs`, warmed 1 200 ticks before the first cycle.
//!
//! A `Checkpoints` request made during tick N is drained in the same `advance_live()` call, so the bench
//! times whole `advance_live()` calls from outside the engine and subtracts the frame before: on a cycle
//! of 8 frames a director captures at offset 2 and restores at offset 6, so
//! `capture = t(2) - t(1)` and `restore = t(6) - t(5)`. The post-restore column is the frame after the
//! restore minus the plain frame, `t(7) - t(1)`: the rebuild cost that lands on the next tick.
//!
//! A [`RestoreObserver`] attached after warm-up stamps every phase of the restore; the bench prints each
//! phase's median and max over the cycles, the median of the per-restore phase sums, and `outside
//! phases`, the median of what the restore frame cost beyond them. The observer only reads the clock; it
//! leaves the world and its hash alone.
//!
//! Ignored by default so CI stays fast; run it explicitly, in release:
//!
//! ```text
//! cargo test -p ludion-engine --release --test it -- checkpoint_bench --ignored --nocapture
//! ```
//!
//! **Budget file.** It gates the **box** arm's medians against `budgets/checkpoints-<os>.toml` (own
//! schema, the request's fixed targets) when the file exists; the crowd arm has no budget. The
//! wall-clock spans are observation-only and never feed sim state.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ludion_core::par;
use ludion_ecs::{SystemCtx, World};
use ludion_engine::restore_observer::{RestoreObserver, RestorePhase};
use ludion_engine::{CheckpointConfig, Checkpoints, Engine, RestoreOutcome};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::crowd_bench::WARMUP_TICKS;
use crate::crowd_driver::{
    CrowdConfig, CrowdFighter, CrowdMarch, Motors, builder, scene as crowd_text,
};

const THREADS: usize = 8;
const CYCLE: u64 = 8;
const CAPTURE_AT: u64 = 2;
const RESTORE_AT: u64 = 6;
const WARMUP_CYCLES: usize = 3;
const CYCLES: usize = 40;
const BODIES: usize = 400;
const STATICS: usize = 600;
const PROPS: usize = 4000;

/// The per-entity state a squad/AI blackboard would hold.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
struct Guard {
    hp: f32,
    state: u8,
    timer: u32,
    target: Option<[f32; 3]>,
}

#[derive(Clone, Copy)]
struct Scale {
    bodies: usize,
    statics: usize,
    props: usize,
}

const FULL: Scale = Scale {
    bodies: BODIES,
    statics: STATICS,
    props: PROPS,
};

const SMALL: Scale = Scale {
    bodies: 8,
    statics: 8,
    props: 40,
};

#[allow(clippy::disallowed_methods)]
fn now() -> Instant {
    Instant::now()
}

#[allow(clippy::disallowed_methods)]
fn lap(start: Instant) -> Duration {
    start.elapsed()
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1_000.0
}

fn median_f64(mut s: Vec<f64>) -> f64 {
    s.sort_unstable_by(f64::total_cmp);
    let mid = s.len() / 2;
    if s.len() % 2 == 1 {
        s[mid]
    } else {
        (s[mid - 1] + s[mid]) / 2.0
    }
}

fn median_ms(samples: &[Duration]) -> f64 {
    median_f64(samples.iter().copied().map(ms).collect())
}

fn max_ms(samples: &[Duration]) -> f64 {
    samples.iter().copied().max().map_or(0.0, ms)
}

fn translation(pad: &str, at: [f32; 3]) -> String {
    format!(
        "{pad}Transform:\n{pad}  translation:\n{pad}    - {:?}\n{pad}    - {:?}\n{pad}    - {:?}\n",
        at[0], at[1], at[2]
    )
}

fn collider(half: [f32; 3], body: &str) -> String {
    format!(
        "      Collider:\n        shape:\n          box:\n            half_extents:\n              - {:?}\n              - {:?}\n              - {:?}\n        body:{body}\n",
        half[0], half[1], half[2]
    )
}

fn scene(scale: Scale) -> String {
    let mut out = String::from("format: 1\nseed: 1\nphysics:\n  space: free\nentities:\n");
    let mut add = |name: String, components: String| {
        out += &format!("  - name: {name}\n    components:\n{components}");
    };
    add(
        "floor".into(),
        translation("      ", [0.0, -0.5, 0.0]) + &collider([400.0, 0.5, 400.0], " static"),
    );
    let side = scale.bodies.isqrt().max(1);
    for i in 0..scale.bodies {
        let at = [(i % side) as f32 * 1.5, 0.5, (i / side) as f32 * 1.5];
        add(
            format!("body{i}"),
            translation("      ", at)
                + &collider([0.5, 0.5, 0.5], "\n          rigid:\n            mass: 1.0"),
        );
    }
    let side = scale.statics.isqrt().max(1);
    for i in 0..scale.statics {
        let at = [(i % side) as f32 * 2.0, 1.0, 60.0 + (i / side) as f32 * 2.0];
        add(
            format!("wall{i}"),
            translation("      ", at) + &collider([0.75, 1.0, 0.75], " static"),
        );
    }
    let side = scale.props.isqrt().max(1);
    for i in 0..scale.props {
        let at = [
            (i % side) as f32 * 1.0,
            0.0,
            -60.0 - (i / side) as f32 * 1.0,
        ];
        add(
            format!("prop{i}"),
            translation("      ", at)
                + &format!(
                    "      Guard:\n        hp: 100.0\n        state: {}\n        timer: {i}\n        target:\n          - 1.0\n          - 0.0\n          - {:?}\n",
                    i % 4,
                    i as f32
                ),
        );
    }
    out
}

fn guard_tick(world: &mut World, _ctx: &SystemCtx) {
    for (g,) in world.query::<(&mut Guard,)>() {
        g.timer = g.timer.wrapping_add(1);
    }
}

/// Captures at offset `CAPTURE_AT` of every `CYCLE` frames and restores at `RESTORE_AT`.
fn director(world: &mut World, ctx: &SystemCtx) {
    let checkpoints = world.resource_mut::<Checkpoints>().unwrap();
    match ctx.frame.as_u64() % CYCLE {
        CAPTURE_AT => checkpoints.capture("cp"),
        RESTORE_AT => checkpoints.restore("cp"),
        _ => {}
    }
}

fn engine(scale: Scale) -> Engine {
    let mut engine = Engine::builder()
        .checkpoints(CheckpointConfig::default())
        .components(|r| r.register::<Guard>("Guard"))
        .system("guard_tick", guard_tick)
        .system("director", director)
        .build()
        .expect("boots");
    engine.load_inline_scene(&scene(scale)).expect("loads");
    engine
}

/// The box world's content hash: a restore moves the clock and store terms of `world_hash` on purpose.
fn box_hash(engine: &Engine) -> u64 {
    crate::checkpoints::content_hash(engine, |r| r.register::<Guard>("Guard")).as_u64()
}

/// Like `director`, but idle through the crowd's warm-up: a restore rewinds the fight four ticks, so
/// restoring during warm-up would warm it at half speed. `WARMUP_TICKS` is a multiple of `CYCLE`,
/// so the offsets stay aligned with `frame % CYCLE`.
fn crowd_director(world: &mut World, ctx: &SystemCtx) {
    if ctx.frame.as_u64() < WARMUP_TICKS as u64 {
        return;
    }
    director(world, ctx);
}

/// The crowd fight with checkpoints on, warmed up.
fn crowd_engine() -> Engine {
    let config = CrowdConfig::bench(Motors::All).fighting();
    let mut engine = builder(config)
        .checkpoints(CheckpointConfig::default())
        .system("crowd_director", crowd_director)
        .build()
        .expect("the crowd engine builds");
    engine
        .load_inline_scene(&crowd_text(config))
        .expect("the crowd scene loads");
    for _ in 0..WARMUP_TICKS {
        engine.advance_live();
    }
    engine
}

fn crowd_hash(engine: &Engine) -> u64 {
    crate::checkpoints::content_hash(engine, |r| {
        r.register::<CrowdMarch>("CrowdMarch")?;
        r.register::<CrowdFighter>("CrowdFighter")
    })
    .as_u64()
}

/// What the recorder saw since the last `take`: each phase's summed time and the order of brackets.
#[derive(Default)]
struct Taken {
    sums: [Duration; RestorePhase::ALL.len()],
    begun: Vec<RestorePhase>,
    ended: Vec<RestorePhase>,
    open: Option<(RestorePhase, Instant)>,
}

/// A [`RestoreObserver`] that times each phase with the wall clock.
#[derive(Clone, Default)]
struct PhaseRecorder(Arc<Mutex<Taken>>);

impl PhaseRecorder {
    fn take(&self) -> Taken {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
}

impl RestoreObserver for PhaseRecorder {
    fn begin(&mut self, phase: RestorePhase) {
        let mut seen = self.0.lock().unwrap();
        assert!(
            seen.open.is_none(),
            "{} began inside another phase",
            phase.name()
        );
        seen.begun.push(phase);
        seen.open = Some((phase, now()));
    }

    fn end(&mut self, phase: RestorePhase) {
        let mut seen = self.0.lock().unwrap();
        let Some((open, start)) = seen.open.take() else {
            panic!("{} ended without beginning", phase.name());
        };
        assert_eq!(open, phase, "{} ended while another was open", phase.name());
        seen.sums[phase as usize] += lap(start);
        seen.ended.push(phase);
    }
}

/// One cycle's frame durations, the hashes right after the capture and restore frames, and the
/// restore frame's phases when a recorder is attached.
struct Cycle {
    frames: [Duration; CYCLE as usize],
    captured: u64,
    restored: u64,
    restore_phases: Option<Taken>,
}

type Hash = fn(&Engine) -> u64;

fn run_cycle(engine: &mut Engine, hash: Option<Hash>, recorder: Option<&PhaseRecorder>) -> Cycle {
    let mut frames = [Duration::ZERO; CYCLE as usize];
    let (mut captured, mut restored) = (0, 0);
    let mut restore_phases = None;
    let hash = |engine: &Engine| hash.map_or(0, |hash| hash(engine));
    for (offset, slot) in frames.iter_mut().enumerate() {
        let start = now();
        engine.advance_live();
        *slot = lap(start);
        if let Some(recorder) = recorder {
            let taken = recorder.take();
            if offset as u64 == RESTORE_AT {
                let lookups = taken
                    .begun
                    .iter()
                    .filter(|p| **p == RestorePhase::Lookup)
                    .count();
                assert_eq!(lookups, 1, "exactly one restore on the restore frame");
                assert!(
                    taken.open.is_none(),
                    "a phase is still open after the restore"
                );
                restore_phases = Some(taken);
            } else {
                assert!(
                    taken.begun.is_empty(),
                    "restore phases arrived on frame offset {offset}"
                );
            }
        }
        match offset as u64 {
            CAPTURE_AT => {
                assert!(
                    engine
                        .world()
                        .resource::<Checkpoints>()
                        .unwrap()
                        .slot("cp")
                        .is_some(),
                    "the slot exists after the capture frame"
                );
                captured = hash(engine);
            }
            RESTORE_AT => {
                assert!(
                    matches!(
                        engine.world().resource::<Checkpoints>().unwrap().last_restore(),
                        Some(RestoreOutcome::Restored { name, .. }) if name == "cp"
                    ),
                    "the restore ran"
                );
                restored = hash(engine);
            }
            _ => {}
        }
    }
    Cycle {
        frames,
        captured,
        restored,
        restore_phases,
    }
}

/// Every cycle's hash pair after `cycles` cycles at `threads`. With `observe`, a recorder is attached
/// and every restore must bracket all 16 phases once, in order.
fn hash_trace(scale: Scale, threads: usize, cycles: usize, observe: bool) -> Vec<(u64, u64)> {
    par::with_threads(threads, || {
        let mut engine = engine(scale);
        let recorder = observe.then(PhaseRecorder::default);
        if let Some(recorder) = &recorder {
            engine.set_restore_observer(Some(Box::new(recorder.clone())));
        }
        (0..cycles)
            .map(|_| {
                let c = run_cycle(&mut engine, Some(box_hash), recorder.as_ref());
                assert_eq!(c.captured, c.restored, "a restore changed the world");
                if let Some(taken) = c.restore_phases {
                    assert_eq!(taken.begun, RestorePhase::ALL, "phases begin in path order");
                    assert_eq!(taken.ended, RestorePhase::ALL, "every phase ends, in order");
                }
                (c.captured, c.restored)
            })
            .collect()
    })
}

#[test]
fn checkpoint_bench_smoke() {
    let one = hash_trace(SMALL, 1, 3, false);
    let eight = hash_trace(SMALL, THREADS, 3, false);
    assert_eq!(one, eight, "1 and {THREADS} threads trace the same hashes");
    assert_eq!(
        hash_trace(SMALL, THREADS, 3, true),
        eight,
        "an attached restore observer leaves the hash trace unchanged"
    );
}

/// One bench arm: how to build its warmed engine and hash its world, if the hash can cover it.
struct Arm {
    label: &'static str,
    build: fn() -> Engine,
    hash: Option<Hash>,
}

const BOX_ARM: Arm = Arm {
    label: "box (400 rigid, 600 static, 4000 props)",
    build: || engine(FULL),
    hash: Some(box_hash),
};

const CROWD_ARM: Arm = Arm {
    label: "crowd (2000 soldiers fighting)",
    build: crowd_engine,
    hash: Some(crowd_hash),
};

/// One arm's samples, one per measured cycle.
struct ArmResult {
    entities: usize,
    capture: Vec<Duration>,
    restore: Vec<Duration>,
    plain: Vec<Duration>,
    /// `t(RESTORE_AT + 1) - t(CAPTURE_AT - 1)`: the rebuild cost that lands on the next tick.
    post_restore: Vec<Duration>,
    /// Each restore's per-phase sums, indexed as `RestorePhase::ALL`.
    phases: Vec<[Duration; RestorePhase::ALL.len()]>,
}

fn measure(arm: &Arm) -> ArmResult {
    let mut engine = (arm.build)();
    let entities = engine.world().entities().count();
    for _ in 0..WARMUP_CYCLES {
        run_cycle(&mut engine, arm.hash, None);
    }
    let recorder = PhaseRecorder::default();
    engine.set_restore_observer(Some(Box::new(recorder.clone())));
    let mut result = ArmResult {
        entities,
        capture: Vec::new(),
        restore: Vec::new(),
        plain: Vec::new(),
        post_restore: Vec::new(),
        phases: Vec::new(),
    };
    for _ in 0..CYCLES {
        let c = run_cycle(&mut engine, arm.hash, Some(&recorder));
        assert_eq!(c.captured, c.restored, "a restore changed the world");
        let at = |i: u64| c.frames[i as usize];
        result
            .capture
            .push(at(CAPTURE_AT).saturating_sub(at(CAPTURE_AT - 1)));
        result
            .restore
            .push(at(RESTORE_AT).saturating_sub(at(RESTORE_AT - 1)));
        result.plain.push(at(CAPTURE_AT - 1));
        result
            .post_restore
            .push(at(RESTORE_AT + 1).saturating_sub(at(CAPTURE_AT - 1)));
        result
            .phases
            .push(c.restore_phases.expect("a recorder is attached").sums);
    }
    engine.set_restore_observer(None);
    result
}

fn print_arm(arm: &Arm, r: &ArmResult) {
    println!(
        "checkpoint bench, {}: {} entities, {THREADS} threads, {CYCLES} cycles (indicative unless run on a pinned box)",
        arm.label, r.entities
    );
    for (name, samples) in [("capture", &r.capture), ("restore", &r.restore)] {
        println!(
            "  {name}: median {:.3} ms, max {:.3} ms, n {}",
            median_ms(samples),
            max_ms(samples),
            samples.len()
        );
    }
    println!("  plain frame: median {:.3} ms", median_ms(&r.plain));
    println!(
        "  post-restore tick delta: median {:.3} ms, max {:.3} ms",
        median_ms(&r.post_restore),
        max_ms(&r.post_restore)
    );
    for phase in RestorePhase::ALL {
        let samples: Vec<Duration> = r.phases.iter().map(|sums| sums[phase as usize]).collect();
        println!(
            "    {:<12} median {:.3} ms, max {:.3} ms",
            phase.name(),
            median_ms(&samples),
            max_ms(&samples)
        );
    }
    let sums: Vec<Duration> = r.phases.iter().map(|sums| sums.iter().sum()).collect();
    println!(
        "    phases sum (median of per-restore sums) {:.3} ms",
        median_ms(&sums)
    );
    let outside = r
        .restore
        .iter()
        .zip(&sums)
        .map(|(frame, sum)| ms(*frame) - ms(*sum));
    println!(
        "    outside phases (median) {:.3} ms",
        median_f64(outside.collect())
    );
}

/// The gate's own schema: the request's fixed targets, read from `budgets/checkpoints-<os>.toml`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CheckpointBudget {
    threads: usize,
    capture_ms: f64,
    restore_ms: f64,
}

#[test]
#[ignore = "release-mode benchmark; run explicitly (see the module docs)"]
fn checkpoint_bench() {
    let (boxes, crowd) = par::with_threads(THREADS, || (measure(&BOX_ARM), measure(&CROWD_ARM)));
    print_arm(&BOX_ARM, &boxes);
    print_arm(&CROWD_ARM, &crowd);
    let (capture, restore) = (boxes.capture, boxes.restore);

    let Ok(platform) = ludion_testkit::platform_dir() else {
        println!("no pinned platform here; the budget check is skipped");
        return;
    };
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../budgets")
        .join(format!("checkpoints-{platform}.toml"));
    let Ok(text) = std::fs::read_to_string(&file) else {
        println!("no {} (owed: the pinned run measures it)", file.display());
        return;
    };
    let budget: CheckpointBudget = toml::from_str(&text).expect("the budget file parses");
    assert_eq!(
        budget.threads, THREADS,
        "the budget was calibrated at another thread count"
    );
    let (capture, restore) = (median_ms(&capture), median_ms(&restore));
    assert!(
        capture <= budget.capture_ms,
        "capture median {capture:.3} ms is over {} ms ({})",
        budget.capture_ms,
        file.display()
    );
    assert!(
        restore <= budget.restore_ms,
        "restore median {restore:.3} ms is over {} ms ({})",
        budget.restore_ms,
        file.display()
    );
}
