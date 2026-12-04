//! The melee bench: 500 fighters swinging at once among 1,500 target colliders (2,000 bodies, the
//! crowd's count), in arc mode (a capsule blade on a hand-authored arc) and in socket mode (the same
//! blade riding the gallery mannequin's `lower_arm_l` through its `spin` clip).
//!
//! **What is timed.** Only `melee_step`: the schedule registers it inside a wrapper system that
//! times the call itself, so physics, the restart system and the counters never enter the span.
//! Two loads: `worst` restarts each finished swing at once (an id bump), so every fighter swings
//! every tick; `realistic` starts a fresh swing once per four swing lengths and removes it when it
//! finishes, so about one fighter in four is mid-swing. Starts are staggered by fighter so every
//! measured tick sweeps about the same number of swings; in socket mode the clip restarts too.
//!
//! **Counters.** Read after the step, outside the timed span: hits per tick sum
//! `MeleeSwingState::new_hits`; sub-steps per tick are `MeleeStepCounters::substeps`, the step's
//! own exact total in both modes.
//!
//! Runs each mode and load at `par::with_threads(1, …)` and at the machine default, asserts the
//! final world hash is equal across the two, prints a table and writes
//! `target/melee-bench-<os>.json`. Never compare numbers across thread counts. Ignored by default; run it explicitly, in release:
//!
//! ```text
//! cargo test -p ludion-engine --release --test it -- melee_bench --ignored --nocapture
//! ```
//!
//! The wall-clock spans are observation-only and never feed sim state.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ludion_core::ids::EntityId;
use ludion_core::par;
use ludion_core::time::{SimTime, TickRate};
use ludion_ecs::{SystemCtx, World};
use ludion_engine::{
    Animation, Engine, EngineBuilder, MeleeArc, MeleePose, MeleeSocket, MeleeStepCounters,
    MeleeSwing, MeleeSwingState, melee_step, sim_posed_joint_probe,
};
use ludion_physics::LayerSet;
use ludion_spatial::Shape;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::melee::{SOCKET_JOINT, socket_project, sphere};

const SCHEMA_VERSION: u32 = 2;
const FIGHTERS: usize = 500;
const COLUMNS: usize = 25;
const SPACING: f32 = 6.0;
const TARGETS_PER_FIGHTER: usize = 3;
const WARMUP: usize = 60;
const MEASURED: usize = 600;
const ARC_TICKS: u32 = 12;
/// `spin` lasts 0.4 s: 24 ticks at 60 Hz.
const SPIN_TICKS: u32 = 24;
const BLADE_RADIUS: f32 = 0.1;
const BLADE_HALF_HEIGHT: f32 = 0.3;

/// A fighter, and the tick its first swing starts on.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
struct Fighter {
    phase: u64,
}

#[derive(Clone, Copy, PartialEq)]
enum Load {
    /// Every fighter swings every tick: each finished swing restarts at once.
    Worst,
    /// Each fighter swings once per `4 × (duration + 1)` ticks, so about one in four is mid-swing.
    Realistic,
}

impl Load {
    fn name(self) -> &'static str {
        match self {
            Load::Worst => "worst",
            Load::Realistic => "realistic",
        }
    }

    /// The ticks between a fighter's swing starts under this load (`Worst`: a whole swing).
    fn cycle(self, mode: Mode) -> u64 {
        let swing = u64::from(mode.swing().duration_ticks()) + 1;
        match self {
            Load::Worst => swing,
            Load::Realistic => 4 * swing,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Arc,
    Socket,
}

impl Mode {
    fn name(self) -> &'static str {
        match self {
            Mode::Arc => "arc",
            Mode::Socket => "socket",
        }
    }

    fn swing(self) -> MeleeSwing {
        let blade = Shape::Capsule {
            half_height: BLADE_HALF_HEIGHT,
            radius: BLADE_RADIUS,
        };
        let (offset, rotation, pose) = match self {
            Mode::Arc => (
                [0.0, 0.0, 2.0],
                [90.0, 0.0, 0.0],
                MeleePose::Arc(MeleeArc {
                    from_deg: -90.0,
                    to_deg: 90.0,
                    ticks: ARC_TICKS,
                    axis: [0.0, 1.0, 0.0],
                    pivot: [0.0; 3],
                }),
            ),
            Mode::Socket => (
                [0.0; 3],
                [0.0; 3],
                MeleePose::Socket(MeleeSocket {
                    skin: None,
                    joint: SOCKET_JOINT.to_string(),
                    ticks: SPIN_TICKS,
                }),
            ),
        };
        MeleeSwing {
            swing: 1,
            shape: blade,
            offset,
            rotation,
            pose,
            include: LayerSet::default(),
            ignore: LayerSet::default(),
            sensors: false,
            started: false,
        }
    }
}

