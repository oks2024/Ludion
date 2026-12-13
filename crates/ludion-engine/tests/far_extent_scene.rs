//! The staged far-extent scene: its bodies move about 50 km out as they do at the origin.

use std::path::{Path, PathBuf};

use ludion_core::ids::EntityId;
use ludion_core::par;
use ludion_engine::{Engine, Name, Transform, scene_engine_diagnostics};
use ludion_physics::PhysicsWorld;
use ludion_spatial::Velocity;

/// The point the scene is authored around.
const BASE: [f64; 3] = [49_900.0, 0.0, -49_900.0];
const SLIDERS: [&str; 3] = ["slider-slow", "slider-medium", "slider-fast"];
const RESTING: [&str; 7] = [
    "stack-1", "stack-2", "stack-3", "stack-4", "stack-5", "stack-6", "dropped",
];
const TICKS: usize = 300;

fn scene_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/gallery/staged/far-extent.yaml")
}

fn load(path: &Path) -> Engine {
    Engine::builder()
        .load_scene_file(path)
        .expect("the scene loads")
}

/// The same scene with `BASE` taken from every root translation.
fn at_origin() -> Engine {
    let source = std::fs::read_to_string(scene_path()).unwrap();
    let mut scene = ludion_scene::parse(&source).unwrap();
    for entity in &mut scene.entities {
        if entity.components.iter().any(|(name, _)| name == "Parent") {
            continue;
        }
        for (name, value) in &mut entity.components {
            let translation = value.get_mut("translation").filter(|_| name == "Transform");
            let Some(translation) = translation else {
                continue;
            };
            for (axis, base) in translation.as_array_mut().unwrap().iter_mut().zip(BASE) {
                *axis = (axis.as_f64().unwrap() - base).into();
            }
        }
    }
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join("far-extent-origin.yaml");
    let text = ludion_scene::emit(&scene, load(&scene_path()).registry());
    std::fs::write(&path, text).unwrap();
    load(&path)
}

fn id(engine: &Engine, name: &str) -> EntityId {
    let world = engine.world();
    world
        .entities()
        .find(|&e| matches!(world.get::<Name>(e), Ok(Some(n)) if n.0 == name))
        .unwrap_or_else(|| panic!("no entity `{name}`"))
}

fn x_of(engine: &Engine, name: &str) -> f64 {
    let transform = engine.world().get::<Transform>(id(engine, name));
    f64::from(transform.unwrap().unwrap().translation[0])
}

/// Each slider's distance along x after `TICKS`.
fn run(engine: &mut Engine) -> [f64; 3] {
    let start = SLIDERS.map(|name| x_of(engine, name));
    for _ in 0..TICKS {
        engine.advance_live();
    }
    std::array::from_fn(|i| x_of(engine, SLIDERS[i]) - start[i])
}

#[test]
fn the_scene_loads_without_diagnostics() {
    let path = scene_path();
    let scene = ludion_scene::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(scene_engine_diagnostics(path.parent().unwrap(), &scene), []);
    load(&path);
}

#[test]
fn the_bodies_move_and_rest_as_at_the_origin() {
    let mut far = load(&scene_path());
    let moved = run(&mut far);
    let reference = run(&mut at_origin());
    for ((name, moved), reference) in SLIDERS.iter().zip(moved).zip(reference) {
        assert!(reference > 4.0, "{name} barely moved: {reference} m");
        let error = (moved - reference) / reference;
        assert!(
            error.abs() <= 0.1,
            "{name}: {moved} m, {reference} m at the origin"
        );
    }
    let world = far.world();
    for entity in world.entities() {
        if let Ok(Some(t)) = world.get::<Transform>(entity) {
            let finite = t
                .translation
                .iter()
                .chain(&t.rotation)
                .all(|v| v.is_finite());
            assert!(finite, "{entity:?}: {t:?}");
        }
        if let Ok(Some(v)) = world.get::<Velocity>(entity) {
            let finite = v.linear.iter().chain(&v.angular).all(|v| v.is_finite());
            assert!(finite, "{entity:?}: {v:?}");
        }
    }
    let physics = world.resource::<PhysicsWorld>().expect("physics is on");
    for name in RESTING {
        assert_eq!(physics.is_sleeping(id(&far, name)), Some(true), "{name}");
    }
}

#[test]
fn the_hash_trace_does_not_depend_on_the_thread_count() {
    let trace = || {
        let mut engine = load(&scene_path());
        (0..TICKS)
            .map(|_| {
                engine.advance_live();
                engine.world_hash().unwrap().as_u64()
            })
            .collect::<Vec<u64>>()
    };
    let one = par::with_threads(1, trace);
    for threads in [2, 8] {
        assert_eq!(one, par::with_threads(threads, trace), "{threads} threads");
    }
}
