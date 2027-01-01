//! What still root meshes cost per extract, by [`ExtractPhase`]: one tick (`advance_live`) and one
//! `extract_present_scene`, over `Static` and unmarked roots with a chain of levels of detail,
//! `Visibility` and `Fade`, beside one unmarked mover. Two rows add something elsewhere in the
//! world: one entity with a `Visibility`, or a laid-out HUD group and a parented mesh spawned
//! last. Each row runs with the camera at rest and written every tick, the two engines taking
//! turns, so load on the machine hits both. CPU-only; the level an instance draws is chosen on the
//! GPU and is not part of it. It prints its figures and, at 50,000 roots, holds the median extract
//! of every `Static` row whose render origin stays put under [`STILL_ROOTS_BUDGET_MS`].
//!
//! Ignored by default; run it explicitly, in release:
//!
//! ```text
//! cargo test -p ludion-engine --release --test it -- still_roots_bench --ignored --nocapture
//! ```
//!
//! `STILL_ROOTS_ROW=<text>` keeps the rows whose label contains it, `STILL_ROOTS_MESHES=<n>` sets
//! the one root count and `STILL_ROOTS_FRAMES=<n>` the measured frames (for a sampling profiler).
//!
//! The wall-clock spans are observation-only and never feed sim state.

use std::fmt::Write as _;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ludion_components::ui::{UiGroup, UiLayout};
use ludion_ecs::{Parent, SystemCtx, World};
use ludion_engine::extract_observer::{ExtractObserver, ExtractPhase, WalkCounts};
use ludion_engine::{
    Camera, Engine, Fade, Mesh, Name, PrefabInstance, Static, Transform, UiRect, Visibility,
};
use ludion_testkit::{ScratchDir, Scratched};

const WARMUP: usize = 20;
const MEASURED: usize = 201;

/// Median extract, in milliseconds, over 50,000 `Static` roots while the render origin stays put.
/// About 2x to 3x the slowest such row, `j levels+vis+hud` included (0.09 to 0.14 ms), on an
/// unpinned M5 laptop (not authoritative), 2026-12-31. Pinned M4 / RTX 3090 figures are owed.
const STILL_ROOTS_BUDGET_MS: f64 = 0.3;
const BUDGETED_ROOTS: usize = 50_000;

/// Where the far rows stand: beyond the radius that keeps the render origin at zero.
const FAR: f32 = 30_000.0;
/// A camera step longer than the radius an origin is kept within, so every step moves the origin.
const HOP: f32 = 2_048.0;

type System = fn(&mut World, &SystemCtx);

#[derive(Clone, Copy, PartialEq)]
enum Shape {
    Cube,
    Levels,
}

#[derive(Clone, Copy, PartialEq)]
enum Extra {
    None,
    NoShadows,
    NoShadowsAndFade,
}

#[derive(Clone, Copy, PartialEq)]
enum Space {
    Near,
    /// Far from the world origin, so the render origin is not zero; it stays put.
    Far,
    /// Far, and the moving camera hops so that the render origin moves every tick.
    Hopping,
}

#[derive(Clone, Copy)]
struct Row {
    label: &'static str,
    shape: Shape,
    extra: Extra,
    fixed: bool,
    space: Space,
    /// Each root is a presentation entity and its own prefab root, as one prefab spawned per root.
    prefab: bool,
    /// One entity apart from the roots carries a `Visibility` that hides nothing.
    lone_vis: bool,
    /// A small laid-out HUD group, and one parented unmarked mesh spawned last.
    hud: bool,
}

const fn row(label: &'static str, shape: Shape, extra: Extra, fixed: bool) -> Row {
    Row {
        label,
        shape,
        extra,
        fixed,
        space: Space::Near,
        prefab: false,
        lone_vis: false,
        hud: false,
    }
}

const fn prefab_row(label: &'static str, extra: Extra) -> Row {
    Row {
        prefab: true,
        ..row(label, Shape::Levels, extra, true)
    }
}

