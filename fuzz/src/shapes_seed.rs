//! `corpus/restore_snapshot/shapes.json`: bodies that slide on a mesh, a heightfield, a hull and a
//! compound, so that the physics blob holds the contact caches of each.

use std::path::Path;

use ludion_engine::Engine;
use ludion_physics::{PhysicsWorld, ShapeKind};
use ludion_protocol::Command;
use ludion_protocol::command::{EngineRestoreParams, EntitySpawnParams, SimStepParams};
use ludion_protocol::response::ResponseBody;
use serde_json::{Value, json};

use super::{GROUND_MESH, restore_root, run};

/// Pairs that touch: a body on each of the four shapes, and a compound on the mesh and on the
/// heightfield.
const TOUCHING: usize = 6;

fn seed_path() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("corpus/restore_snapshot/shapes.json")
}

fn cube(half: f32) -> Value {
    let points: Vec<[f32; 3]> = (0..8)
        .map(|i| std::array::from_fn(|k| if i >> k & 1 == 0 { -half } else { half }))
        .collect();
    json!({ "convex": { "points": points } })
}

fn block(half: f32) -> Value {
    json!({ "box": { "half_extents": [half, half, half] } })
}

/// A hull with a box beside it.
fn lump() -> Value {
    json!({ "compound": { "parts": [
        { "shape": cube(0.25) },
        { "shape": block(0.2), "translation": [0.53125, 0.0, 0.0] },
    ] } })
}

/// Spawns the four static shapes and the bodies that slide on them.
fn populate(engine: &mut Engine) {
    let mut add = |name: &str, shape: Value, at: [f32; 3], body: Value, velocity: Option<f32>| {
        let mut components = json!({
            "Name": name,
            "Transform": { "translation": at },
            "Collider": { "shape": shape, "body": body },
        });
        if let Some(x) = velocity {
            components["Velocity"] = json!({ "linear": [x, 0.0, 0.0] });
        }
        let Value::Object(components) = components else {
            unreachable!("an object literal");
        };
        let spawn = Command::EntitySpawn(EntitySpawnParams {
            name: None,
            presentation: false,
            components: components.into_iter().collect(),
        });
        run(engine, spawn).expect("the entity spawns");
    };
    let mesh = json!({ "mesh": { "path": "ground.mesh.yaml" } });
    let field = json!({ "heightfield": {
        "rows": 3,
        "cols": 3,
        "heights": [0.0, 0.0, 0.0, 0.0, 0.0546875, 0.0, 0.0, 0.0, 0.0],
        "scale": [4.09375, 1.0, 4.0],
    } });
    for (name, shape, x) in [
        ("mesh", mesh, 0.0),
        ("field", field, 8.0),
        ("hull", cube(0.71875), 14.0),
        ("compound", lump(), 20.0),
    ] {
        add(name, shape, [x, 0.0, 0.0], json!("static"), None);
    }
    // Frictionless and never asleep: a contact that stays put is recycled and its cache not read.
    let slides = json!({ "rigid": { "mass": 1.0, "friction": 0.0, "sleep_threshold": 0.0 } });
    let ball = json!({ "sphere": { "radius": 0.3125 } });
    for (name, shape, at) in [
        ("block on mesh", block(0.25), [-1.0, 0.3, -1.0]),
        ("compound on mesh", lump(), [0.6, 0.35, 0.8]),
        ("ball on field", ball.clone(), [7.0, 0.35, -1.0]),
        ("compound on field", lump(), [8.6, 0.35, 0.8]),
        ("block on hull", block(0.25), [14.0, 1.0, 0.0]),
        ("ball on compound", ball, [20.0, 0.6, 0.0]),
    ] {
        add(name, shape, at, slides.clone(), Some(0.25));
    }
}

fn step(engine: &mut Engine, ticks: u64) {
    let step = Command::SimStep(SimStepParams { ticks, hash: false });
    run(engine, step).expect("the scene steps");
}

fn physics(engine: &mut Engine) -> &PhysicsWorld {
    engine
        .world_mut()
        .resource::<PhysicsWorld>()
        .expect("a physics world")
}

/// `cargo test --manifest-path fuzz/Cargo.toml --lib --locked write_the_shapes_seed -- --ignored`
#[test]
#[ignore = "writes a committed seed"]
fn write_the_shapes_seed() {
    let mut engine = Engine::with_project_root(restore_root());
    let empty = "format: 1\nseed: 1\nphysics:\n  space: free\nentities: []\n";
    engine.load_inline_scene(empty).expect("the scene loads");
    populate(&mut engine);
    step(&mut engine, 30);
    let captured = run(&mut engine, Command::EngineSnapshot).expect("a snapshot");
    let ResponseBody::Snapshot { snapshot } = captured.body else {
        panic!("engine.snapshot answered {:?}", captured.body);
    };
    let text = serde_json::to_string(&snapshot).expect("a snapshot is JSON");
    std::fs::write(seed_path(), text + "\n").expect("the seed");
}

#[test]
fn the_shapes_seed_touches_every_shape() {
    let source = std::str::from_utf8(GROUND_MESH).expect("text");
    let mesh = ludion_scene::check_mesh(source).expect("the mesh is valid");
    assert_eq!(ludion_scene::emit_mesh(&mesh), source, "canonical");

    let data = std::fs::read(seed_path()).expect("the seed");
    let snapshot: Value = serde_json::from_slice(&data).expect("JSON");
    let mut engine = Engine::with_project_root(restore_root());
    let restore = Command::EngineRestore(EngineRestoreParams { snapshot });
    run(&mut engine, restore).expect("the seed restores");
    step(&mut engine, 10);
    let physics = physics(&mut engine);
    let kinds: Vec<_> = physics
        .entities()
        .filter_map(|entity| physics.shape_kind(entity))
        .collect();
    for kind in [
        ShapeKind::TriMesh,
        ShapeKind::HeightField,
        ShapeKind::ConvexPolyhedron,
        ShapeKind::Compound,
    ] {
        assert!(kinds.contains(&kind), "no {kind:?} body: {kinds:?}");
    }
    assert_eq!(
        physics.contact_pair_census().rigid_static.touching,
        TOUCHING
    );
}