#[derive(Default)]
struct Samples {
    step: Vec<Duration>,
    substeps: Vec<u64>,
    hits: Vec<u64>,
}

#[allow(clippy::disallowed_methods)]
fn now() -> Instant {
    Instant::now()
}

#[allow(clippy::disallowed_methods)]
fn lap(start: Instant) -> Duration {
    start.elapsed()
}

fn at(tick: u64) -> SimTime {
    SimTime::from_ticks(tick, TickRate::DEFAULT)
}

fn grid(i: usize) -> [f32; 3] {
    [
        (i % COLUMNS) as f32 * SPACING,
        0.0,
        (i / COLUMNS) as f32 * SPACING,
    ]
}

fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn fighter_entity(mode: Mode, load: Load, i: usize) -> String {
    let [x, y, z] = grid(i);
    let mesh = match mode {
        Mode::Arc => "",
        Mode::Socket => {
            "      Mesh:\n        shape:\n          assembly: characters/mannequin.assembly.yaml\n"
        }
    };
    let phase = i as u64 % load.cycle(mode);
    format!(
        "  - name: f{i}
    components:
      Transform:
        translation:
          - {x:?}
          - {y:?}
          - {z:?}
{mesh}      Collider:
        shape:
          sphere:
            radius: 0.3
        body: static
      Fighter:
        phase: {phase}
"
    )
}

/// The fighters and, around each, a target at every offset in `spots`.
fn bench_scene(mode: Mode, load: Load, spots: &[[f32; 3]]) -> String {
    let mut text = String::from("format: 1\nseed: 5\nphysics:\n  space: free\nentities:\n");
    for i in 0..FIGHTERS {
        text.push_str(&fighter_entity(mode, load, i));
    }
    for i in 0..FIGHTERS {
        for (k, &spot) in spots.iter().enumerate() {
            text.push_str(&sphere(
                &format!("t{i}_{k}"),
                add(grid(i), spot),
                0.15,
                None,
            ));
        }
    }
    text
}

fn fighters(world: &mut World) -> Vec<(EntityId, u64)> {
    world
        .query_ids::<(&Fighter,)>()
        .map(|(id, (fighter,))| (id, fighter.phase))
        .collect()
}

/// The game. `Worst`: a fighter's first swing starts on its phase tick, and each finished swing
/// restarts under the next id. `Realistic`: a fresh swing starts on every tick `≡ phase (mod
/// cycle)` and is removed once finished. In socket mode the clip restarts with the swing, so swing
/// time and clip time stay aligned.
fn restart(mode: Mode, load: Load) -> impl Fn(&mut World, &SystemCtx) + Send + Sync + 'static {
    let template = mode.swing();
    let cycle = load.cycle(mode);
    move |world, ctx| {
        let frame = ctx.frame.as_u64();
        for (id, phase) in fighters(world) {
            let running = world.get::<MeleeSwing>(id).unwrap().cloned();
            let finished = world
                .get::<MeleeSwingState>(id)
                .unwrap()
                .is_some_and(|state| state.finished(template.duration_ticks()));
            let begin = match (load, running) {
                (Load::Worst, None) if frame >= phase => {
                    world.insert(id, template.clone()).unwrap();
                    true
                }
                (Load::Worst, Some(_)) if finished => {
                    world.get_mut::<MeleeSwing>(id).unwrap().unwrap().swing += 1;
                    true
                }
                (Load::Realistic, _) if frame % cycle == phase => {
                    world.insert(id, template.clone()).unwrap();
                    true
                }
                (Load::Realistic, Some(_)) if finished => {
                    world.remove::<MeleeSwing>(id).unwrap();
                    false
                }
                _ => false,
            };
            if begin && mode == Mode::Socket {
                let clip = Animation {
                    clip: "spin".to_string(),
                    started: ctx.game_frame,
                    ..Animation::default()
                };
                world.insert(id, clip).unwrap();
            }
        }
    }
}