const ROWS: [Row; 12] = [
    row("a cube", Shape::Cube, Extra::None, true),
    row("b levels", Shape::Levels, Extra::None, true),
    row("c levels+vis", Shape::Levels, Extra::NoShadows, true),
    row(
        "d levels+vis+fade",
        Shape::Levels,
        Extra::NoShadowsAndFade,
        true,
    ),
    row(
        "e levels+vis unmarked",
        Shape::Levels,
        Extra::NoShadows,
        false,
    ),
    row("f cube unmarked", Shape::Cube, Extra::None, false),
    Row {
        label: "c far",
        shape: Shape::Levels,
        extra: Extra::NoShadows,
        fixed: true,
        space: Space::Far,
        prefab: false,
        lone_vis: false,
        hud: false,
    },
    Row {
        label: "c far hopping",
        shape: Shape::Levels,
        extra: Extra::NoShadows,
        fixed: true,
        space: Space::Hopping,
        prefab: false,
        lone_vis: false,
        hud: false,
    },
    prefab_row("g prefab roots", Extra::None),
    prefab_row("h prefab roots+vis", Extra::NoShadows),
    Row {
        lone_vis: true,
        ..row(
            "i cube unmarked, vis elsewhere",
            Shape::Cube,
            Extra::None,
            false,
        )
    },
    Row {
        hud: true,
        ..row("j levels+vis+hud", Shape::Levels, Extra::NoShadows, true)
    },
];

#[allow(clippy::disallowed_methods)]
fn now() -> Instant {
    Instant::now()
}

#[allow(clippy::disallowed_methods)]
fn lap(start: Instant) -> Duration {
    start.elapsed()
}

#[derive(Default)]
struct Call {
    open: Option<Instant>,
    phases: [Duration; ExtractPhase::ALL.len()],
    walk: WalkCounts,
}

/// The clock site: sums each phase's spans for the current `extract_present_scene` call.
#[derive(Clone, Default)]
struct PhaseClock(Arc<Mutex<Call>>);

impl ExtractObserver for PhaseClock {
    fn begin(&mut self, _: ExtractPhase) {
        self.0.lock().unwrap().open = Some(now());
    }

    fn end(&mut self, phase: ExtractPhase) {
        let mut call = self.0.lock().unwrap();
        if let Some(start) = call.open.take() {
            call.phases[phase as usize] += lap(start);
        }
    }

    fn walk(&mut self, counts: WalkCounts) {
        self.0.lock().unwrap().walk = counts;
    }
}

fn named(world: &mut World, wanted: &str) -> ludion_core::ids::EntityId {
    world
        .query_ids::<(&Name,)>()
        .find(|(_, (name,))| name.0 == wanted)
        .map(|(id, _)| id)
        .expect("the bench names it")
}

fn step(world: &mut World, name: &str, by: f32) {
    let id = named(world, name);
    world.get_mut::<Transform>(id).unwrap().unwrap().translation[0] += by;
}

fn move_mover(world: &mut World, _ctx: &SystemCtx) {
    step(world, "mover", 0.001);
}

fn move_camera(world: &mut World, _ctx: &SystemCtx) {
    step(world, "camera", 0.001);
}

fn hop_camera(world: &mut World, _ctx: &SystemCtx) {
    let id = named(world, "camera");
    let transform = world.get_mut::<Transform>(id).unwrap().unwrap();
    let x = &mut transform.translation[0];
    *x = if *x > FAR + HOP * 0.5 { FAR } else { FAR + HOP };
}

fn at(x: f32, y: f32, z: f32) -> Transform {
    Transform {
        translation: [x, y, z],
        ..Transform::default()
    }
}

/// One quad of `half` size as a `kind: mesh` document, with `lods` naming its coarser levels.
fn quad(name: &str, half: f32, lods: &[(&str, f32)]) -> String {
    let mut doc = format!("format: 1\nkind: mesh\nname: {name}\npositions:\n");
    for [x, z] in [[-half, half], [half, half], [-half, -half], [half, -half]] {
        let _ = write!(doc, "  - {x:?}\n  - 0.0\n  - {z:?}\n");
    }
    doc.push_str("normals:\n");
    doc.push_str(&"  - 0.0\n  - 1.0\n  - 0.0\n".repeat(4));
    doc.push_str("uvs:\n");
    doc.push_str(&"  - 0.0\n  - 0.0\n".repeat(4));
    if !lods.is_empty() {
        doc.push_str("lods:\n");
        for (mesh, screen_size) in lods {
            let _ = write!(doc, "  - mesh: {mesh}\n    screen_size: {screen_size:?}\n");
        }
    }
    doc.push_str("indices:\n  - 0\n  - 1\n  - 3\n  - 0\n  - 3\n  - 2\n");
    doc
}

