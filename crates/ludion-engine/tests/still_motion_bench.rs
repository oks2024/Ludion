//! What still meshes cost under an authored `PostProcess.motion_blur`: one tick
//! (`advance_live`) and one `extract_present_scene`, with the blur off and on. The two engines
//! take turns tick by tick, so load on the machine hits both. CPU-only; indicative, so it prints
//! and asserts no timing.
//!
//! Ignored by default; run it explicitly, in release:
//!
//! ```text
//! cargo test -p ludion-engine --release --test it -- still_motion_bench --ignored --nocapture
//! ```
//!
//! The wall-clock spans are observation-only and never feed sim state.

use std::time::{Duration, Instant};

use ludion_core::ids::EntityId;
use ludion_ecs::{Parent, SystemCtx, World};
use ludion_engine::{Camera, Engine, Mesh, Name, Static, Transform, Visibility};

const WARMUP: usize = 20;
const MEASURED: usize = 201;

const LOOK: &str = "format: 1
seed: 1
entities:
  - name: look
    components:
      PostProcess:
        motion_blur:
          shutter: 0.5
";

const CAMERA: &str = "  - name: camera
    components:
      Transform:
        translation:
          - 0.0
          - 0.0
          - 10.0
      Camera: {}
";

type System = fn(&mut World, &SystemCtx);

#[derive(Clone, Copy, PartialEq)]
enum Extra {
    None,
    MoverWithChildren,
    ParentedStills,
    ParentedCamera,
    RewriteAll,
    AllMoving,
    MovingParents,
}

#[derive(Clone, Copy)]
struct Row {
    label: &'static str,
    meshes: usize,
    fixed: bool,
    extra: Extra,
    /// One entity is hidden, so visibility has to be resolved.
    hidden: bool,
}

#[allow(clippy::disallowed_methods)]
fn now() -> Instant {
    Instant::now()
}

#[allow(clippy::disallowed_methods)]
fn lap(start: Instant) -> Duration {
    start.elapsed()
}

fn move_mover(world: &mut World, _ctx: &SystemCtx) {
    let mover = world
        .query_ids::<(&Name,)>()
        .find(|(_, (name,))| name.0 == "mover")
        .map(|(id, _)| id)
        .expect("the bench spawns a mover");
    world
        .get_mut::<Transform>(mover)
        .unwrap()
        .unwrap()
        .translation[0] += 0.001;
}

fn rewrite_all(world: &mut World, _ctx: &SystemCtx) {
    for (_, (transform,)) in world.query_ids::<(&mut Transform,)>() {
        *transform = std::hint::black_box(*transform);
    }
}

fn move_all(world: &mut World, _ctx: &SystemCtx) {
    for (_, (transform, _)) in world.query_ids::<(&mut Transform, &Mesh)>() {
        transform.translation[0] += 0.001;
    }
}

fn move_parents(world: &mut World, _ctx: &SystemCtx) {
    for (_, (transform, name)) in world.query_ids::<(&mut Transform, &Name)>() {
        if name.0 == "base" {
            transform.translation[0] += 0.001;
        }
    }
}

fn at(x: f32, y: f32, z: f32) -> Transform {
    Transform {
        translation: [x, y, z],
        ..Transform::default()
    }
}

fn spawn(world: &mut World, transform: Transform, parent: Option<EntityId>) -> EntityId {
    let id = world.spawn();
    world.insert(id, transform).unwrap();
    if let Some(parent) = parent {
        world.insert(id, Parent(parent)).unwrap();
    }
    id
}

fn spawn_mesh(world: &mut World, transform: Transform, parent: Option<EntityId>) -> EntityId {
    let id = spawn(world, transform, parent);
    let cube: Mesh = serde_json::from_value(serde_json::json!({ "shape": "cube" })).unwrap();
    world.insert(id, cube).unwrap();
    id
}