/// This tick's `(sub-steps, hits)` over every swing.
fn count(world: &mut World) -> (u64, u64) {
    let substeps = world
        .resource::<MeleeStepCounters>()
        .expect("melee_step ran")
        .substeps;
    let hits = world
        .query_ids::<(&MeleeSwingState,)>()
        .map(|(_, (state,))| u64::from(state.new_hits))
        .sum();
    (substeps, hits)
}

fn bench_builder(mode: Mode, load: Load, samples: &Arc<Mutex<Samples>>) -> EngineBuilder {
    let (timed, after) = (samples.clone(), samples.clone());
    Engine::builder()
        .components(|reg| {
            reg.register::<Fighter>("Fighter")?;
            Ok(())
        })
        .system("restart_swings", restart(mode, load))
        .system("melee_step", move |world, ctx| {
            let start = now();
            melee_step(world, ctx);
            let took = lap(start);
            timed.lock().unwrap().step.push(took);
        })
        .system("count", move |world, _| {
            let (substeps, hits) = count(world);
            let mut samples = after.lock().unwrap();
            samples.substeps.push(substeps);
            samples.hits.push(hits);
        })
}

/// Where a socket fighter's joint passes, relative to the skin: the chord midpoints of the clip's
/// whole-tick poses early, midway and late in `spin`.
fn socket_spots(root: &Path) -> Vec<[f32; 3]> {
    let scene = "format: 1
seed: 5
entities:
  - name: probe
    components:
      Transform: {}
      Mesh:
        shape:
          assembly: characters/mannequin.assembly.yaml
      Animation:
        clip: spin
";
    let mut engine = Engine::builder().project_root(root).build().expect("boots");
    engine.load_inline_scene(scene).unwrap();
    let skin = engine.world().entities().next().expect("the probe");
    let joint = |tick: u64| {
        sim_posed_joint_probe(engine.world(), skin, SOCKET_JOINT, at(tick), at(tick))
            .expect("the joint resolves")
            .translation
    };
    [4, 12, 20]
        .map(|k| {
            let (a, b) = (joint(k), joint(k + 1));
            [0, 1, 2].map(|i| 0.5 * (a[i] + b[i]))
        })
        .to_vec()
}

fn arc_spots() -> Vec<[f32; 3]> {
    [-60.0f32, 0.0, 60.0]
        .map(|deg| {
            let (sin, cos) = ludion_core::math::sin_cos(deg.to_radians());
            [2.0 * sin, 0.0, 2.0 * cos]
        })
        .to_vec()
}

struct Run {
    mode: Mode,
    load: Load,
    threads: usize,
    step_ms: Vec<f64>,
    mean_substeps: f64,
    mean_hits: f64,
    hash: u64,
}

fn run_mode(
    mode: Mode,
    load: Load,
    root: Option<&Path>,
    spots: &[[f32; 3]],
    threads: usize,
) -> Run {
    par::with_threads(threads, || {
        let samples = Arc::new(Mutex::new(Samples::default()));
        let mut builder = bench_builder(mode, load, &samples);
        if let Some(root) = root {
            builder = builder.project_root(root);
        }
        let mut engine = builder.build().expect("boots");
        engine
            .load_inline_scene(&bench_scene(mode, load, spots))
            .unwrap();
        for _ in 0..WARMUP + MEASURED {
            engine.advance_live();
        }
        let hash = engine.world_hash().unwrap().as_u64();
        let samples = samples.lock().unwrap();
        let measured = |v: &[u64]| v[WARMUP..].iter().sum::<u64>() as f64 / MEASURED as f64;
        Run {
            mode,
            load,
            threads: par::threads(),
            step_ms: samples.step[WARMUP..]
                .iter()
                .map(|d| d.as_secs_f64() * 1_000.0)
                .collect(),
            mean_substeps: measured(&samples.substeps),
            mean_hits: measured(&samples.hits),
            hash,
        }
    })
}