fn project() -> ScratchDir {
    let dir = ScratchDir::new("still-roots-bench");
    let lods = [("lod1.mesh.yaml", 0.3), ("lod2.mesh.yaml", 0.1)];
    for (file, text) in [
        ("lod0.mesh.yaml", quad("lod0", 0.5, &lods)),
        ("lod1.mesh.yaml", quad("lod1", 0.45, &[])),
        ("lod2.mesh.yaml", quad("lod2", 0.4, &[])),
    ] {
        std::fs::write(dir.join(file), text).expect("writes the mesh");
    }
    dir
}

/// Still roots first, the mover in the highest slot.
fn engine(row: Row, meshes: usize, camera_moves: bool) -> Scratched<Engine> {
    let dir = project();
    let mut builder = Engine::builder()
        .project_root(&*dir)
        .system("mover", move_mover as System);
    if camera_moves {
        builder = match row.space {
            Space::Hopping => builder.system("camera", hop_camera as System),
            _ => builder.system("camera", move_camera as System),
        };
    }
    let mut engine = builder.build().expect("boots");
    engine
        .load_inline_scene("format: 1\nseed: 1\nentities: []\n")
        .expect("the scene loads");

    let base = if row.space == Space::Near { 0.0 } else { FAR };
    let shape = match row.shape {
        Shape::Cube => serde_json::json!({ "shape": "cube" }),
        Shape::Levels => serde_json::json!({ "shape": { "asset": "lod0.mesh.yaml" } }),
    };
    let mesh: Mesh = serde_json::from_value(shape).unwrap();
    let world = engine.world_mut();
    let camera = world.spawn();
    world.insert(camera, at(base, 0.0, 10.0)).unwrap();
    let lens: Camera = serde_json::from_value(serde_json::json!({})).unwrap();
    world.insert(camera, lens).unwrap();
    world.insert(camera, Name("camera".to_string())).unwrap();
    for i in 0..meshes {
        let (x, y) = ((i % 250) as f32, (i / 250) as f32);
        let id = if row.prefab {
            world.spawn_presentation()
        } else {
            world.spawn()
        };
        if row.prefab {
            let instance = PrefabInstance {
                source: "plant.prefab.yaml".to_string(),
                part: "plant".to_string(),
                root: id,
            };
            world.insert(id, instance).unwrap();
        }
        world.insert(id, at(base + x, y, -20.0)).unwrap();
        world.insert(id, mesh.clone()).unwrap();
        if row.fixed {
            world.insert(id, Static::default()).unwrap();
        }
        if row.extra != Extra::None {
            let visibility = Visibility {
                cast_shadows: false,
                ..Visibility::default()
            };
            world.insert(id, visibility).unwrap();
        }
        if row.extra == Extra::NoShadowsAndFade {
            world.insert(id, Fade::default()).unwrap();
        }
    }
    let mover = world.spawn();
    world.insert(mover, at(base, -2.0, 0.0)).unwrap();
    world.insert(mover, mesh).unwrap();
    world.insert(mover, Name("mover".to_string())).unwrap();
    if row.lone_vis {
        let id = world.spawn();
        world.insert(id, Visibility::default()).unwrap();
    }
    if row.hud {
        spawn_hud(world);
        let child = world.spawn();
        world.insert(child, at(0.0, 1.0, 0.0)).unwrap();
        world.insert(child, Parent(mover)).unwrap();
        let cube = serde_json::json!({ "shape": "cube" });
        let cube: Mesh = serde_json::from_value(cube).unwrap();
        world.insert(child, cube).unwrap();
    }
    dir.holding(engine)
}

/// A `UiGroup` that lays out two rectangles.
fn spawn_hud(world: &mut World) {
    let group = world.spawn();
    let panel: UiGroup = serde_json::from_value(serde_json::json!({})).unwrap();
    world.insert(group, panel).unwrap();
    let layout: UiLayout = serde_json::from_value(serde_json::json!({})).unwrap();
    world.insert(group, layout).unwrap();
    for _ in 0..2 {
        let id = world.spawn();
        let rect = UiRect {
            group: Some(group),
            ..UiRect::default()
        };
        world.insert(id, rect).unwrap();
    }
}

/// The `percent`th of the samples, in milliseconds.
fn ms(samples: &mut [Duration], percent: usize) -> f64 {
    samples.sort_unstable();
    samples[(samples.len() - 1) * percent / 100].as_secs_f64() * 1_000.0
}

#[derive(Default)]
struct Samples {
    tick: Vec<Duration>,
    extract: Vec<Duration>,
    phases: [Vec<Duration>; ExtractPhase::ALL.len()],
    /// The extract less its phases: the asset cache's refresh and the journal drain.
    outside: Vec<Duration>,
}