/// Still meshes first, the mover (and its children) in the highest slots; the camera of
/// [`Extra::ParentedCamera`] comes after even those.
fn engine(row: Row, blur: bool) -> Engine {
    let mut builder = Engine::builder().system("move", move_mover as System);
    match row.extra {
        Extra::RewriteAll => builder = builder.system("rewrite", rewrite_all as System),
        Extra::AllMoving => builder = builder.system("all", move_all as System),
        Extra::MovingParents => builder = builder.system("parents", move_parents as System),
        _ => {}
    }
    let mut engine = builder.build().expect("boots");
    let mut scene = LOOK.to_string();
    if !blur {
        scene = scene.replace("shutter: 0.5", "shutter: 0.0");
    }
    if row.extra != Extra::ParentedCamera {
        scene.push_str(CAMERA);
    }
    engine.load_inline_scene(&scene).expect("the scene loads");

    let world = engine.world_mut();
    let mut parent = None;
    for i in 0..row.meshes {
        if matches!(row.extra, Extra::ParentedStills | Extra::MovingParents) && i % 10 == 0 {
            let base = spawn(world, at(0.0, 0.0, -20.0), None);
            if row.extra == Extra::MovingParents {
                world.insert(base, Name("base".to_string())).unwrap();
            }
            parent = Some(base);
        }
        let (x, y) = ((i % 250) as f32, (i / 250) as f32);
        let z = if parent.is_some() { 0.0 } else { -20.0 };
        let id = spawn_mesh(world, at(x, y, z), parent);
        if row.fixed {
            world.insert(id, Static::default()).unwrap();
        }
    }
    if row.hidden {
        let id = spawn_mesh(world, at(0.0, -4.0, -20.0), None);
        world
            .insert(
                id,
                Visibility {
                    visible: false,
                    ..Visibility::default()
                },
            )
            .unwrap();
    }
    let mover = spawn_mesh(world, at(0.0, -2.0, 0.0), None);
    world.insert(mover, Name("mover".to_string())).unwrap();
    if row.extra == Extra::MoverWithChildren {
        for y in [1.0, 2.0] {
            spawn_mesh(world, at(0.0, y, 0.0), Some(mover));
        }
    }
    if row.extra == Extra::ParentedCamera {
        let base = spawn(world, at(0.0, 0.0, 0.0), None);
        let camera = spawn(world, at(0.0, 0.0, 10.0), Some(base));
        let lens: Camera = serde_json::from_value(serde_json::json!({})).unwrap();
        world.insert(camera, lens).unwrap();
    }
    engine
}

/// The `percent`th of sorted samples, in milliseconds.
fn ms(sorted: &[Duration], percent: usize) -> f64 {
    sorted[(sorted.len() - 1) * percent / 100].as_secs_f64() * 1_000.0
}

#[derive(Default)]
struct Samples {
    tick: Vec<Duration>,
    extract: Vec<Duration>,
}

fn run(row: Row) {
    let mut engines = [engine(row, false), engine(row, true)];
    let mut samples = [Samples::default(), Samples::default()];
    let mut moved = 0;
    for i in 0..WARMUP + MEASURED {
        for (side, engine) in engines.iter_mut().enumerate() {
            let start = now();
            assert!(engine.advance_live());
            let tick = lap(start);
            let start = now();
            let scene = engine.extract_present_scene().unwrap().0;
            let extract = lap(start);
            if side == 1 {
                moved = scene.motion.expect("authored").meshes.len();
            }
            if i >= WARMUP {
                samples[side].tick.push(tick);
                samples[side].extract.push(extract);
            }
        }
    }
    let expected = match row.extra {
        Extra::MoverWithChildren => 3,
        Extra::AllMoving | Extra::MovingParents => row.meshes + 1,
        _ => 1,
    };
    assert_eq!(moved, expected, "{}: moving meshes", row.label);
    let mut sums = [0.0; 2];
    for (side, samples) in samples.iter_mut().enumerate() {
        samples.tick.sort_unstable();
        samples.extract.sort_unstable();
        sums[side] = ms(&samples.tick, 50) + ms(&samples.extract, 50);
        println!(
            "| {} | {} | {} | {} | {:.3} | {:.3} | {:.3} | {:.3} |",
            row.label,
            row.meshes,
            if row.fixed { "yes" } else { "no" },
            if side == 0 { "off" } else { "on" },
            ms(&samples.tick, 50),
            ms(&samples.tick, 10),
            ms(&samples.extract, 50),
            ms(&samples.extract, 10),
        );
    }
    println!(
        "| {} | {} | {} | on - off | {:+.3} | | | |",
        row.label,
        row.meshes,
        if row.fixed { "yes" } else { "no" },
        sums[1] - sums[0],
    );
}

#[test]
#[ignore = "release-mode benchmark; run explicitly (see the module docs)"]
fn still_motion_bench_of_blur_over_still_meshes() {
    println!(
        "| row | still meshes | Static | blur | tick median ms | tick p10 | extract median ms | extract p10 |"
    );
    println!("|---|---|---|---|---|---|---|---|");
    for meshes in [10_000, 50_000] {
        for fixed in [false, true] {
            run(Row {
                label: "one root mover",
                meshes,
                fixed,
                extra: Extra::None,
                hidden: false,
            });
        }
    }
    for (label, extra) in [
        ("mover with two children", Extra::MoverWithChildren),
        ("stills under still parents, 10 each", Extra::ParentedStills),
        ("parented camera in the last slot", Extra::ParentedCamera),
        ("writes every Transform", Extra::RewriteAll),
        ("every mesh moving", Extra::AllMoving),
    ] {
        run(Row {
            label,
            meshes: 50_000,
            fixed: false,
            extra,
            hidden: false,
        });
    }
    for (label, extra) in [
        ("one hidden, writes every Transform", Extra::RewriteAll),
        ("one hidden, every mesh moving", Extra::AllMoving),
        (
            "one hidden, still parents, every parent moving",
            Extra::MovingParents,
        ),
    ] {
        run(Row {
            label,
            meshes: 50_000,
            fixed: false,
            extra,
            hidden: true,
        });
    }
}