/// Nearest rank.
fn percentile(sorted: &[f64], p: f64) -> f64 {
    let rank = ((p / 100.0) * sorted.len() as f64).ceil() as usize;
    sorted[rank.clamp(1, sorted.len()) - 1]
}

fn run_json(run: &Run) -> Value {
    let mut sorted = run.step_ms.clone();
    sorted.sort_by(f64::total_cmp);
    let (p50, p99, max) = (
        percentile(&sorted, 50.0),
        percentile(&sorted, 99.0),
        sorted[sorted.len() - 1],
    );
    println!(
        "  {:<7} {:<10} {:>7} {:>9.3} {:>9.3} {:>9.3} {:>12.1} {:>10.2}",
        run.mode.name(),
        run.load.name(),
        run.threads,
        p50,
        p99,
        max,
        run.mean_substeps,
        run.mean_hits
    );
    json!({
        "mode": run.mode.name(),
        "load": run.load.name(),
        "threads": run.threads,
        "ticks": run.step_ms.len(),
        "p50_ms": p50,
        "p99_ms": p99,
        "max_ms": max,
        "mean_substeps": run.mean_substeps,
        "substeps": "exact",
        "mean_hits": run.mean_hits,
    })
}

#[test]
#[ignore = "release-mode benchmark; run explicitly (see the module docs)"]
fn melee_bench_500_fighters() {
    let socket_root: PathBuf = socket_project("bench", None);
    let socket = socket_spots(&socket_root);
    let arc = arc_spots();
    let default_threads = par::threads();

    let mut runs = Vec::new();
    for (mode, root, spots) in [
        (Mode::Arc, None, &arc),
        (Mode::Socket, Some(socket_root.as_path()), &socket),
    ] {
        for load in [Load::Worst, Load::Realistic] {
            let one = run_mode(mode, load, root, spots, 1);
            let many = run_mode(mode, load, root, spots, default_threads);
            let name = format!("{} {}", mode.name(), load.name());
            assert_eq!(
                one.hash, many.hash,
                "{name}: the world hash differs at 1 and {default_threads} threads"
            );
            assert!(one.mean_hits > 0.0, "{name}: swings strike");
            runs.push(one);
            runs.push(many);
        }
    }
    let _ = std::fs::remove_dir_all(&socket_root);

    let release = !cfg!(debug_assertions);
    println!(
        "melee_step, {FIGHTERS} fighters, {} bodies, {MEASURED} ticks ({}):",
        FIGHTERS * (1 + TARGETS_PER_FIGHTER),
        if release { "release" } else { "debug" }
    );
    println!(
        "  {:<7} {:<10} {:>7} {:>9} {:>9} {:>9} {:>12} {:>10}",
        "mode", "load", "threads", "p50 ms", "p99 ms", "max ms", "substeps/t", "hits/t"
    );
    let rows: Vec<Value> = runs.iter().map(run_json).collect();

    let os = std::env::consts::OS;
    let report = json!({
        "schema_version": SCHEMA_VERSION,
        "os": os,
        "build": if release { "release" } else { "debug" },
        "fighters": FIGHTERS,
        "bodies": FIGHTERS * (1 + TARGETS_PER_FIGHTER),
        "warmup_ticks": WARMUP,
        "timed": "melee_step alone, wrapped in a timing system",
        "runs": rows,
    });
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target")
        .join(format!("melee-bench-{os}.json"));
    std::fs::write(
        &path,
        serde_json::to_string_pretty(&report).expect("serializes"),
    )
    .expect("writes the bench report");
    println!("  wrote {}", path.display());
}