fn run(row: Row, meshes: usize, frames: usize) {
    let mut engines = [engine(row, meshes, false), engine(row, meshes, true)];
    let clocks = [PhaseClock::default(), PhaseClock::default()];
    for (engine, clock) in engines.iter_mut().zip(&clocks) {
        engine.set_extract_observer(Some(Box::new(clock.clone())));
    }
    let mut samples = [Samples::default(), Samples::default()];
    let mut origins = [None, None];
    for i in 0..WARMUP + frames {
        for (side, engine) in engines.iter_mut().enumerate() {
            let start = now();
            assert!(engine.advance_live());
            let tick = lap(start);
            clocks[side].0.lock().unwrap().phases = Default::default();
            let start = now();
            let scene = engine.extract_present_scene().unwrap().0;
            let extract = lap(start);

            let others = 1 + usize::from(row.hud);
            assert_eq!(
                scene.meshes.len(),
                meshes + others,
                "{}: instances",
                row.label
            );
            let (phases, walk) = {
                let call = clocks[side].0.lock().unwrap();
                (call.phases, call.walk)
            };
            let held = if row.fixed { meshes } else { 0 };
            assert_eq!(walk.statics_held as usize, held, "{}: held", row.label);
            let previous = origins[side].replace(scene.origin);
            assert_eq!(
                scene.origin.x != 0.0,
                row.space != Space::Near,
                "{}: render origin",
                row.label
            );
            if i > 0 {
                assert_eq!(
                    previous != Some(scene.origin),
                    row.space == Space::Hopping && side == 1,
                    "{}: origin moves",
                    row.label
                );
            }
            if i == 0 {
                let casting = scene
                    .meshes
                    .slice(..)
                    .iter()
                    .filter(|m| m.cast_shadows)
                    .count();
                let expected = if row.extra == Extra::None {
                    meshes + others
                } else {
                    others
                };
                assert_eq!(casting, expected, "{}: shadow casters", row.label);
            }

            if i >= WARMUP {
                let samples = &mut samples[side];
                samples.tick.push(tick);
                samples.extract.push(extract);
                for (kept, took) in samples.phases.iter_mut().zip(phases) {
                    kept.push(took);
                }
                samples
                    .outside
                    .push(extract.saturating_sub(phases.iter().sum()));
            }
        }
    }
    for (side, samples) in samples.iter_mut().enumerate() {
        let extract = ms(&mut samples.extract, 50);
        let mut line = format!(
            "| {} | {} | {} | {:.3} | {:.3} | {:.3} |",
            row.label,
            meshes,
            if side == 0 { "rest" } else { "moving" },
            ms(&mut samples.tick, 50),
            extract,
            ms(&mut samples.extract, 10),
        );
        for phase in &mut samples.phases {
            let _ = write!(line, " {:.3} |", ms(phase, 50));
        }
        let _ = write!(line, " {:.3} |", ms(&mut samples.outside, 50));
        println!("{line}");
        let origin_moves = row.space == Space::Hopping && side == 1;
        if meshes == BUDGETED_ROOTS && row.fixed && !origin_moves {
            assert!(
                extract <= STILL_ROOTS_BUDGET_MS,
                "{}: median extract {extract:.3} ms over the {STILL_ROOTS_BUDGET_MS} ms budget",
                row.label
            );
        }
    }
}

fn setting(name: &str) -> Option<usize> {
    std::env::var(name).ok().map(|v| v.parse().expect(name))
}

#[test]
#[ignore = "release-mode benchmark; run explicitly (see the module docs)"]
fn still_roots_bench_of_extract_over_still_roots() {
    let only = std::env::var("STILL_ROOTS_ROW").unwrap_or_default();
    let frames = setting("STILL_ROOTS_FRAMES").unwrap_or(MEASURED);
    let counts = match setting("STILL_ROOTS_MESHES") {
        Some(n) => vec![n],
        None => vec![10_000, 50_000],
    };
    let phases: Vec<&str> = ExtractPhase::ALL.iter().map(|p| p.name()).collect();
    println!(
        "| row | roots | camera | tick | extract | extract p10 | {} | outside |",
        phases.join(" | ")
    );
    println!("|{}", "---|".repeat(7 + phases.len()));
    for meshes in counts {
        for row in ROWS.into_iter().filter(|r| r.label.contains(&only)) {
            run(row, meshes, frames);
        }
    }
}
