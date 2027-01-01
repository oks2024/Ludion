//! Dispatch-level tests: one happy path and at least one diagnostic path per command family, plus
//! the snapshot/restore determinism test and the replay round-trip hash-sequence test.
//!
//! These exercise the parity gate and handlers with **no GPU** (screenshot/timings determinism lives
//! in `gpu_dispatch.rs`, which graceful-skips on adapterless machines).

use ludion_testkit::{ScratchDir, Scratched};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::ids::EntityId;
use ludion_core::rng::{DeterministicRng, WorldSeed};
use ludion_engine::{
    Engine, GiRebakeMode, Quality, QualityParams, QualitySetting, Transform, dispatch,
    drive_hashes, replay_hashes,
};
use ludion_protocol::command::SubscribeMode;
use ludion_protocol::command::{
    AssetReloadParams, ComponentGetParams, ComponentRemoveParams, ComponentSetParams,
    EngineRestoreParams, EntityDestroyParams, EntityReparentParams, EntitySpawnParams,
    InputInjectParams, QueryEntitiesParams, ReparentKeep, SceneCheckParams, SceneLoadParams,
    SceneSaveParams, SimSetSpeedParams, SimStepParams, StreamSubscribeParams,
    StreamUnsubscribeParams,
};
use ludion_protocol::frame::FrameFormat;
use ludion_protocol::restore::RestoreEntry;
use ludion_protocol::{Channel, Command, ResponseBody, SubId};
use serde_json::{Value, json};

// --- Helpers -------------------------------------------------------------------------------------

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// A fresh temp directory to use as a project root (for file-based commands).
fn temp_project() -> ScratchDir {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = ScratchDir::new(&format!("engine-dispatch-{n}"));
    // nextest runs each test in its own process, so `{pid}-{n}` recurs once the OS recycles a pid:
    // a stale directory from an earlier run (an `out.yaml` file, say) must not leak into this one.
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// An engine with an empty, seeded scene loaded (world reset to frame 0).
fn engine() -> Engine {
    let mut engine = Engine::new();
    engine
        .load_inline_scene("format: 1\nseed: 7\nentities: []\n")
        .unwrap();
    engine
}

/// Dispatches a command, expecting success.
fn ok(engine: &mut Engine, command: Command) -> ResponseBody {
    dispatch(engine, command)
        .expect("command should succeed")
        .body
}

/// Like [`ok`], through `execute`, which also writes the command into a recording.
fn recorded(engine: &mut Engine, command: Command) -> ResponseBody {
    engine
        .execute(command)
        .expect("command should succeed")
        .body
}

/// Dispatches a command, expecting a diagnostic, and returns its code string.
fn err_code(engine: &mut Engine, command: Command) -> String {
    dispatch(engine, command)
        .expect_err("command should fail")
        .code
        .as_str()
        .to_string()
}

/// Spawns an entity carrying one component, returning its id.
fn spawn_one(engine: &mut Engine, component: &str, value: Value) -> EntityId {
    let mut components = BTreeMap::new();
    components.insert(component.to_string(), value);
    match ok(
        engine,
        Command::EntitySpawn(EntitySpawnParams {
            name: None,
            components,
            presentation: false,
        }),
    ) {
        ResponseBody::Spawned { entity } => entity,
        other => panic!("expected Spawned, got {other:?}"),
    }
}

/// Spawns an entity with a `name` and no components.
fn spawn_named(engine: &mut Engine, name: &str) -> EntityId {
    match ok(
        engine,
        Command::EntitySpawn(EntitySpawnParams {
            name: Some(name.to_string()),
            components: BTreeMap::new(),
            presentation: false,
        }),
    ) {
        ResponseBody::Spawned { entity } => entity,
        other => panic!("expected Spawned, got {other:?}"),
    }
}

/// Spawns a named entity carrying `Parent` → `parent`.
fn spawn_child(engine: &mut Engine, name: &str, parent: EntityId) -> EntityId {
    let mut components = BTreeMap::new();
    components.insert(
        "Parent".to_string(),
        json!({ "index": parent.index, "generation": parent.generation }),
    );
    match ok(
        engine,
        Command::EntitySpawn(EntitySpawnParams {
            name: Some(name.to_string()),
            components,
            presentation: false,
        }),
    ) {
        ResponseBody::Spawned { entity } => entity,
        other => panic!("expected Spawned, got {other:?}"),
    }
}

/// Spawns a named `name` entity whose `Parent` names a destroyed ghost, returning `(child, ghost)`:
/// `entity.destroy` cascades, so a dangling parent can only be written by hand — through the world,
/// since the wire refuses a dead `Parent` (`L0002`).
fn spawn_dangling_child(engine: &mut Engine, name: &str) -> (EntityId, EntityId) {
    let child = spawn_named(engine, name);
    let ghost = spawn_named(engine, "ghost");
    ok(
        engine,
        Command::EntityDestroy(EntityDestroyParams { entity: ghost }),
    );
    force_parent(engine, child, ghost);
    (child, ghost)
}

/// Writes `Parent(parent)` on `child` through the world, past the wire's reparent rules, to build
/// the bad worlds `scene.save` must refuse.
fn force_parent(engine: &mut Engine, child: EntityId, parent: EntityId) {
    engine
        .world_mut()
        .insert(child, ludion_ecs::Parent(parent))
        .unwrap();
}

/// Spawns a named entity carrying `Joint` naming `a` and `b`, kind `fixed`.
fn spawn_joint(engine: &mut Engine, name: &str, a: EntityId, b: EntityId) -> EntityId {
    let mut components = BTreeMap::new();
    components.insert(
        "Joint".to_string(),
        json!({
            "a": { "index": a.index, "generation": a.generation },
            "b": { "index": b.index, "generation": b.generation },
            "kind": { "fixed": {} },
        }),
    );
    match ok(
        engine,
        Command::EntitySpawn(EntitySpawnParams {
            name: Some(name.to_string()),
            components,
            presentation: false,
        }),
    ) {
        ResponseBody::Spawned { entity } => entity,
        other => panic!("expected Spawned, got {other:?}"),
    }
}

/// Spawns a named entity carrying one component with the given JSON value.
fn spawn_with(engine: &mut Engine, name: &str, component: &str, value: Value) -> EntityId {
    let mut components = BTreeMap::new();
    components.insert(component.to_string(), value);
    match ok(
        engine,
        Command::EntitySpawn(EntitySpawnParams {
            name: Some(name.to_string()),
            components,
            presentation: false,
        }),
    ) {
        ResponseBody::Spawned { entity } => entity,
        other => panic!("expected Spawned, got {other:?}"),
    }
}

/// `scene.save` to `out.yaml`, then a fresh engine loaded from the result.
fn save_and_reload(engine: &mut Engine, root: &std::path::Path) -> Engine {
    ok(
        engine,
        Command::SceneSave(SceneSaveParams {
            path: "out.yaml".into(),
            force: false,
        }),
    );
    let saved = std::fs::read_to_string(root.join("out.yaml")).unwrap();
    let mut reloaded = Engine::with_project_root(root);
    reloaded.load_inline_scene(&saved).unwrap();
    reloaded
}

/// One component's JSON value on `entity`.
fn component_value(engine: &mut Engine, entity: EntityId, component: &str) -> Value {
    match ok(
        engine,
        Command::ComponentGet(ComponentGetParams {
            entity,
            component: component.into(),
        }),
    ) {
        ResponseBody::ComponentValue { value } => value,
        other => panic!("{other:?}"),
    }
}

/// Runs `scene.check` on inline YAML written to `root`, returning its diagnostics.
fn scene_check_diagnostics(root: &std::path::Path, file: &str, yaml: &str) -> Vec<Diagnostic> {
    std::fs::write(root.join(file), yaml).unwrap();
    let mut engine = Engine::with_project_root(root);
    match ok(
        &mut engine,
        Command::SceneCheck(SceneCheckParams { path: file.into() }),
    ) {
        ResponseBody::SceneChecked { diagnostics, .. } => diagnostics,
        other => panic!("expected SceneChecked, got {other:?}"),
    }
}

/// A recording sink shared with the test so the recorded bytes can be read back.
#[derive(Clone, Default)]
struct SharedSink(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl SharedSink {
    fn bytes(&self) -> Vec<u8> {
        self.0.lock().unwrap().clone()
    }
}

impl std::io::Write for SharedSink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

// --- scene family --------------------------------------------------------------------------------

#[test]
fn scene_load_check_save() {
    let root = temp_project();
    let scene = "format: 1\nentities:\n  - components:\n      Transform:\n        translation:\n          - 1.0\n          - 0.0\n          - 0.0\n";
    std::fs::write(root.join("level.yaml"), scene).unwrap();

    let mut engine = Engine::with_project_root(root.path());

    // scene.check — valid.
    match ok(
        &mut engine,
        Command::SceneCheck(SceneCheckParams {
            path: "level.yaml".into(),
        }),
    ) {
        ResponseBody::SceneChecked { valid, diagnostics } => {
            assert!(valid);
            assert!(diagnostics.is_empty());
        }
        other => panic!("{other:?}"),
    }

    // scene.load — happy.
    assert_eq!(
        ok(
            &mut engine,
            Command::SceneLoad(SceneLoadParams {
                path: "level.yaml".into(),
            }),
        ),
        ResponseBody::SceneLoaded { entity_count: 1 },
    );
    assert_eq!(engine.world().entity_count(), 1);
    assert_eq!(engine.frame().as_u64(), 0, "scene.load resets the frame");

    // scene.save — canonical YAML round-trips a Transform.
    ok(
        &mut engine,
        Command::SceneSave(SceneSaveParams {
            path: "out.yaml".into(),
            force: false,
        }),
    );
    let saved = std::fs::read_to_string(root.join("out.yaml")).unwrap();
    assert!(saved.contains("Transform"), "saved scene: {saved}");
    let stray: Vec<_> = std::fs::read_dir(&root)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".tmp"))
        .collect();
    assert!(stray.is_empty(), "scene.save left temps: {stray:?}");
}

#[test]
fn scene_round_trips_byte_identically() {
    // A scene with a scene name, a seed, and a mix of named and unnamed entities. Components list
    // only some fields — the first save materializes the canonical (full) form; the guarantee under
    // test is that reloading and re-saving that canonical form reproduces it byte-for-byte, and that
    // entity `name:` fields (and the scene name) survive the load→save round trip.
    let root = temp_project();
    let source = "format: 1\n\
                  name: level-1\n\
                  seed: 9\n\
                  entities:\n\
                  \x20 - name: hero\n\
                  \x20   components:\n\
                  \x20     Transform:\n\
                  \x20       translation:\n\
                  \x20         - 1.0\n\
                  \x20         - 2.0\n\
                  \x20         - 3.0\n\
                  \x20 - components:\n\
                  \x20     Mesh: {}\n\
                  \x20 - name: key-light\n\
                  \x20   components:\n\
                  \x20     PointLight:\n\
                  \x20       intensity: 2.0\n";

    let mut e1 = Engine::with_project_root(root.path());
    e1.load_inline_scene(source).unwrap();
    ok(
        &mut e1,
        Command::SceneSave(SceneSaveParams {
            path: "canon.yaml".into(),
            force: false,
        }),
    );
    let canonical = std::fs::read_to_string(root.join("canon.yaml")).unwrap();

    // Scene name and both entity names survive; the reserved `Name` never appears as a block.
    assert!(canonical.contains("name: level-1"), "scene: {canonical}");
    assert!(canonical.contains("- name: hero"), "scene: {canonical}");
    assert!(
        canonical.contains("- name: key-light"),
        "scene: {canonical}"
    );
    assert!(canonical.contains("seed: 9"), "scene: {canonical}");
    assert!(
        !canonical.contains("Name:"),
        "the reserved Name component must never be emitted as a block: {canonical}"
    );

    // Byte-identity: reloading the canonical form and re-saving reproduces it exactly.
    let mut e2 = Engine::with_project_root(root.path());
    e2.load_inline_scene(&canonical).unwrap();
    ok(
        &mut e2,
        Command::SceneSave(SceneSaveParams {
            path: "canon2.yaml".into(),
            force: false,
        }),
    );
    let canonical2 = std::fs::read_to_string(root.join("canon2.yaml")).unwrap();
    assert_eq!(
        canonical, canonical2,
        "load→save is not a byte-exact fixed point"
    );
}

#[test]
fn name_survives_load_as_queryable_component() {
    // The entity `name:` field lands in the world as a queryable `Name` component.
    let mut engine = Engine::new();
    engine
        .load_inline_scene(
            "format: 1\nentities:\n  - name: paddle\n    components: {}\n  - components: {}\n",
        )
        .unwrap();

    let ids: Vec<EntityId> = engine.world().entities().collect();

    // The named entity carries Name = "paddle".
    match ok(
        &mut engine,
        Command::ComponentGet(ComponentGetParams {
            entity: ids[0],
            component: "Name".into(),
        }),
    ) {
        ResponseBody::ComponentValue { value } => assert_eq!(value, json!("paddle")),
        other => panic!("{other:?}"),
    }

    // The unnamed entity has no Name component (L3006 component-absent).
    assert_eq!(
        err_code(
            &mut engine,
            Command::ComponentGet(ComponentGetParams {
                entity: ids[1],
                component: "Name".into(),
            }),
        ),
        "L3006",
    );
}

#[test]
fn name_declared_as_a_component_block_is_l1016() {
    // The `name:` field is the one authoring channel; a `Name` component block is rejected at check.
    let root = temp_project();
    std::fs::write(
        root.join("dup.yaml"),
        "format: 1\nentities:\n  - components:\n      Name: hero\n",
    )
    .unwrap();
    let mut engine = Engine::with_project_root(root.path());
    match ok(
        &mut engine,
        Command::SceneCheck(SceneCheckParams {
            path: "dup.yaml".into(),
        }),
    ) {
        ResponseBody::SceneChecked { valid, diagnostics } => {
            assert!(!valid);
            assert!(
                diagnostics.iter().any(|d| d.code.as_str() == "L1016"),
                "expected L1016, got {diagnostics:?}"
            );
        }
        other => panic!("{other:?}"),
    }
    // And the same scene fails to load (check gates the load path).
    assert_eq!(
        err_code(
            &mut engine,
            Command::SceneLoad(SceneLoadParams {
                path: "dup.yaml".into(),
            }),
        ),
        "L1016",
    );
}

#[test]
fn spawn_name_populates_the_name_component() {
    let mut engine = engine();
    let entity = spawn_named(&mut engine, "hero");
    match ok(
        &mut engine,
        Command::ComponentGet(ComponentGetParams {
            entity,
            component: "Name".into(),
        }),
    ) {
        ResponseBody::ComponentValue { value } => assert_eq!(value, json!("hero")),
        other => panic!("{other:?}"),
    }
}

#[test]
fn spawn_with_name_and_name_component_is_l3014() {
    let mut engine = engine();
    let mut components = BTreeMap::new();
    components.insert("Name".to_string(), json!("hero"));
    assert_eq!(
        err_code(
            &mut engine,
            Command::EntitySpawn(EntitySpawnParams {
                name: Some("hero".into()),
                components,
                presentation: false,
            }),
        ),
        "L3014",
    );
    // Checked before spawning: no half-built entity is left behind.
    assert_eq!(engine.world().entity_count(), 0);
}

#[test]
fn a_non_relative_asset_path_is_refused_on_spawn_and_component_set() {
    let mut engine = engine();
    let mut components = BTreeMap::new();
    components.insert("Sprite".to_string(), json!({ "texture": "C:outside.png" }));
    assert_eq!(
        err_code(
            &mut engine,
            Command::EntitySpawn(EntitySpawnParams {
                name: None,
                components,
                presentation: false,
            }),
        ),
        "L1321",
    );
    assert_eq!(engine.world().entity_count(), 0);

    let entity = spawn_one(&mut engine, "Sprite", json!({ "texture": "ok.png" }));
    let diagnostic = dispatch(
        &mut engine,
        Command::ComponentSet(ComponentSetParams {
            entity,
            component: "Sprite".into(),
            value: json!({ "texture": "/etc/x.png" }),
        }),
    )
    .expect_err("an absolute asset path must be refused");
    assert_eq!(diagnostic.code.as_str(), "L1321");
    assert_eq!(diagnostic.path.as_deref(), Some("/texture"));
    assert_eq!(
        component_value(&mut engine, entity, "Sprite")["texture"],
        json!("ok.png")
    );
}

#[test]
fn spawn_without_name_carries_no_name_component() {
    let mut engine = engine();
    let entity = spawn_one(&mut engine, "Transform", json!({}));
    assert_eq!(
        err_code(
            &mut engine,
            Command::ComponentGet(ComponentGetParams {
                entity,
                component: "Name".into(),
            }),
        ),
        "L3006",
    );
}

#[test]
fn destroy_cascades_and_a_dangling_parent_save_is_l1018() {
    let root = temp_project();
    let mut engine = Engine::with_project_root(root.path());
    engine
        .load_inline_scene("format: 1\nentities: []\n")
        .unwrap();

    // `entity.destroy` cascades: destroying a parent takes its child with it.
    let parent = spawn_named(&mut engine, "parent");
    let doomed = spawn_child(&mut engine, "doomed", parent);
    ok(
        &mut engine,
        Command::EntityDestroy(EntityDestroyParams { entity: parent }),
    );
    assert!(
        !engine.world().is_alive(doomed),
        "the child dies with its parent"
    );

    // A hand-written `Parent` naming a dead id is left verbatim.
    let (child, ghost) = spawn_dangling_child(&mut engine, "child");
    match ok(
        &mut engine,
        Command::ComponentGet(ComponentGetParams {
            entity: child,
            component: "Parent".into(),
        }),
    ) {
        ResponseBody::ComponentValue { value } => assert_eq!(
            value,
            json!({ "index": ghost.index, "generation": ghost.generation }),
            "the dangling Parent is left verbatim"
        ),
        other => panic!("{other:?}"),
    }

    // Save refuses to write a hierarchy that would reload corrupt.
    assert_eq!(
        err_code(
            &mut engine,
            Command::SceneSave(SceneSaveParams {
                path: "out.yaml".into(),
                force: false,
            }),
        ),
        "L1018",
    );
}

/// Spawns a named entity at `x` (a `Transform` translation), parented when `parent` is given.
fn spawn_at(engine: &mut Engine, name: &str, x: f32, parent: Option<EntityId>) -> EntityId {
    let mut components = BTreeMap::new();
    components.insert(
        "Transform".to_string(),
        json!({ "translation": [x, 0.0, 0.0] }),
    );
    if let Some(parent) = parent {
        components.insert(
            "Parent".to_string(),
            json!({ "index": parent.index(), "generation": parent.generation() }),
        );
    }
    match ok(
        engine,
        Command::EntitySpawn(EntitySpawnParams {
            name: Some(name.to_string()),
            components,
            presentation: false,
        }),
    ) {
        ResponseBody::Spawned { entity } => entity,
        other => panic!("expected Spawned, got {other:?}"),
    }
}

fn reparent_command(entity: EntityId, parent: Option<EntityId>, keep: ReparentKeep) -> Command {
    Command::EntityReparent(EntityReparentParams {
        entity,
        parent,
        keep,
    })
}

/// `query.entities {world: true}`: the entity's reported world translation.
fn world_translation(engine: &mut Engine, entity: EntityId) -> [f32; 3] {
    let body = ok(
        engine,
        Command::QueryEntities(QueryEntitiesParams {
            filter: vec!["Transform".into()],
            include: vec![],
            world: true,
            entities: None,
        }),
    );
    let ResponseBody::QueryResult { entities } = body else {
        panic!("expected QueryResult");
    };
    entities
        .iter()
        .find(|m| m.entity == entity)
        .and_then(|m| m.world)
        .expect("a world transform")
        .translation
}

fn assert_near(a: [f32; 3], b: [f32; 3]) {
    for axis in 0..3 {
        assert!((a[axis] - b[axis]).abs() < 1e-4, "{a:?} vs {b:?}");
    }
}

fn sim_hash(engine: &mut Engine) -> ludion_protocol::WireHash {
    match ok(engine, Command::SimHash) {
        ResponseBody::SimHash { hash } => hash,
        other => panic!("{other:?}"),
    }
}

#[test]
fn reparent_keeps_the_world_or_the_local_pose_and_its_reply_undoes_it() {
    let mut engine = engine();
    let parent = spawn_at(&mut engine, "parent", 10.0, None);
    let child = spawn_at(&mut engine, "child", 1.0, None);
    let original = match ok(
        &mut engine,
        Command::ComponentGet(ComponentGetParams {
            entity: child,
            component: "Transform".into(),
        }),
    ) {
        ResponseBody::ComponentValue { value } => value,
        other => panic!("{other:?}"),
    };

    let reply = ok(
        &mut engine,
        reparent_command(child, Some(parent), ReparentKeep::World),
    );
    assert_eq!(
        reply,
        ResponseBody::Reparented {
            previous_parent: None,
            previous_transform: Some(original.clone()),
        }
    );
    assert_near(world_translation(&mut engine, child), [1.0, 0.0, 0.0]);

    // Undo: the reply's parent with keep local, then its Transform.
    ok(
        &mut engine,
        reparent_command(child, None, ReparentKeep::Local),
    );
    ok(
        &mut engine,
        Command::ComponentSet(ComponentSetParams {
            entity: child,
            component: "Transform".into(),
            value: original.clone(),
        }),
    );
    assert_eq!(
        ok(
            &mut engine,
            Command::ComponentGet(ComponentGetParams {
                entity: child,
                component: "Transform".into(),
            }),
        ),
        ResponseBody::ComponentValue { value: original }
    );
    assert_eq!(
        err_code(
            &mut engine,
            Command::ComponentGet(ComponentGetParams {
                entity: child,
                component: "Parent".into(),
            }),
        ),
        "L3006"
    );

    // Keep local: the entity moves with its new parent.
    ok(
        &mut engine,
        reparent_command(child, Some(parent), ReparentKeep::Local),
    );
    assert_near(world_translation(&mut engine, child), [11.0, 0.0, 0.0]);
}

#[test]
fn a_cycle_reparent_is_l1224_and_changes_nothing() {
    let mut engine = engine();
    let a = spawn_at(&mut engine, "a", 1.0, None);
    let b = spawn_at(&mut engine, "b", 2.0, Some(a));
    let c = spawn_at(&mut engine, "c", 3.0, Some(b));
    let before = sim_hash(&mut engine);
    for (child, parent) in [(a, c), (a, b), (a, a)] {
        assert_eq!(
            err_code(
                &mut engine,
                reparent_command(child, Some(parent), ReparentKeep::World)
            ),
            "L1224"
        );
    }
    assert_eq!(sim_hash(&mut engine), before);
}

#[test]
fn destroy_returns_the_subtree_parent_first_and_the_undo_rebuilds_it() {
    let mut engine = engine();
    let root = spawn_at(&mut engine, "root", 1.0, None);
    let x = spawn_at(&mut engine, "x", 2.0, Some(root));
    let y = spawn_at(&mut engine, "y", 3.0, Some(root));
    let z = spawn_at(&mut engine, "z", 4.0, Some(x));

    let ResponseBody::EntityDestroyed {
        components,
        descendants,
    } = ok(
        &mut engine,
        Command::EntityDestroy(EntityDestroyParams { entity: root }),
    )
    else {
        panic!("expected EntityDestroyed");
    };
    for id in [root, x, y, z] {
        assert!(!engine.world().is_alive(id));
    }
    let order: Vec<EntityId> = descendants.iter().map(|d| d.entity).collect();
    let at = |id: EntityId| order.iter().position(|e| *e == id).unwrap();
    assert_eq!(order.len(), 3);
    assert!(at(x) < at(z), "a parent precedes its child: {order:?}");

    // Respawn root, then each descendant in order, remapping the old ids in their Parent values.
    let mut fresh: BTreeMap<EntityId, EntityId> = BTreeMap::new();
    let spawn = |engine: &mut Engine, components: BTreeMap<String, Value>| match ok(
        engine,
        Command::EntitySpawn(EntitySpawnParams {
            name: None,
            components,
            presentation: false,
        }),
    ) {
        ResponseBody::Spawned { entity } => entity,
        other => panic!("{other:?}"),
    };
    fresh.insert(root, spawn(&mut engine, components));
    for destroyed in descendants {
        let mut components = destroyed.components;
        let old = components["Parent"].clone();
        let old = EntityId::new(
            old["index"].as_u64().unwrap() as u32,
            old["generation"].as_u64().unwrap() as u32,
        );
        let new = fresh[&old];
        components.insert(
            "Parent".into(),
            json!({ "index": new.index(), "generation": new.generation() }),
        );
        fresh.insert(destroyed.entity, spawn(&mut engine, components));
    }

    // Same shape and the same Transforms, matched by name.
    let ResponseBody::QueryResult { entities } = ok(
        &mut engine,
        Command::QueryEntities(QueryEntitiesParams {
            filter: vec!["Name".into()],
            include: vec!["Name".into(), "Transform".into(), "Parent".into()],
            world: false,
            entities: None,
        }),
    ) else {
        panic!("expected QueryResult");
    };
    let by_id: BTreeMap<EntityId, &ludion_protocol::response::EntityMatch> =
        entities.iter().map(|m| (m.entity, m)).collect();
    let expect = [
        (root, None, 1.0, "root"),
        (x, Some(root), 2.0, "x"),
        (y, Some(root), 3.0, "y"),
        (z, Some(x), 4.0, "z"),
    ];
    for (old, parent, tx, label) in expect {
        let new = fresh[&old];
        assert_eq!(by_id[&new].components["Name"], json!(label));
        assert_eq!(
            by_id[&new].components["Transform"]["translation"],
            json!([tx, 0.0, 0.0])
        );
        match parent {
            None => assert!(!by_id[&new].components.contains_key("Parent")),
            Some(parent) => {
                let want = fresh[&parent];
                assert_eq!(
                    by_id[&new].components["Parent"],
                    json!({ "index": want.index(), "generation": want.generation() })
                );
            }
        }
    }
    let map = ludion_ecs::ChildMap::build(engine.world());
    assert_eq!(map.children(fresh[&root]).len(), 2);
    assert_eq!(map.descendants(fresh[&root]).len(), 3);
}

#[test]
fn parent_index_remaps_across_a_destroy_and_survives_reload() {
    let root = temp_project();
    let mut engine = Engine::with_project_root(root.path());
    engine
        .load_inline_scene("format: 1\nseed: 5\nentities: []\n")
        .unwrap();

    // Document order A, B, C; C parents B.
    let a = spawn_named(&mut engine, "A");
    let b = spawn_named(&mut engine, "B");
    let _c = spawn_child(&mut engine, "C", b);

    // Destroy the unrelated earlier entity A, so live slot indices no longer equal document
    // positions (B and C shift down by one on save).
    ok(
        &mut engine,
        Command::EntityDestroy(EntityDestroyParams { entity: a }),
    );
    assert_ne!(
        b.index, 0,
        "precondition: B's live slot is not document position 0"
    );

    ok(
        &mut engine,
        Command::SceneSave(SceneSaveParams {
            path: "out.yaml".into(),
            force: false,
        }),
    );
    let saved = std::fs::read_to_string(root.join("out.yaml")).unwrap();
    // C's Parent must be remapped to B's new document position (0), not B's live slot index.
    assert!(saved.contains("Parent:"), "saved scene: {saved}");
    assert!(
        saved.contains("index: 0"),
        "Parent must point at B's document position 0: {saved}"
    );

    // Reload and confirm the hierarchy is intact: C (document position 1) parents B (position 0).
    let mut reloaded = Engine::with_project_root(root.path());
    reloaded.load_inline_scene(&saved).unwrap();
    let ids: Vec<EntityId> = reloaded.world().entities().collect();
    assert_eq!(ids.len(), 2);
    match ok(
        &mut reloaded,
        Command::ComponentGet(ComponentGetParams {
            entity: ids[0],
            component: "Name".into(),
        }),
    ) {
        ResponseBody::ComponentValue { value } => assert_eq!(value, json!("B")),
        other => panic!("{other:?}"),
    }
    match ok(
        &mut reloaded,
        Command::ComponentGet(ComponentGetParams {
            entity: ids[1],
            component: "Parent".into(),
        }),
    ) {
        ResponseBody::ComponentValue { value } => assert_eq!(
            value,
            json!({ "index": 0, "generation": 0 }),
            "C's Parent resolves to B at its reloaded document position"
        ),
        other => panic!("{other:?}"),
    }
}

/// The four `Parent` structural checks in `check-scene`: out-of-range index, nonzero generation,
/// self-parent (each `L1017` with the pointer at the offending value), and a valid reference.
#[test]
fn scene_check_reports_a_missing_mesh_document() {
    let root = temp_project();
    let mut engine = Engine::with_project_root(root.path());
    std::fs::write(
        root.join("rock.yaml"),
        "format: 1
entities:
  - name: rock
    components:
      Mesh:
        shape:
          asset: gone.mesh.yaml
",
    )
    .unwrap();
    match ok(
        &mut engine,
        Command::SceneCheck(SceneCheckParams {
            path: "rock.yaml".into(),
        }),
    ) {
        ResponseBody::SceneChecked { valid, diagnostics } => {
            assert!(!valid, "{diagnostics:?}");
            let d = diagnostics
                .iter()
                .find(|d| d.code.as_str() == "L1101")
                .expect("expected L1101");
            assert_eq!(
                d.path.as_deref(),
                Some("/entities/0/components/Mesh/shape/asset")
            );
        }
        other => panic!("expected SceneChecked, got {other:?}"),
    }
}

#[test]
fn check_scene_validates_parent_references() {
    let root = temp_project();

    let out_of_range = scene_check_diagnostics(
        &root,
        "range.yaml",
        "format: 1\nentities:\n  - components:\n      Parent:\n        index: 5\n        generation: 0\n",
    );
    let d = out_of_range
        .iter()
        .find(|d| d.code.as_str() == "L1017")
        .expect("expected L1017");
    assert_eq!(
        d.path.as_deref(),
        Some("/entities/0/components/Parent/index")
    );

    let bad_generation = scene_check_diagnostics(
        &root,
        "gen.yaml",
        "format: 1\nentities:\n  - components: {}\n  - components:\n      Parent:\n        index: 0\n        generation: 3\n",
    );
    let d = bad_generation
        .iter()
        .find(|d| d.code.as_str() == "L1017")
        .expect("expected L1017");
    assert_eq!(
        d.path.as_deref(),
        Some("/entities/1/components/Parent/generation")
    );

    let self_parent = scene_check_diagnostics(
        &root,
        "self.yaml",
        "format: 1\nentities:\n  - components:\n      Parent:\n        index: 0\n        generation: 0\n",
    );
    let d = self_parent
        .iter()
        .find(|d| d.code.as_str() == "L1017")
        .expect("expected L1017");
    assert_eq!(
        d.path.as_deref(),
        Some("/entities/0/components/Parent/index")
    );

    let valid = scene_check_diagnostics(
        &root,
        "ok.yaml",
        "format: 1\nentities:\n  - components: {}\n  - components:\n      Parent:\n        index: 0\n        generation: 0\n",
    );
    assert!(
        valid.iter().all(|d| d.code.as_str() != "L1017"),
        "a valid Parent must pass: {valid:?}"
    );
}

/// The generalized `scene.save` remap (`Plan/physics.md` W3): `Joint`'s `a`/`b` remap to document
/// positions across a destroy the same way `Parent` does, and survive a reload.
#[test]
fn joint_refs_remap_across_a_destroy_and_survive_reload() {
    let root = temp_project();
    let mut engine = Engine::with_project_root(root.path());
    engine
        .load_inline_scene("format: 1\nseed: 5\nentities: []\n")
        .unwrap();

    // Document order A, B, C; the joint carrier D names A and B.
    let a = spawn_named(&mut engine, "A");
    let b = spawn_named(&mut engine, "B");
    let c = spawn_named(&mut engine, "C");
    let _d = spawn_joint(&mut engine, "D", a, b);

    // Destroy the unrelated middle entity C, so live slot indices no longer equal document
    // positions for D's remaining siblings.
    ok(
        &mut engine,
        Command::EntityDestroy(EntityDestroyParams { entity: c }),
    );

    ok(
        &mut engine,
        Command::SceneSave(SceneSaveParams {
            path: "out.yaml".into(),
            force: false,
        }),
    );
    let saved = std::fs::read_to_string(root.join("out.yaml")).unwrap();
    assert!(saved.contains("Joint:"), "saved scene: {saved}");

    // Reload and confirm D's `a`/`b` still resolve to A and B at their reloaded document positions.
    let mut reloaded = Engine::with_project_root(root.path());
    reloaded.load_inline_scene(&saved).unwrap();
    let ids: Vec<EntityId> = reloaded.world().entities().collect();
    assert_eq!(ids.len(), 3, "A, B, D survive; C was destroyed");
    match ok(
        &mut reloaded,
        Command::ComponentGet(ComponentGetParams {
            entity: ids[2],
            component: "Joint".into(),
        }),
    ) {
        ResponseBody::ComponentValue { value } => {
            assert_eq!(
                value["a"],
                json!({ "index": 0, "generation": 0 }),
                "D's `a` resolves to A at its reloaded document position"
            );
            assert_eq!(
                value["b"],
                json!({ "index": 1, "generation": 0 }),
                "D's `b` resolves to B at its reloaded document position"
            );
        }
        other => panic!("{other:?}"),
    }
}

/// The optional entity references (`PatternPlayer.target`, `Volley.source`) remap across a destroy
/// like `Joint`'s, an absent target stays absent, and a dead one is saved as `null` rather than
/// refusing the save (a shooter dying with bullets in flight is ordinary gameplay).
#[test]
fn optional_entity_refs_remap_and_null_out_on_save() {
    let root = temp_project();
    let mut engine = Engine::with_project_root(root.path());
    engine
        .load_inline_scene(
            "format: 1
seed: 5
entities: []
",
        )
        .unwrap();

    let a = spawn_named(&mut engine, "A");
    let b = spawn_named(&mut engine, "B");
    let shooter = spawn_named(&mut engine, "shooter");
    let ref_to = |id: EntityId| json!({ "index": id.index, "generation": id.generation });
    let _aimed = spawn_with(
        &mut engine,
        "aimed",
        "PatternPlayer",
        json!({ "pattern": "", "started": 0, "target": ref_to(b) }),
    );
    let _untargeted = spawn_with(
        &mut engine,
        "untargeted",
        "PatternPlayer",
        json!({ "pattern": "", "started": 0, "target": null }),
    );
    let _orphaned = spawn_with(
        &mut engine,
        "orphaned",
        "PatternPlayer",
        json!({ "pattern": "", "started": 0, "target": ref_to(shooter) }),
    );
    let _volley = spawn_with(
        &mut engine,
        "volley",
        "Volley",
        json!({ "source": ref_to(shooter) }),
    );
    let _kept = spawn_with(
        &mut engine,
        "kept",
        "Volley",
        json!({ "source": ref_to(b) }),
    );

    // Destroying A shifts every later document position down by one; destroying the shooter
    // leaves two references dangling.
    for entity in [a, shooter] {
        ok(
            &mut engine,
            Command::EntityDestroy(EntityDestroyParams { entity }),
        );
    }

    let mut reloaded = save_and_reload(&mut engine, &root);
    let ids: Vec<EntityId> = reloaded.world().entities().collect();
    // Document order after the destroys: B, aimed, untargeted, orphaned, volley, kept.
    assert_eq!(ids.len(), 6);
    let target =
        |engine: &mut Engine, id| component_value(engine, id, "PatternPlayer")["target"].clone();
    let source = |engine: &mut Engine, id| component_value(engine, id, "Volley")["source"].clone();
    assert_eq!(
        target(&mut reloaded, ids[1]),
        json!({ "index": 0, "generation": 0 }),
        "the aimed player's target follows B to its new document position"
    );
    assert_eq!(
        target(&mut reloaded, ids[2]),
        Value::Null,
        "no target stays none"
    );
    assert_eq!(
        target(&mut reloaded, ids[3]),
        Value::Null,
        "a dead target saves as none"
    );
    assert_eq!(
        source(&mut reloaded, ids[4]),
        Value::Null,
        "a dead source saves as none"
    );
    assert_eq!(
        source(&mut reloaded, ids[5]),
        json!({ "index": 0, "generation": 0 }),
        "a live source follows B to its new document position"
    );
}

/// One element of a sanctioned reference collection; the reference is nullable.
#[derive(serde::Serialize, serde::Deserialize, schemars::JsonSchema, Clone, Debug, PartialEq)]
struct Slot {
    #[schemars(with = "Option<ludion_ecs::EntityRefSchema>")]
    who: Option<EntityId>,
}

#[derive(serde::Serialize, serde::Deserialize, schemars::JsonSchema, Clone, Debug, PartialEq)]
struct Roster {
    #[schemars(with = "ludion_ecs::EntityRefCollection<Vec<Slot>>")]
    slots: Vec<Slot>,
}

#[derive(serde::Serialize, serde::Deserialize, schemars::JsonSchema, Clone, Debug, PartialEq)]
struct Ledger {
    #[schemars(with = "ludion_ecs::EntityRefCollection<BTreeMap<String, Slot>>")]
    by_name: BTreeMap<String, Slot>,
}

/// One element of a sanctioned collection whose reference is required.
#[derive(serde::Serialize, serde::Deserialize, schemars::JsonSchema, Clone, Debug, PartialEq)]
struct Post {
    #[schemars(with = "ludion_ecs::EntityRefSchema")]
    who: EntityId,
}

#[derive(serde::Serialize, serde::Deserialize, schemars::JsonSchema, Clone, Debug, PartialEq)]
struct Duty {
    #[schemars(with = "ludion_ecs::EntityRefCollection<Vec<Post>>")]
    posts: Vec<Post>,
}

fn collection_engine(root: &std::path::Path) -> Engine {
    let mut engine = Engine::builder()
        .components(|r| {
            r.register::<Roster>("Roster")?;
            r.register::<Ledger>("Ledger")?;
            r.register::<Duty>("Duty")
        })
        .project_root(root)
        .build()
        .unwrap();
    engine
        .load_inline_scene("format: 1\nseed: 5\nentities: []\n")
        .unwrap();
    engine
}

/// A sanctioned list and map remap element by element on save, a dead target nulls its own
/// element only, and a snapshot restore round-trips the component.
#[test]
fn collection_refs_follow_their_entities_through_save_and_snapshot() {
    let root = temp_project();
    let mut engine = collection_engine(&root);
    let a = spawn_named(&mut engine, "A");
    let b = spawn_named(&mut engine, "B");
    let c = spawn_named(&mut engine, "C");
    let ref_to =
        |id: EntityId| json!({ "who": { "index": id.index, "generation": id.generation } });
    spawn_with(
        &mut engine,
        "roster",
        "Roster",
        json!({ "slots": [ref_to(b), ref_to(c), { "who": null }] }),
    );
    spawn_with(
        &mut engine,
        "ledger",
        "Ledger",
        json!({ "by_name": { "x": ref_to(c), "w": ref_to(b) } }),
    );

    let snapshot = match ok(&mut engine, Command::EngineSnapshot) {
        ResponseBody::Snapshot { snapshot } => snapshot,
        other => panic!("{other:?}"),
    };
    let mut restored = Engine::builder()
        .components(|r| {
            r.register::<Roster>("Roster")?;
            r.register::<Ledger>("Ledger")?;
            r.register::<Duty>("Duty")
        })
        .build()
        .unwrap();
    match ok(
        &mut restored,
        Command::EngineRestore(EngineRestoreParams { snapshot }),
    ) {
        ResponseBody::Restored { report } => assert!(report.is_clean(), "{report:?}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(engine.world_hash().unwrap(), restored.world_hash().unwrap());

    // Destroying A shifts every later position down by one; destroying C leaves two elements dangling.
    for entity in [a, c] {
        ok(
            &mut engine,
            Command::EntityDestroy(EntityDestroyParams { entity }),
        );
    }
    ok(
        &mut engine,
        Command::SceneSave(SceneSaveParams {
            path: "out.yaml".into(),
            force: false,
        }),
    );
    let saved = std::fs::read_to_string(root.join("out.yaml")).unwrap();
    let mut reloaded = collection_engine(&root);
    reloaded.load_inline_scene(&saved).unwrap();
    let ids: Vec<EntityId> = reloaded.world().entities().collect();
    // Document order after the destroys: B, roster, ledger.
    assert_eq!(ids.len(), 3);
    let b_ref = json!({ "who": { "index": 0, "generation": 0 } });
    let none = json!({ "who": null });
    assert_eq!(
        component_value(&mut reloaded, ids[1], "Roster")["slots"],
        json!([b_ref, none, none]),
        "B follows to position 0; the dead C and the empty slot are none"
    );
    assert_eq!(
        component_value(&mut reloaded, ids[2], "Ledger")["by_name"],
        json!({ "w": b_ref, "x": none }),
    );
}

/// `IkTargets` is a sanctioned collection: its entity targets follow their entities through save,
/// reload and snapshot, and a despawned one saves as `entity: null`, which reloads.
#[test]
fn ik_target_entities_follow_their_entities_through_save_and_snapshot() {
    let root = temp_project();
    let mut engine = collection_engine(&root);
    let a = spawn_named(&mut engine, "A");
    let b = spawn_named(&mut engine, "B");
    let c = spawn_named(&mut engine, "C");
    let target = |id: EntityId| {
        json!({
            "entity": { "index": id.index, "generation": id.generation },
            "offset": [0.0, 0.125, 0.0],
            "weight": 1.0,
        })
    };
    spawn_with(
        &mut engine,
        "rig",
        "IkTargets",
        json!({ "targets": { "hand_l": target(b), "hand_r": target(c) } }),
    );

    let snapshot = match ok(&mut engine, Command::EngineSnapshot) {
        ResponseBody::Snapshot { snapshot } => snapshot,
        other => panic!("{other:?}"),
    };
    let mut restored = Engine::builder().build().unwrap();
    match ok(
        &mut restored,
        Command::EngineRestore(EngineRestoreParams { snapshot }),
    ) {
        ResponseBody::Restored { report } => assert!(report.is_clean(), "{report:?}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(engine.world_hash().unwrap(), restored.world_hash().unwrap());

    // Destroying A shifts B down; destroying C leaves `hand_r` dangling.
    for entity in [a, c] {
        ok(
            &mut engine,
            Command::EntityDestroy(EntityDestroyParams { entity }),
        );
    }
    ok(
        &mut engine,
        Command::SceneSave(SceneSaveParams {
            path: "out.yaml".into(),
            force: false,
        }),
    );
    let saved = std::fs::read_to_string(root.join("out.yaml")).unwrap();
    let mut reloaded = collection_engine(&root);
    reloaded
        .load_inline_scene(&saved)
        .expect("a nulled target validates (no L1673)");
    let ids: Vec<EntityId> = reloaded.world().entities().collect();
    assert_eq!(ids.len(), 2, "B and the rig");
    let targets = component_value(&mut reloaded, ids[1], "IkTargets")["targets"].clone();
    assert_eq!(
        targets["hand_l"]["entity"],
        json!({ "index": 0, "generation": 0 }),
        "B follows to position 0"
    );
    assert_eq!(targets["hand_l"]["offset"], json!([0.0, 0.125, 0.0]));
    assert_eq!(
        targets["hand_r"].get("entity").unwrap_or(&Value::Null),
        &Value::Null,
        "the dead C is none"
    );

    // The nulled target saves again and reloads again.
    ok(
        &mut reloaded,
        Command::SceneSave(SceneSaveParams {
            path: "again.yaml".into(),
            force: true,
        }),
    );
    let again = std::fs::read_to_string(root.join("again.yaml")).unwrap();
    collection_engine(&root).load_inline_scene(&again).unwrap();
}

/// A required element reference whose target is gone refuses the save like a single required field.
#[test]
fn a_required_collection_ref_naming_a_despawned_entity_is_l1018_on_save() {
    let root = temp_project();
    let mut engine = collection_engine(&root);
    let a = spawn_named(&mut engine, "a");
    let b = spawn_named(&mut engine, "b");
    let ref_to =
        |id: EntityId| json!({ "who": { "index": id.index, "generation": id.generation } });
    spawn_with(
        &mut engine,
        "duty",
        "Duty",
        json!({ "posts": [ref_to(a), ref_to(b)] }),
    );
    ok(
        &mut engine,
        Command::EntityDestroy(EntityDestroyParams { entity: b }),
    );
    assert_eq!(
        err_code(
            &mut engine,
            Command::SceneSave(SceneSaveParams {
                path: "out.yaml".into(),
                force: false,
            }),
        ),
        "L1018",
    );
}

/// A `Joint` naming a despawned entity cannot be expressed as a valid scene — `scene.save` refuses
/// it with the same `L1018` `Parent` uses, generalized.
#[test]
fn a_joint_naming_a_despawned_entity_is_l1018_on_save() {
    let root = temp_project();
    let mut engine = Engine::with_project_root(root.path());
    engine
        .load_inline_scene("format: 1\nentities: []\n")
        .unwrap();

    let a = spawn_named(&mut engine, "a");
    let b = spawn_named(&mut engine, "b");
    let _carrier = spawn_joint(&mut engine, "carrier", a, b);

    ok(
        &mut engine,
        Command::EntityDestroy(EntityDestroyParams { entity: b }),
    );

    assert_eq!(
        err_code(
            &mut engine,
            Command::SceneSave(SceneSaveParams {
                path: "out.yaml".into(),
                force: false,
            }),
        ),
        "L1018",
    );
}

/// Two entities that `Parent` each other form a loop no scene can hold, so `scene.save` refuses it
/// with `L1018` and names the chain.
#[test]
fn a_parent_cycle_is_l1018_on_save() {
    let root = temp_project();
    let mut engine = Engine::with_project_root(root.path());
    engine
        .load_inline_scene(
            "format: 1
entities: []
",
        )
        .unwrap();

    let a = spawn_named(&mut engine, "a");
    let b = spawn_child(&mut engine, "b", a);
    force_parent(&mut engine, a, b);

    let error = save_err(&mut engine);
    assert_eq!(
        error.message,
        format!(
            "cannot save: the `Parent` links form a cycle: entity {a} (`a`) -> entity {b} (`b`) -> entity {a} (`a`)"
        )
    );
    assert_eq!(
        error.help.as_deref(),
        Some(
            "a hierarchy is a tree — `component.set` one `Parent` in the loop to another entity, \
             or `component.remove` it to make that entity a root"
        )
    );
}

/// Points `entity`'s `PatternPlayer.target` at `entity` itself, through the world: the wire refuses it.
fn force_pattern_self_target(engine: &mut Engine, entity: EntityId) {
    let mut player = engine
        .world()
        .get::<ludion_engine::PatternPlayer>(entity)
        .unwrap()
        .unwrap()
        .clone();
    player.target = Some(entity);
    engine.world_mut().insert(entity, player).unwrap();
}

/// Points `entity`'s `component` at `entity` itself, through `component.set`.
fn set_self_reference(engine: &mut Engine, entity: EntityId, component: &str, field: Option<&str>) {
    let this = json!({ "index": entity.index, "generation": entity.generation });
    let mut value = component_value(engine, entity, component);
    match field {
        Some(field) => value[field] = this,
        None => value = this,
    }
    ok(
        engine,
        Command::ComponentSet(ComponentSetParams {
            entity,
            component: component.into(),
            value,
        }),
    );
}

fn save_err(engine: &mut Engine) -> Diagnostic {
    let error = dispatch(
        engine,
        Command::SceneSave(SceneSaveParams {
            path: "out.yaml".into(),
            force: false,
        }),
    )
    .expect_err("the save should be refused");
    assert_eq!(error.code.as_str(), "L1018");
    error
}

fn save_err_message(engine: &mut Engine) -> String {
    save_err(engine).message
}

/// `PatternPlayer.target` forbids naming its own carrier (aiming at yourself is a zero vector), and
/// a save refuses it with `L1018` even though the field is optional — nulling it would lose data.
#[test]
fn a_pattern_player_targeting_its_carrier_is_l1018_on_save() {
    let root = temp_project();
    let mut engine = Engine::with_project_root(root.path());
    engine
        .load_inline_scene("format: 1\nentities: []\n")
        .unwrap();
    let player = spawn_with(
        &mut engine,
        "player",
        "PatternPlayer",
        json!({ "pattern": "", "started": 0, "target": null }),
    );
    force_pattern_self_target(&mut engine, player);

    let message = save_err_message(&mut engine);
    assert!(message.contains("`target` pointing at itself"), "{message}");
}

/// `Parent` never allows self-reference: a save refuses it rather than writing a scene that would
/// fail `L1017` on reload.
#[test]
fn a_parent_naming_its_carrier_is_l1018_on_save() {
    let root = temp_project();
    let mut engine = Engine::with_project_root(root.path());
    engine
        .load_inline_scene("format: 1\nentities: []\n")
        .unwrap();
    let other = spawn_named(&mut engine, "other");
    let child = spawn_child(&mut engine, "child", other);
    force_parent(&mut engine, child, child);

    let message = save_err_message(&mut engine);
    assert!(
        message.contains("has a `Parent` pointing at itself"),
        "{message}"
    );
}

/// `Volley.source` allows naming its own carrier: the save writes the carrier's own document
/// position and the reload resolves it to the same entity.
#[test]
fn a_volley_sourced_by_its_carrier_saves_and_round_trips() {
    let root = temp_project();
    let mut engine = Engine::with_project_root(root.path());
    engine
        .load_inline_scene("format: 1\nentities: []\n")
        .unwrap();
    let _first = spawn_named(&mut engine, "first");
    let volley = spawn_with(&mut engine, "volley", "Volley", json!({ "source": null }));
    set_self_reference(&mut engine, volley, "Volley", Some("source"));

    let mut reloaded = save_and_reload(&mut engine, &root);
    let ids: Vec<EntityId> = reloaded.world().entities().collect();
    assert_eq!(ids.len(), 2);
    assert_eq!(
        component_value(&mut reloaded, ids[1], "Volley")["source"],
        json!({ "index": 1, "generation": 0 }),
        "the volley's source resolves to the volley itself"
    );
}

#[test]
fn scene_load_missing_file_is_l1015() {
    let root = temp_project();
    let mut engine = Engine::with_project_root(root.path());
    assert_eq!(
        err_code(
            &mut engine,
            Command::SceneLoad(SceneLoadParams {
                path: "nope.yaml".into(),
            }),
        ),
        "L1015",
    );
}

// --- scene.save: conflict base, destination guards, findings -------------------------------------

const EMPTY_SCENE: &str = "format: 1\nseed: 7\nentities: []\n";

fn save_cmd(path: &str, force: bool) -> Command {
    Command::SceneSave(SceneSaveParams {
        path: path.into(),
        force,
    })
}

fn load_cmd(path: &str) -> Command {
    Command::SceneLoad(SceneLoadParams { path: path.into() })
}

/// A root with `a.yaml` on disk and an engine that loaded it.
fn loaded_root() -> (PathBuf, Scratched<Engine>) {
    let root = temp_project();
    std::fs::write(root.join("a.yaml"), EMPTY_SCENE).unwrap();
    let mut engine = Engine::with_project_root(root.path());
    ok(&mut engine, load_cmd("a.yaml"));
    (root.path().to_path_buf(), root.holding(engine))
}

#[test]
fn scene_save_refuses_a_file_changed_since_load_and_force_overrides() {
    let (root, mut engine) = loaded_root();
    // A hand edit the engine never saw (a comment keeps the scene valid but not byte-equal).
    let edited = format!("# hand edit\n{EMPTY_SCENE}");
    std::fs::write(root.join("a.yaml"), &edited).unwrap();
    assert_eq!(err_code(&mut engine, save_cmd("a.yaml", false)), "L3058");
    assert_eq!(
        std::fs::read_to_string(root.join("a.yaml")).unwrap(),
        edited
    );

    ok(&mut engine, save_cmd("a.yaml", true));
    assert_eq!(
        std::fs::read_to_string(root.join("a.yaml")).unwrap(),
        EMPTY_SCENE
    );
    ok(&mut engine, save_cmd("a.yaml", false));
}

#[test]
fn scene_save_after_load_and_save_passes_repeatedly() {
    let (root, mut engine) = loaded_root();
    std::fs::write(root.join("a.yaml"), format!("# note\n{EMPTY_SCENE}")).unwrap();
    ok(&mut engine, load_cmd("a.yaml"));
    ok(&mut engine, save_cmd("a.yaml", false));
    ok(&mut engine, save_cmd("a.yaml", false));
}

#[test]
fn scene_save_over_a_file_never_loaded_is_a_conflict() {
    let root = temp_project();
    let theirs = "format: 1\nseed: 9\nentities: []\n";
    std::fs::write(root.join("other.yaml"), theirs).unwrap();
    let mut engine = Engine::with_project_root(root.path());
    engine.load_inline_scene(EMPTY_SCENE).unwrap();
    assert_eq!(
        err_code(&mut engine, save_cmd("other.yaml", false)),
        "L3058"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("other.yaml")).unwrap(),
        theirs
    );
}

#[test]
fn scene_save_over_identical_bytes_or_a_missing_file_passes() {
    let root = temp_project();
    std::fs::write(root.join("same.yaml"), EMPTY_SCENE).unwrap();
    let mut engine = Engine::with_project_root(root.path());
    engine.load_inline_scene(EMPTY_SCENE).unwrap();
    ok(&mut engine, save_cmd("same.yaml", false));
    ok(&mut engine, save_cmd("fresh.yaml", false));
    let (root, mut engine) = loaded_root();
    std::fs::remove_file(root.join("a.yaml")).unwrap();
    ok(&mut engine, save_cmd("a.yaml", false));
}

#[test]
fn scene_save_refuses_a_generated_destination_even_with_force() {
    let root = temp_project();
    std::fs::write(
        root.join("gen.yaml"),
        "format: 1\ngenerated_from: maps/x.map.yaml\nentities: []\n",
    )
    .unwrap();
    let mut engine = Engine::with_project_root(root.path());
    engine.load_inline_scene(EMPTY_SCENE).unwrap();
    for force in [false, true] {
        assert_eq!(err_code(&mut engine, save_cmd("gen.yaml", force)), "L1267");
    }
    assert!(
        std::fs::read_to_string(root.join("gen.yaml"))
            .unwrap()
            .contains("generated_from")
    );
}

#[test]
fn scene_save_refuses_a_kind_document_destination_even_with_force() {
    let root = temp_project();
    let prefab = "format: 1\nkind: prefab\nname: p\nentities: []\n";
    std::fs::write(root.join("p.yaml"), prefab).unwrap();
    let mut engine = Engine::with_project_root(root.path());
    engine.load_inline_scene(EMPTY_SCENE).unwrap();
    for force in [false, true] {
        let error = dispatch(&mut engine, save_cmd("p.yaml", force)).unwrap_err();
        assert_eq!(error.code.as_str(), "L3059");
        assert!(error.help.unwrap().contains("prefab.apply"));
    }
    assert_eq!(
        std::fs::read_to_string(root.join("p.yaml")).unwrap(),
        prefab
    );
}

#[test]
fn scene_save_writes_and_reports_what_the_checker_finds() {
    let root = temp_project();
    let mut engine = Engine::with_project_root(root.path());
    engine.load_inline_scene(EMPTY_SCENE).unwrap();
    let parent = spawn_named(&mut engine, "parent");
    let rigid = spawn_with(&mut engine, "rigid", "Collider", RIGID_BOX());
    force_parent(&mut engine, rigid, parent);
    match ok(&mut engine, save_cmd("flagged.yaml", false)) {
        ResponseBody::SceneSaved { diagnostics, .. } => assert!(
            diagnostics.iter().any(|d| d.code.as_str() == "L1221"),
            "findings: {diagnostics:?}"
        ),
        other => panic!("expected SceneSaved, got {other:?}"),
    }
    assert!(root.join("flagged.yaml").exists());
}

#[test]
fn a_failed_scene_load_leaves_the_save_base_alone() {
    let (root, mut engine) = loaded_root();
    let broken = "format: 1\nentities: [ {{{ \n";
    std::fs::write(root.join("a.yaml"), broken).unwrap();
    dispatch(&mut engine, load_cmd("a.yaml")).unwrap_err();
    // The base is still the text the session loaded: the broken file is a conflict, not a match.
    assert_eq!(err_code(&mut engine, save_cmd("a.yaml", false)), "L3058");
    assert_eq!(
        std::fs::read_to_string(root.join("a.yaml")).unwrap(),
        broken
    );
}

#[test]
fn scene_save_onto_a_directory_is_output_io() {
    let root = temp_project();
    std::fs::create_dir_all(root.join("out.yaml")).unwrap();
    let mut engine = Engine::with_project_root(root.path());
    engine
        .load_inline_scene(
            "format: 1
seed: 7
entities: []
",
        )
        .unwrap();
    assert_eq!(
        err_code(
            &mut engine,
            Command::SceneSave(SceneSaveParams {
                path: "out.yaml".into(),
                force: false,
            }),
        ),
        "L1038",
    );
}

#[test]
fn scene_check_reports_invalid_without_erroring() {
    let root = temp_project();
    // Unknown component name → L1013 inside the diagnostics (the command still "succeeds").
    std::fs::write(
        root.join("bad.yaml"),
        "format: 1\nentities:\n  - components:\n      Nonsense: {}\n",
    )
    .unwrap();
    let mut engine = Engine::with_project_root(root.path());
    match ok(
        &mut engine,
        Command::SceneCheck(SceneCheckParams {
            path: "bad.yaml".into(),
        }),
    ) {
        ResponseBody::SceneChecked { valid, diagnostics } => {
            assert!(!valid);
            assert!(!diagnostics.is_empty());
        }
        other => panic!("{other:?}"),
    }
}

// --- entity / component / query family -----------------------------------------------------------

#[test]
fn spawn_get_set_destroy() {
    let mut engine = engine();
    let entity = spawn_one(
        &mut engine,
        "Transform",
        json!({ "translation": [1.0, 2.0, 3.0] }),
    );
    assert_eq!(engine.world().entity_count(), 1);

    // component.get — happy.
    match ok(
        &mut engine,
        Command::ComponentGet(ComponentGetParams {
            entity,
            component: "Transform".into(),
        }),
    ) {
        ResponseBody::ComponentValue { value } => {
            assert_eq!(value["translation"], json!([1.0, 2.0, 3.0]));
        }
        other => panic!("{other:?}"),
    }

    // component.set — overwrite; the response carries the exact previous value (the undo inverse).
    match ok(
        &mut engine,
        Command::ComponentSet(ComponentSetParams {
            entity,
            component: "Transform".into(),
            value: json!({ "translation": [9.0, 0.0, 0.0] }),
        }),
    ) {
        ResponseBody::ComponentSet { previous } => {
            assert_eq!(
                previous,
                Some(json!({
                    "translation": [1.0, 2.0, 3.0],
                    "rotation": [0.0, 0.0, 0.0],
                    "scale": [1.0, 1.0, 1.0],
                })),
            );
        }
        other => panic!("{other:?}"),
    }

    // entity.destroy — returns the full component state at destruction, then the handle is dead.
    match ok(
        &mut engine,
        Command::EntityDestroy(EntityDestroyParams { entity }),
    ) {
        ResponseBody::EntityDestroyed { components, .. } => {
            assert_eq!(
                components["Transform"]["translation"],
                json!([9.0, 0.0, 0.0])
            );
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        err_code(
            &mut engine,
            Command::ComponentGet(ComponentGetParams {
                entity,
                component: "Transform".into(),
            }),
        ),
        "L0002",
    );
}

#[test]
fn component_set_fresh_insert_returns_none_previous() {
    let mut engine = engine();
    let entity = spawn_one(&mut engine, "Transform", json!({}));

    // The entity does not carry Sprite yet — the set is a fresh insert.
    match ok(
        &mut engine,
        Command::ComponentSet(ComponentSetParams {
            entity,
            component: "Sprite".into(),
            value: json!({}),
        }),
    ) {
        ResponseBody::ComponentSet { previous } => assert_eq!(previous, None),
        other => panic!("{other:?}"),
    }
}

#[test]
fn component_set_previous_round_trips_the_original_value_byte_equal() {
    let mut engine = engine();
    let entity = spawn_one(
        &mut engine,
        "Transform",
        json!({ "translation": [1.0, 2.0, 3.0] }),
    );
    let original = match ok(
        &mut engine,
        Command::ComponentGet(ComponentGetParams {
            entity,
            component: "Transform".into(),
        }),
    ) {
        ResponseBody::ComponentValue { value } => value,
        other => panic!("{other:?}"),
    };

    let previous = match ok(
        &mut engine,
        Command::ComponentSet(ComponentSetParams {
            entity,
            component: "Transform".into(),
            value: json!({ "translation": [9.0, 9.0, 9.0] }),
        }),
    ) {
        ResponseBody::ComponentSet { previous } => {
            previous.expect("Transform existed before this set")
        }
        other => panic!("{other:?}"),
    };
    assert_eq!(
        previous, original,
        "the captured inverse is byte-equal to the pre-set value"
    );

    // Undo: set the component back to the captured inverse.
    ok(
        &mut engine,
        Command::ComponentSet(ComponentSetParams {
            entity,
            component: "Transform".into(),
            value: previous,
        }),
    );
    let restored = match ok(
        &mut engine,
        Command::ComponentGet(ComponentGetParams {
            entity,
            component: "Transform".into(),
        }),
    ) {
        ResponseBody::ComponentValue { value } => value,
        other => panic!("{other:?}"),
    };
    assert_eq!(restored, original, "undo restores the exact original value");
}

#[test]
fn component_remove_returns_value_then_matches_component_get_error_codes() {
    let mut engine = engine();
    let entity = spawn_one(
        &mut engine,
        "Transform",
        json!({ "translation": [1.0, 2.0, 3.0] }),
    );

    // component.remove — happy: returns exactly the removed value.
    match ok(
        &mut engine,
        Command::ComponentRemove(ComponentRemoveParams {
            entity,
            component: "Transform".into(),
        }),
    ) {
        ResponseBody::ComponentRemoved { previous } => {
            assert_eq!(
                previous,
                json!({
                    "translation": [1.0, 2.0, 3.0],
                    "rotation": [0.0, 0.0, 0.0],
                    "scale": [1.0, 1.0, 1.0],
                }),
            );
        }
        other => panic!("{other:?}"),
    }

    // A second remove of the now-absent component matches component.get's L3006.
    assert_eq!(
        err_code(
            &mut engine,
            Command::ComponentRemove(ComponentRemoveParams {
                entity,
                component: "Transform".into(),
            }),
        ),
        "L3006",
    );
    // Unregistered name → L0004, matching component.get.
    assert_eq!(
        err_code(
            &mut engine,
            Command::ComponentRemove(ComponentRemoveParams {
                entity,
                component: "Ghost".into(),
            }),
        ),
        "L0004",
    );
    // Dead entity → L0002, matching component.get.
    ok(
        &mut engine,
        Command::EntityDestroy(EntityDestroyParams { entity }),
    );
    assert_eq!(
        err_code(
            &mut engine,
            Command::ComponentRemove(ComponentRemoveParams {
                entity,
                component: "Transform".into(),
            }),
        ),
        "L0002",
    );
}

#[test]
fn entity_destroy_returns_full_component_state_including_name() {
    let mut engine = Engine::new();
    engine
        .load_inline_scene(
            "format: 1\nentities:\n  - name: paddle\n    components:\n      Transform:\n        \
             translation:\n          - 1.0\n          - 2.0\n          - 3.0\n      Sprite: {}\n",
        )
        .unwrap();
    let entity = engine.world().entities().next().unwrap();

    match ok(
        &mut engine,
        Command::EntityDestroy(EntityDestroyParams { entity }),
    ) {
        ResponseBody::EntityDestroyed { components, .. } => {
            assert_eq!(components["Name"], json!("paddle"));
            assert_eq!(
                components["Transform"]["translation"],
                json!([1.0, 2.0, 3.0])
            );
            assert!(components.contains_key("Sprite"));
            assert_eq!(components.len(), 3, "components: {components:?}");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(engine.world().entity_count(), 0);
}

#[test]
fn spawn_unknown_component_is_l0004_and_bad_value_is_l0006() {
    let mut engine = engine();

    let mut unknown = BTreeMap::new();
    unknown.insert("Nope".to_string(), json!({}));
    assert_eq!(
        err_code(
            &mut engine,
            Command::EntitySpawn(EntitySpawnParams {
                name: None,
                components: unknown,
                presentation: false,
            }),
        ),
        "L0004",
    );
    assert_eq!(
        engine.world().entity_count(),
        0,
        "failed spawn leaves no entity"
    );

    let mut bad = BTreeMap::new();
    bad.insert(
        "Transform".to_string(),
        json!({ "translation": "not-a-vector" }),
    );
    assert_eq!(
        err_code(
            &mut engine,
            Command::EntitySpawn(EntitySpawnParams {
                name: None,
                components: bad,
                presentation: false,
            }),
        ),
        "L1014",
    );
    assert_eq!(engine.world().entity_count(), 0);

    // Nothing was spawned and despawned: the allocator is untouched, so the next spawn is generation 0.
    let next = spawn_one(&mut engine, "Transform", json!({}));
    assert_eq!(
        next.generation(),
        0,
        "failed spawns leave the allocator alone"
    );
}

/// `component.set` of `value` on `entity`, expecting a diagnostic.
fn set_err(engine: &mut Engine, entity: EntityId, component: &str, value: Value) -> Diagnostic {
    dispatch(
        engine,
        Command::ComponentSet(ComponentSetParams {
            entity,
            component: component.into(),
            value,
        }),
    )
    .expect_err("an off-schema value must be rejected")
}

#[test]
fn component_set_with_a_typo_d_field_is_l1014_and_leaves_the_value() {
    let mut engine = engine();
    let entity = spawn_one(
        &mut engine,
        "Transform",
        json!({ "translation": [1.0, 2.0, 3.0] }),
    );
    let diagnostic = set_err(
        &mut engine,
        entity,
        "Transform",
        json!({ "translaton": [5.0, 0.0, 0.0], "scale": [1.0, 1.0, 1.0] }),
    );
    assert_eq!(diagnostic.code.as_str(), "L1014");
    assert_eq!(diagnostic.path.as_deref(), Some("/translaton"));
    assert!(
        diagnostic
            .help
            .as_deref()
            .unwrap_or_default()
            .contains("`translation`"),
        "help: {:?}",
        diagnostic.help
    );
    let kept = component_value(&mut engine, entity, "Transform");
    assert_eq!(kept["translation"], json!([1.0, 2.0, 3.0]));
}

#[test]
fn component_set_with_a_mistyped_field_is_l1014() {
    let mut engine = engine();
    let entity = spawn_one(&mut engine, "Transform", json!({}));
    let diagnostic = set_err(
        &mut engine,
        entity,
        "Transform",
        json!({ "translation": "x" }),
    );
    assert_eq!(diagnostic.code.as_str(), "L1014");
    assert_eq!(diagnostic.path.as_deref(), Some("/translation"));
}

#[test]
fn entity_spawn_with_a_typo_d_field_is_l1014_and_touches_nothing() {
    let mut engine = engine();
    let mut bad = BTreeMap::new();
    bad.insert(
        "Transform".to_string(),
        json!({ "translaton": [5.0, 0.0, 0.0] }),
    );
    let diagnostic = dispatch(
        &mut engine,
        Command::EntitySpawn(EntitySpawnParams {
            name: None,
            components: bad,
            presentation: false,
        }),
    )
    .expect_err("a typo'd field must be rejected");
    assert_eq!(diagnostic.code.as_str(), "L1014");
    assert_eq!(diagnostic.path.as_deref(), Some("/translaton"));
    assert_eq!(engine.world().entity_count(), 0);
    let next = spawn_one(&mut engine, "Transform", json!({}));
    assert_eq!(
        next.generation(),
        0,
        "a rejected spawn leaves the allocator alone"
    );
}

#[test]
fn component_get_absent_is_l3006_and_unknown_name_is_l0004() {
    let mut engine = engine();
    let entity = spawn_one(&mut engine, "Transform", json!({}));

    // Present entity, registered component, but not carried → L3006.
    assert_eq!(
        err_code(
            &mut engine,
            Command::ComponentGet(ComponentGetParams {
                entity,
                component: "Sprite".into(),
            }),
        ),
        "L3006",
    );
    // Unregistered name → L0004.
    assert_eq!(
        err_code(
            &mut engine,
            Command::ComponentGet(ComponentGetParams {
                entity,
                component: "Ghost".into(),
            }),
        ),
        "L0004",
    );
}

/// `query.entities` with `entities` equals the whole-world query kept to the ids asked for.
#[test]
fn query_entities_id_restriction_matches_the_whole_world_oracle() {
    let mut engine = engine();
    let spawn = |engine: &mut Engine| {
        spawn_one(
            engine,
            "Transform",
            json!({ "translation": [1.0, 0.0, 0.0] }),
        )
    };
    let a = spawn(&mut engine);
    let b = spawn(&mut engine);
    let destroyed = spawn(&mut engine);
    let d = spawn(&mut engine);
    ok(
        &mut engine,
        Command::ComponentSet(ComponentSetParams {
            entity: d,
            component: "Name".into(),
            value: json!("named"),
        }),
    );
    ok(
        &mut engine,
        Command::EntityDestroy(EntityDestroyParams { entity: destroyed }),
    );
    let reborn = spawn(&mut engine);
    assert_ne!(
        reborn, destroyed,
        "the freed slot comes back with a new generation"
    );

    let query = |engine: &mut Engine, filter: &[&str], entities: Option<Vec<EntityId>>| match ok(
        engine,
        Command::QueryEntities(QueryEntitiesParams {
            filter: filter.iter().map(|s| (*s).to_string()).collect(),
            include: vec!["Transform".into()],
            world: true,
            entities,
        }),
    ) {
        ResponseBody::QueryResult { entities } => entities,
        other => panic!("{other:?}"),
    };

    let ghost = EntityId::new(999_999, 0);
    let cases: Vec<Vec<EntityId>> = vec![
        vec![b, a],
        vec![a, a],
        vec![destroyed],
        vec![ghost],
        vec![],
        vec![d, ghost, destroyed, reborn, a, a, b],
    ];
    for filter in [&["Transform"][..], &["Name"][..]] {
        let all = query(&mut engine, filter, None);
        for ids in &cases {
            let expected: Vec<_> = all
                .iter()
                .filter(|m| ids.contains(&m.entity))
                .cloned()
                .collect();
            let got = query(&mut engine, filter, Some(ids.clone()));
            assert_eq!(got, expected, "filter {filter:?}, ids {ids:?}");
        }
    }
    // The stale handle matches nothing even though its slot is live again.
    assert!(query(&mut engine, &["Transform"], Some(vec![destroyed])).is_empty());
    // Both restrictions must hold: `a` has no Name.
    assert!(query(&mut engine, &["Name"], Some(vec![a])).is_empty());
}

#[test]
fn query_entities_filters_and_includes() {
    let mut engine = engine();
    let a = spawn_one(
        &mut engine,
        "Transform",
        json!({ "translation": [1.0, 0.0, 0.0] }),
    );
    let _b = spawn_one(
        &mut engine,
        "Transform",
        json!({ "translation": [2.0, 0.0, 0.0] }),
    );
    // Give `a` a Sprite too.
    ok(
        &mut engine,
        Command::ComponentSet(ComponentSetParams {
            entity: a,
            component: "Sprite".into(),
            value: json!({}),
        }),
    );

    // Filter [Transform], include [Transform] → both, with values.
    match ok(
        &mut engine,
        Command::QueryEntities(QueryEntitiesParams {
            filter: vec!["Transform".into()],
            include: vec!["Transform".into()],
            world: false,
            entities: None,
        }),
    ) {
        ResponseBody::QueryResult { entities } => {
            assert_eq!(entities.len(), 2);
            assert!(
                entities
                    .iter()
                    .all(|m| m.components.contains_key("Transform"))
            );
        }
        other => panic!("{other:?}"),
    }

    // Filter [Sprite] → only `a`.
    match ok(
        &mut engine,
        Command::QueryEntities(QueryEntitiesParams {
            filter: vec!["Sprite".into()],
            include: vec![],
            world: false,
            entities: None,
        }),
    ) {
        ResponseBody::QueryResult { entities } => {
            assert_eq!(entities.len(), 1);
            assert_eq!(entities[0].entity, a);
        }
        other => panic!("{other:?}"),
    }

    // Unknown filter name → L0004.
    assert_eq!(
        err_code(
            &mut engine,
            Command::QueryEntities(QueryEntitiesParams {
                filter: vec!["Ghost".into()],
                include: vec![],
                world: false,
                entities: None,
            }),
        ),
        "L0004",
    );
}

// --- sim family ----------------------------------------------------------------------------------

#[test]
fn pause_resume_step_and_frame_stamp() {
    let mut engine = engine();

    assert_eq!(ok(&mut engine, Command::SimPause), ResponseBody::Ack);

    // step 5 with hash → Stepped{Some}, frame advanced to 5.
    let dispatched = dispatch(
        &mut engine,
        Command::SimStep(SimStepParams {
            ticks: 5,
            hash: true,
        }),
    )
    .unwrap();
    assert_eq!(dispatched.frame.as_u64(), 5);
    match dispatched.body {
        ResponseBody::Stepped { hash } => assert!(hash.is_some()),
        other => panic!("{other:?}"),
    }
    assert_eq!(engine.frame().as_u64(), 5);

    // step without hash.
    match ok(
        &mut engine,
        Command::SimStep(SimStepParams {
            ticks: 1,
            hash: false,
        }),
    ) {
        ResponseBody::Stepped { hash } => assert!(hash.is_none()),
        other => panic!("{other:?}"),
    }

    assert_eq!(ok(&mut engine, Command::SimResume), ResponseBody::Ack);
}

#[test]
fn set_speed_validates_and_hash_is_stable() {
    let mut engine = engine();
    assert_eq!(
        ok(
            &mut engine,
            Command::SimSetSpeed(SimSetSpeedParams { speed: 2.0 }),
        ),
        ResponseBody::Ack,
    );
    for bad in [0.0, 1e-30, 65.0] {
        assert_eq!(
            err_code(
                &mut engine,
                Command::SimSetSpeed(SimSetSpeedParams { speed: bad }),
            ),
            "L4001",
            "speed {bad}",
        );
    }

    // sim.hash is stable for an unchanged world.
    let h1 = ok(&mut engine, Command::SimHash);
    let h2 = ok(&mut engine, Command::SimHash);
    assert_eq!(h1, h2);
}

#[test]
fn input_inject_valid_and_invalid() {
    let mut engine = engine();
    assert_eq!(
        ok(
            &mut engine,
            Command::InputInject(InputInjectParams {
                frame: None,
                event: json!({ "kind": "key_down", "key": "W" }),
            }),
        ),
        ResponseBody::Ack,
    );
    assert_eq!(
        err_code(
            &mut engine,
            Command::InputInject(InputInjectParams {
                frame: None,
                event: json!({ "kind": "wiggle" }),
            }),
        ),
        "L3005",
    );
}

// --- render (CPU-only), stream, asset, engine ----------------------------------------------------

#[test]
fn dump_graph_is_the_frame_graph() {
    let mut engine = engine();
    match ok(&mut engine, Command::RenderDumpGraph) {
        ResponseBody::GraphDump { graph } => {
            assert!(graph.to_string().contains("composite"), "graph: {graph}");
        }
        other => panic!("{other:?}"),
    }
}

/// A world that renders a view adds the view's own graph under `views`; a view-free world has none.
#[test]
fn dump_graph_carries_the_view_sub_graphs() {
    let mut plain = engine();
    match ok(&mut plain, Command::RenderDumpGraph) {
        ResponseBody::GraphDump { graph } => assert!(graph.get("views").is_none()),
        other => panic!("{other:?}"),
    }
    let mut radar = Engine::builder()
        .load_scene_file(
            &std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../examples/gallery/render-view-radar.yaml"),
        )
        .expect("the scene loads");
    match ok(&mut radar, Command::RenderDumpGraph) {
        ResponseBody::GraphDump { graph } => {
            assert_eq!(graph["views"][0]["name"], "radar", "graph: {graph}");
            assert!(graph["views"][0]["graph"]["schedule"].is_array());
        }
        other => panic!("{other:?}"),
    }
}

/// The wire dump is masked by the engine's quality, like the CLI's: a sun schedules the shadow pass
/// at full quality and none at `low`.
#[test]
fn dump_graph_masks_by_the_engine_quality() {
    let mut engine = Engine::new();
    engine
        .load_inline_scene(
            r#"format: 1
seed: 7
entities:
  - name: sun
    components:
      Transform:
        translation:
          - 0.0
          - 0.0
          - 0.0
      DirectionalLight:
        direction:
          - 0.55
          - -0.42
          - -0.3
        color:
          - 1.0
          - 0.96
          - 0.84
        intensity: 2.4
"#,
        )
        .unwrap();
    let scheduled = |engine: &mut Engine| -> Vec<String> {
        match ok(engine, Command::RenderDumpGraph) {
            ResponseBody::GraphDump { graph } => graph["schedule"]
                .as_array()
                .expect("the dump carries a schedule array")
                .iter()
                .map(|name| name.as_str().unwrap().to_string())
                .collect(),
            other => panic!("{other:?}"),
        }
    };

    assert!(scheduled(&mut engine).iter().any(|p| p == "shadow"));
    engine.set_quality(QualitySetting {
        quality: Quality::LOW,
        params: QualityParams::LOW,
        label: "low".into(),
    });
    let low = scheduled(&mut engine);
    assert!(!low.iter().any(|p| p == "shadow"), "schedule: {low:?}");
}

#[test]
fn stream_subscribe_and_unsubscribe() {
    let mut engine = engine();
    let sub = match ok(
        &mut engine,
        Command::StreamSubscribe(StreamSubscribeParams {
            channel: Channel::Frames,
            mode: Default::default(),
            format: FrameFormat::Qoi,
        }),
    ) {
        ResponseBody::Subscribed { sub } => sub,
        other => panic!("{other:?}"),
    };
    assert_eq!(
        ok(
            &mut engine,
            Command::StreamUnsubscribe(StreamUnsubscribeParams { sub }),
        ),
        ResponseBody::Ack,
    );
    // Double unsubscribe → L3007.
    assert_eq!(
        err_code(
            &mut engine,
            Command::StreamUnsubscribe(StreamUnsubscribeParams { sub }),
        ),
        "L3007",
    );
    // Unknown id → L3007.
    assert_eq!(
        err_code(
            &mut engine,
            Command::StreamUnsubscribe(StreamUnsubscribeParams {
                sub: SubId::new(999)
            }),
        ),
        "L3007",
    );
}

#[test]
fn stream_subscribe_latest_wins_opens() {
    let mut engine = engine();
    // `latest_wins` (the default) opens fine.
    assert!(matches!(
        ok(
            &mut engine,
            Command::StreamSubscribe(StreamSubscribeParams {
                channel: Channel::Frames,
                mode: SubscribeMode::LatestWins { max_fps: None },
                format: FrameFormat::Qoi,
            }),
        ),
        ResponseBody::Subscribed { .. }
    ));
}

#[test]
fn stream_subscribe_validates_max_fps() {
    let mut engine = engine();
    let subscribe = |max_fps| {
        Command::StreamSubscribe(StreamSubscribeParams {
            channel: Channel::Frames,
            mode: SubscribeMode::LatestWins { max_fps },
            format: FrameFormat::Qoi,
        })
    };
    for fps in [0.1, 30.0, 1000.0] {
        assert!(
            matches!(
                ok(&mut engine, subscribe(Some(fps))),
                ResponseBody::Subscribed { .. }
            ),
            "{fps} is in range"
        );
    }
    assert!(matches!(
        ok(&mut engine, subscribe(None)),
        ResponseBody::Subscribed { .. }
    ));
    // NaN and infinity cannot travel as JSON numbers, so these are built directly.
    for fps in [1e-30, -1.0, 0.0, 1000.5, f32::NAN, f32::INFINITY] {
        assert_eq!(
            err_code(&mut engine, subscribe(Some(fps))),
            "L3046",
            "{fps} is out of range"
        );
    }
}

#[test]
fn asset_reload_ignores_uncached_paths() {
    let root = temp_project();
    std::fs::write(root.join("thing.bin"), b"payload").unwrap();
    let mut engine = Engine::with_project_root(root.path());

    // Membership, not mere presence, gates a reload now (Plan/phase-7 decision 5): with nothing
    // rendered, the CPU asset cache is empty, so a reload is a cheap no-op — no event, no error, an
    // empty reply — whether the path exists on disk (`thing.bin`) or not (`ghost.bin`). This is what
    // lets a host forward every changed path under the asset root and have the engine ignore what it
    // does not hold, with no L1101 spam for editor temp files.
    for path in ["thing.bin", "ghost.bin"] {
        match ok(
            &mut engine,
            Command::AssetReload(AssetReloadParams {
                path: Some(path.into()),
            }),
        ) {
            ResponseBody::AssetsReloaded { paths, .. } => {
                assert!(paths.is_empty(), "uncached `{path}` must be ignored");
            }
            other => panic!("{other:?}"),
        }
    }
    // No path → nothing to reload.
    match ok(
        &mut engine,
        Command::AssetReload(AssetReloadParams { path: None }),
    ) {
        ResponseBody::AssetsReloaded { paths, .. } => assert!(paths.is_empty()),
        other => panic!("{other:?}"),
    }
}

#[test]
fn engine_describe_carries_components_and_schema_hash() {
    let mut engine = engine();
    match ok(&mut engine, Command::EngineDescribe) {
        ResponseBody::EngineDescription { description } => {
            assert!(description["components"]["Transform"].is_object());
            assert!(description["protocol"]["command"].is_object());
            let hash = description["schema_hash"].as_str().unwrap();
            assert_eq!(hash.len(), 16);
            // A bare engine registers no doc kind, so `documents` is present and empty — a client
            // never has to distinguish "no kinds" from "an engine too old to say".
            assert_eq!(
                description["documents"].as_object().unwrap().len(),
                0,
                "a bare engine describes no document kinds"
            );
        }
        other => panic!("{other:?}"),
    }
}

/// `engine.describe` publishes every registered doc kind's JSON Schema under `documents` — the same
/// `schema_for!(T)` document the engine validates a `kind:` file against, so a client's authoring
/// form and the engine's validation read one truth.
#[test]
fn engine_describe_carries_registered_doc_kind_schemas() {
    let root = temp_project();
    let mut engine = Engine::builder()
        .patterns()
        .project_root(root.path())
        .build()
        .unwrap();
    engine
        .load_inline_scene("format: 1\nentities: []\n")
        .unwrap();
    match ok(&mut engine, Command::EngineDescribe) {
        ResponseBody::EngineDescription { description } => {
            let pattern = &description["documents"]["pattern"];
            assert!(
                pattern["properties"]["bullets"].is_object(),
                "the pattern schema names its bullet vocabulary: {pattern}"
            );
            assert!(
                pattern["properties"]["timeline"].is_object(),
                "the pattern schema names its timeline: {pattern}"
            );
        }
        other => panic!("{other:?}"),
    }
}

fn noop_a(_world: &mut ludion_ecs::World, _ctx: &ludion_ecs::SystemCtx) {}
fn noop_b(_world: &mut ludion_ecs::World, _ctx: &ludion_ecs::SystemCtx) {}

#[test]
fn engine_describe_carries_ordered_systems() {
    let mut engine = Engine::builder()
        .system("first", noop_a)
        .system("second", noop_b)
        .build()
        .unwrap();
    engine
        .load_inline_scene("format: 1\nentities: []\n")
        .unwrap();
    match ok(&mut engine, Command::EngineDescribe) {
        ResponseBody::EngineDescription { description } => {
            let systems = description["systems"].as_array().unwrap();
            // The engine's own systems bracket the game's: `path_follow` first, `camera_rig` last.
            assert_eq!(systems.len(), 4);
            assert_eq!(systems[0]["name"], "path_follow");
            assert_eq!(systems[0]["order"], 0);
            assert_eq!(systems[1]["name"], "first");
            assert_eq!(systems[1]["order"], 1);
            assert_eq!(systems[2]["name"], "second");
            assert_eq!(systems[2]["order"], 2);
            assert_eq!(systems[3]["name"], "camera_rig");
            assert_eq!(systems[3]["order"], 3);
            // `fn_path` is now exposed: the Rust module path of the registered fn (this test module).
            let systems = &systems[1..];
            let fn_path = systems[0]["fn_path"].as_str().unwrap();
            assert!(
                fn_path.contains("noop_a"),
                "fn_path should name the registered fn: {fn_path}"
            );
            // A system that declared no queries carries an empty `queries` array.
            assert_eq!(systems[0]["queries"].as_array().unwrap().len(), 0);
            // The wiring call site is this test file; the path is forward-slash normalized, so a
            // suffix match holds on every OS.
            let file = systems[0]["registered_at"]["file"].as_str().unwrap();
            assert!(
                !file.contains('\\'),
                "path not forward-slash normalized: {file}"
            );
            assert!(file.ends_with("dispatch.rs"), "unexpected file: {file}");
            assert!(systems[0]["registered_at"]["line"].as_u64().unwrap() > 0);
        }
        other => panic!("{other:?}"),
    }
}

/// `Plan/physics.md` W2: the physics triple describes after every game system, only when the
/// loaded scene declared a `physics:` block.
#[test]
fn engine_describe_carries_the_physics_triple_after_game_systems() {
    let mut engine = Engine::builder()
        .system("first", noop_a)
        .system("second", noop_b)
        .build()
        .unwrap();
    engine
        .load_inline_scene("format: 1\nphysics:\n  space: free\nentities: []\n")
        .unwrap();
    match ok(&mut engine, Command::EngineDescribe) {
        ResponseBody::EngineDescription { description } => {
            let systems = description["systems"].as_array().unwrap();
            assert_eq!(systems.len(), 9);
            assert_eq!(systems[0]["name"], "path_follow");
            assert_eq!(systems[1]["name"], "first");
            assert_eq!(systems[2]["name"], "second");
            assert_eq!(systems[3]["name"], "pose_blend");
            assert_eq!(systems[4]["name"], "motor_lean");
            assert_eq!(systems[4]["order"], 4);
            assert!(systems[4]["registered_at"].is_null());
            assert_eq!(systems[5]["name"], "physics_write");
            assert_eq!(systems[5]["order"], 5);
            assert!(systems[5]["registered_at"].is_null());
            assert_eq!(systems[6]["name"], "physics_step");
            assert_eq!(systems[6]["order"], 6);
            assert!(systems[6]["registered_at"].is_null());
            assert_eq!(systems[7]["name"], "physics_mirror");
            assert_eq!(systems[7]["order"], 7);
            assert!(systems[7]["registered_at"].is_null());
            assert_eq!(systems[8]["name"], "camera_rig");
            let mirror_queries = systems[7]["queries"].as_array().unwrap();
            assert!(
                mirror_queries.iter().any(|query| {
                    query["components"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|c| c["name"] == "Transform" && c["access"] == "write")
                }),
                "physics_mirror's queries must name Transform as write: {mirror_queries:?}"
            );
        }
        other => panic!("{other:?}"),
    }
}

#[derive(serde::Serialize, serde::Deserialize, schemars::JsonSchema, Clone, Copy)]
struct Loadout {
    rate: f32,
}
#[derive(serde::Serialize, serde::Deserialize, schemars::JsonSchema, Clone, Copy)]
struct Health {
    hp: f32,
}

fn fire(world: &mut ludion_ecs::World, _ctx: &ludion_ecs::SystemCtx) {
    for (_loadout,) in world.query::<(&Loadout,)>() {}
    for (_health,) in world.query::<(&mut Health,)>() {}
}

#[test]
fn engine_describe_carries_declared_queries() {
    let mut engine = Engine::builder()
        .components(|r| {
            r.register::<Loadout>("Loadout")?;
            r.register::<Health>("Health")
        })
        .system("fire", fire)
        .query::<(&Loadout, &Transform)>()
        .query::<(&mut Health,)>()
        .build()
        .unwrap();
    engine
        .load_inline_scene("format: 1\nentities: []\n")
        .unwrap();
    match ok(&mut engine, Command::EngineDescribe) {
        ResponseBody::EngineDescription { description } => {
            let queries = description["systems"][1]["queries"].as_array().unwrap();
            assert_eq!(
                queries.len(),
                2,
                "two declared queries, in declaration order"
            );
            // Query 0: (&Loadout, &Transform) — both reads, in tuple order.
            let q0 = queries[0]["components"].as_array().unwrap();
            assert_eq!(q0[0]["name"], "Loadout");
            assert_eq!(q0[0]["access"], "read");
            assert_eq!(q0[1]["name"], "Transform");
            assert_eq!(q0[1]["access"], "read");
            // Query 1: (&mut Health,) — a write.
            let q1 = queries[1]["components"].as_array().unwrap();
            assert_eq!(q1[0]["name"], "Health");
            assert_eq!(q1[0]["access"], "write");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn declared_query_naming_unregistered_component_fails_build_l1125() {
    // `Loadout` is never registered, so declaring a query over it is an L1125 build error.
    let err = match Engine::builder()
        .system("fire", fire)
        .query::<(&Loadout,)>()
        .build()
    {
        Err(err) => err,
        Ok(_) => panic!("a declared query over an unregistered component must fail the build"),
    };
    assert_eq!(err.code.as_str(), "L1125");
    assert!(
        err.message.contains("fire"),
        "names the system: {}",
        err.message
    );
    assert!(
        err.message.contains("Loadout"),
        "names the offending type: {}",
        err.message
    );
}

#[test]
fn engine_describe_bare_engine_lists_only_the_engine_systems() {
    let mut engine = engine();
    match ok(&mut engine, Command::EngineDescribe) {
        ResponseBody::EngineDescription { description } => {
            let names: Vec<&str> = description["systems"]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| s["name"].as_str().unwrap())
                .collect();
            assert_eq!(names, ["path_follow", "camera_rig"]);
        }
        other => panic!("{other:?}"),
    }
}

// --- snapshot / restore determinism --------------------------------------------------------------

#[test]
fn snapshot_restore_reproduces_world_hash_and_rng() {
    let mut e1 = Engine::new();
    e1.load_inline_scene("format: 1\nseed: 3\nentities: []\n")
        .unwrap();

    // Exercise generational identity: spawn, spawn, destroy the first, spawn again (reuses slot 0
    // at generation 1). WorldHash includes generations, so restore must reproduce them exactly.
    let a = spawn_one(
        &mut e1,
        "Transform",
        json!({ "translation": [1.0, 0.0, 0.0] }),
    );
    let _b = spawn_one(&mut e1, "Mesh", json!({}));
    ok(
        &mut e1,
        Command::EntityDestroy(EntityDestroyParams { entity: a }),
    );
    let _c = spawn_one(&mut e1, "Sprite", json!({}));

    // Advance the RNG to a non-initial state so its round-trip is meaningful.
    for _ in 0..5 {
        e1.world_mut()
            .resource_mut::<DeterministicRng>()
            .unwrap()
            .next_u64();
    }

    let snapshot = match ok(&mut e1, Command::EngineSnapshot) {
        ResponseBody::Snapshot { snapshot } => snapshot,
        other => panic!("{other:?}"),
    };

    let mut e2 = Engine::new();
    // A clean restore reports an empty migration (no component-schema drift between the two engines).
    match ok(
        &mut e2,
        Command::EngineRestore(EngineRestoreParams { snapshot }),
    ) {
        ResponseBody::Restored { report } => assert!(
            report.is_clean(),
            "restoring into the same build must be a clean migration: {report:?}",
        ),
        other => panic!("{other:?}"),
    }

    // Observable world is identical.
    assert_eq!(e1.world_hash().unwrap(), e2.world_hash().unwrap());
    assert_eq!(e1.frame(), e2.frame());

    // The run's seed comes back as a resource, so a derived stream taken after the restore matches
    // one taken before it. The snapshot's long-standing `seed` field carries it — no new bytes.
    assert_eq!(
        e2.world().resource::<WorldSeed>().copied(),
        Some(WorldSeed(3)),
    );
    assert_eq!(
        e1.world().resource::<WorldSeed>().copied(),
        e2.world().resource::<WorldSeed>().copied(),
    );

    // The RNG continues identically from the restore point.
    let r1 = e1
        .world_mut()
        .resource_mut::<DeterministicRng>()
        .unwrap()
        .next_u64();
    let r2 = e2
        .world_mut()
        .resource_mut::<DeterministicRng>()
        .unwrap()
        .next_u64();
    assert_eq!(r1, r2);

    // Stepping N ticks keeps them in lockstep (empty schedule → world static, hash equal).
    ok(
        &mut e1,
        Command::SimStep(SimStepParams {
            ticks: 8,
            hash: false,
        }),
    );
    ok(
        &mut e2,
        Command::SimStep(SimStepParams {
            ticks: 8,
            hash: false,
        }),
    );
    assert_eq!(e1.world_hash().unwrap(), e2.world_hash().unwrap());
}

/// **T14's snapshot half** (`Plan/gi-wave3-dynamic-injection.md` §11): `engine.snapshot` walks
/// every registered component generically (`for info in engine.registry().iter()`,
/// `crates/ludion-engine/src/snapshot.rs::capture`) — there is no per-component list a new
/// component must be added to, so `GiDynamic` round-trips for free. Proven rather than assumed: an
/// entity carrying the marker restores into a fresh `Engine` with the component still present and a
/// clean (drift-free) migration report.
#[test]
fn snapshot_restore_carries_the_gi_dynamic_marker() {
    let mut e1 = engine();
    let marked = spawn_one(&mut e1, "GiDynamic", json!({}));

    let snapshot = match ok(&mut e1, Command::EngineSnapshot) {
        ResponseBody::Snapshot { snapshot } => snapshot,
        other => panic!("{other:?}"),
    };

    let mut e2 = Engine::new();
    match ok(
        &mut e2,
        Command::EngineRestore(EngineRestoreParams { snapshot }),
    ) {
        ResponseBody::Restored { report } => {
            assert!(
                report.is_clean(),
                "GiDynamic must restore drift-free: {report:?}"
            )
        }
        other => panic!("{other:?}"),
    }

    match ok(
        &mut e2,
        Command::ComponentGet(ComponentGetParams {
            entity: marked,
            component: "GiDynamic".into(),
        }),
    ) {
        ResponseBody::ComponentValue { value } => {
            assert_eq!(value, json!({}), "the empty marker survives the round trip")
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(e1.world_hash().unwrap(), e2.world_hash().unwrap());
}

/// **The GI rebake lever is host/session state, not world state.** It is a `Renderer`-side switch a
/// live host flips (the editor's Hold/Rebake affordance); nothing about it may reach the simulation,
/// or a session held while recording would replay differently than it ran.
///
/// Three claims, one fixture: an `engine.snapshot` taken while held carries no trace of the lever
/// (so a snapshot cannot smuggle it), a `restore` of that snapshot leaves the receiving engine's own
/// lever exactly as it was (in *both* directions — Auto stays Auto, Hold stays Hold), and the two
/// engines' `WorldHash`es agree throughout.
#[test]
fn the_gi_rebake_lever_is_host_state_and_no_snapshot_carries_it() {
    let mut held = engine();
    held.set_gi_rebake(GiRebakeMode::Hold);
    held.gi_rebake_now();
    spawn_one(
        &mut held,
        "Transform",
        json!({ "translation": [1.0, 2.0, 3.0] }),
    );

    let snapshot = match ok(&mut held, Command::EngineSnapshot) {
        ResponseBody::Snapshot { snapshot } => snapshot,
        other => panic!("{other:?}"),
    };
    let text = serde_json::to_string(&snapshot).unwrap();
    for word in ["gi_rebake", "giRebake", "hold", "Hold", "gi_stale"] {
        assert!(
            !text.contains(word),
            "a snapshot must carry no spelling of the lever, found `{word}` in {text}",
        );
    }

    // Restoring into an `Auto` engine leaves it at `Auto` — the snapshot cannot set the lever.
    let mut fresh = Engine::new();
    assert_eq!(fresh.gi_rebake_mode(), GiRebakeMode::Auto);
    match ok(
        &mut fresh,
        Command::EngineRestore(EngineRestoreParams {
            snapshot: snapshot.clone(),
        }),
    ) {
        ResponseBody::Restored { report } => assert!(report.is_clean(), "{report:?}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(
        fresh.gi_rebake_mode(),
        GiRebakeMode::Auto,
        "a restore must not import the source host's lever",
    );

    // And the other direction: a restore does not clear a receiving host's own hold.
    let mut receiving = Engine::new();
    receiving.set_gi_rebake(GiRebakeMode::Hold);
    match ok(
        &mut receiving,
        Command::EngineRestore(EngineRestoreParams { snapshot }),
    ) {
        ResponseBody::Restored { report } => assert!(report.is_clean(), "{report:?}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(receiving.gi_rebake_mode(), GiRebakeMode::Hold);

    let hash = held.world_hash().unwrap();
    assert_eq!(hash, fresh.world_hash().unwrap());
    assert_eq!(hash, receiving.world_hash().unwrap());
}

// --- engine.shutdown -----------------------------------------------------------------------------

/// In-process (no host) `engine.shutdown` acks and sets an observable flag — it never exits the test
/// process. A host (`run_live`) is what acts on the flag; a bare engine just records the request.
#[test]
fn engine_shutdown_acks_and_flags_without_exiting() {
    let mut engine = engine();
    assert!(!engine.shutdown_requested());
    assert_eq!(ok(&mut engine, Command::EngineShutdown), ResponseBody::Ack);
    assert!(
        engine.shutdown_requested(),
        "shutdown must be observable after the command",
    );
    // The engine is still fully usable in-process — the flag is advisory to a host, not a kill.
    assert!(engine.world_hash().is_ok());
}

// --- snapshot / restore migration ----------------------------------------------------------------

/// Helper: the `body` of a `component.get`, or `None` if the entity does not carry the component.
fn get_component(engine: &mut Engine, entity: EntityId, component: &str) -> Option<Value> {
    match dispatch(
        engine,
        Command::ComponentGet(ComponentGetParams {
            entity,
            component: component.to_string(),
        }),
    ) {
        Ok(dispatched) => match dispatched.body {
            ResponseBody::ComponentValue { value } => Some(value),
            other => panic!("expected ComponentValue, got {other:?}"),
        },
        Err(diag) => {
            // L3006 = the entity is alive and the component registered, but absent (dropped).
            assert_eq!(diag.code.as_str(), "L3006", "unexpected error: {diag}");
            None
        }
    }
}

/// Restore of a doctored snapshot: an unknown component drops with L3015, a value that no longer
/// deserializes drops with L3016 (carrying the serde error + entity id), and a component missing a
/// now-defaulted field is filled from the default with that field named in the report. The exact
/// report shape is asserted, and the world comes up running (drops applied, defaults filled).
#[test]
fn restore_migrates_drift_into_a_report_and_a_running_world() {
    let mut e1 = engine();
    // Three entities, each carrying one Transform. Ascending slot order 0,1,2 is the report order.
    let a = spawn_one(
        &mut e1,
        "Transform",
        json!({ "translation": [1.0, 2.0, 3.0] }),
    );
    let b = spawn_one(
        &mut e1,
        "Transform",
        json!({ "translation": [4.0, 5.0, 6.0] }),
    );
    let c = spawn_one(
        &mut e1,
        "Transform",
        json!({ "translation": [7.0, 8.0, 9.0] }),
    );

    let mut snapshot = match ok(&mut e1, Command::EngineSnapshot) {
        ResponseBody::Snapshot { snapshot } => snapshot,
        other => panic!("{other:?}"),
    };

    // Doctor the snapshot to simulate a recompiled build's schema drift.
    let entities = snapshot["entities"].as_array_mut().unwrap();
    // (a) entity A: a component this build no longer registers -> dropped, L3015.
    entities[0]["components"]
        .as_object_mut()
        .unwrap()
        .insert("OldGizmo".to_string(), json!({ "wobble": 3 }));
    // (b) entity B: a Transform value that no longer deserializes -> dropped, L3016.
    entities[1]["components"]["Transform"]["translation"] = json!("not-a-vector");
    // (c) entity C: a Transform missing its now-defaulted `scale` -> filled from default.
    entities[2]["components"]["Transform"]
        .as_object_mut()
        .unwrap()
        .remove("scale");

    let mut e2 = Engine::new();
    let report = match ok(
        &mut e2,
        Command::EngineRestore(EngineRestoreParams { snapshot }),
    ) {
        ResponseBody::Restored { report } => report,
        other => panic!("{other:?}"),
    };

    // The exact report shape: one entry per divergence, in restore order.
    assert_eq!(report.entries.len(), 3, "report: {report:?}");
    assert_eq!(
        report.entries[0],
        RestoreEntry::ComponentUnregistered {
            entity: a,
            component: "OldGizmo".to_string(),
        },
    );
    match &report.entries[1] {
        RestoreEntry::ComponentUndeserializable {
            entity,
            component,
            error,
        } => {
            assert_eq!(*entity, b);
            assert_eq!(component, "Transform");
            assert!(!error.is_empty(), "L3016 must carry the serde error text");
        }
        other => panic!("expected ComponentUndeserializable, got {other:?}"),
    }
    assert_eq!(
        report.entries[2],
        RestoreEntry::ComponentMigrated {
            entity: c,
            component: "Transform".to_string(),
            filled: vec!["scale".to_string()],
            removed: vec![],
        },
    );

    // The codes are the documented ones (an agent can `ludion explain` them).
    assert_eq!(report.entries[0].code(), Some("L3015"));
    assert_eq!(report.entries[1].code(), Some("L3016"));
    assert_eq!(report.entries[2].code(), None);

    // The world came up running: the drops applied, and the missing field filled from its default.
    assert!(e2.world_hash().is_ok(), "restored world must be valid");
    assert!(
        get_component(&mut e2, a, "Transform").is_some(),
        "A keeps its Transform; only the unknown OldGizmo was dropped",
    );
    assert!(
        get_component(&mut e2, b, "Transform").is_none(),
        "B's undeserializable Transform was dropped entirely (no invented state)",
    );
    let c_transform = get_component(&mut e2, c, "Transform").expect("C keeps its Transform");
    assert_eq!(
        c_transform["scale"],
        json!([1.0, 1.0, 1.0]),
        "C's missing scale filled from the serde default",
    );
    assert_eq!(
        c_transform["translation"],
        json!([7.0, 8.0, 9.0]),
        "C's other fields restored verbatim",
    );
}

#[derive(serde::Serialize, serde::Deserialize, schemars::JsonSchema, Clone, Copy, Default)]
struct NestedInner {
    a: u32,
    #[serde(default)]
    b: u32,
}
#[derive(serde::Serialize, serde::Deserialize, schemars::JsonSchema, Clone, Copy, Default)]
struct Nested {
    inner: NestedInner,
}

/// A nested field serde filled or dropped shows in the restore report as a dotted path.
#[test]
fn restore_reports_nested_field_drift_as_dotted_paths() {
    let build = || {
        let mut engine = Engine::builder()
            .components(|r| r.register::<Nested>("Nested"))
            .build()
            .unwrap();
        engine
            .load_inline_scene("format: 1\nseed: 7\nentities: []\n")
            .unwrap();
        engine
    };
    let mut e1 = build();
    let entity = spawn_one(&mut e1, "Nested", json!({ "inner": { "a": 1, "b": 2 } }));
    let mut snapshot = match ok(&mut e1, Command::EngineSnapshot) {
        ResponseBody::Snapshot { snapshot } => snapshot,
        other => panic!("{other:?}"),
    };
    let inner = snapshot["entities"][0]["components"]["Nested"]["inner"]
        .as_object_mut()
        .unwrap();
    inner.remove("b");
    inner.insert("legacy".to_string(), json!(9));

    let mut e2 = build();
    let report = match ok(
        &mut e2,
        Command::EngineRestore(EngineRestoreParams { snapshot }),
    ) {
        ResponseBody::Restored { report } => report,
        other => panic!("{other:?}"),
    };
    assert_eq!(
        report.entries,
        [RestoreEntry::ComponentMigrated {
            entity,
            component: "Nested".to_string(),
            filled: vec!["inner.b".to_string()],
            removed: vec!["inner.legacy".to_string()],
        }],
    );
}

/// A snapshot from another engine version, or one with a top-level field this build does not read,
/// restores with a warning entry each — never a refusal — and the world comes up intact.
#[test]
fn restore_warns_on_engine_version_and_unknown_snapshot_fields() {
    let mut e1 = engine();
    let entity = spawn_one(
        &mut e1,
        "Transform",
        json!({ "translation": [1.0, 2.0, 3.0] }),
    );
    let snapshot = match ok(&mut e1, Command::EngineSnapshot) {
        ResponseBody::Snapshot { snapshot } => snapshot,
        other => panic!("{other:?}"),
    };
    let restore = |snapshot: Value| {
        let mut e2 = Engine::new();
        let report = match ok(
            &mut e2,
            Command::EngineRestore(EngineRestoreParams { snapshot }),
        ) {
            ResponseBody::Restored { report } => report,
            other => panic!("{other:?}"),
        };
        assert!(
            get_component(&mut e2, entity, "Transform").is_some(),
            "the world restores intact"
        );
        report
    };

    let mut other_version = snapshot.clone();
    other_version["engine_version"] = json!("9.9.9");
    let report = restore(other_version);
    assert_eq!(report.entries.len(), 1, "report: {report:?}");
    match &report.entries[0] {
        RestoreEntry::EngineVersionDiffers {
            snapshot_version, ..
        } => assert_eq!(snapshot_version, "9.9.9"),
        other => panic!("expected EngineVersionDiffers, got {other:?}"),
    }
    assert_eq!(report.entries[0].code(), Some("L3048"));

    let mut with_unknown = snapshot.clone();
    with_unknown["from_the_future"] = json!(1);
    let report = restore(with_unknown);
    assert_eq!(
        report.entries,
        [RestoreEntry::SnapshotFieldUnknown {
            field: "from_the_future".to_string()
        }],
    );
    assert_eq!(report.entries[0].code(), Some("L3049"));

    assert!(restore(snapshot).is_clean(), "a clean round-trip is empty");
}

/// A snapshot restored into the very build that produced it is a clean migration: an empty report.
#[test]
fn restore_of_an_undoctored_snapshot_reports_empty() {
    let mut e1 = engine();
    spawn_one(
        &mut e1,
        "Transform",
        json!({ "translation": [1.0, 0.0, 0.0] }),
    );
    spawn_one(&mut e1, "Sprite", json!({ "billboard": true }));

    let snapshot = match ok(&mut e1, Command::EngineSnapshot) {
        ResponseBody::Snapshot { snapshot } => snapshot,
        other => panic!("{other:?}"),
    };

    let mut e2 = Engine::new();
    match ok(
        &mut e2,
        Command::EngineRestore(EngineRestoreParams { snapshot }),
    ) {
        ResponseBody::Restored { report } => {
            assert!(report.is_clean(), "clean restore must be empty: {report:?}");
        }
        other => panic!("{other:?}"),
    }
}

/// A genuinely malformed snapshot document (not per-component drift) is still the hard `L3008` error —
/// the narrowing kept L3008 for real corruption, it did not remove it.
#[test]
fn restore_of_a_malformed_document_still_errors_l3008() {
    let mut engine = Engine::new();
    let code = err_code(
        &mut engine,
        Command::EngineRestore(EngineRestoreParams {
            snapshot: json!({ "not": "a snapshot" }),
        }),
    );
    assert_eq!(code, "L3008");
}

// --- replay round-trip ---------------------------------------------------------------------------

#[test]
fn replay_reproduces_the_world_hash_sequence() {
    // A session with a spawn, single-tick steps, a component.set, a component.remove, and an
    // injected input.
    let entity0 = EntityId::new(0, 0);
    let mut spawn_components = BTreeMap::new();
    spawn_components.insert(
        "Transform".to_string(),
        json!({ "translation": [1.0, 0.0, 0.0] }),
    );
    spawn_components.insert("Sprite".to_string(), json!({}));
    let commands = vec![
        Command::EntitySpawn(EntitySpawnParams {
            name: None,
            components: spawn_components,
            presentation: false,
        }),
        Command::SimStep(SimStepParams {
            ticks: 1,
            hash: false,
        }),
        Command::ComponentSet(ComponentSetParams {
            entity: entity0,
            component: "Transform".into(),
            value: json!({ "translation": [2.0, 0.0, 0.0] }),
        }),
        Command::ComponentRemove(ComponentRemoveParams {
            entity: entity0,
            component: "Sprite".into(),
        }),
        Command::InputInject(InputInjectParams {
            frame: None,
            event: json!({ "kind": "key_down", "key": "W" }),
        }),
        Command::SimStep(SimStepParams {
            ticks: 1,
            hash: false,
        }),
        Command::SimStep(SimStepParams {
            ticks: 1,
            hash: false,
        }),
    ];

    // Record the session while producing its per-frame hash trace.
    let sink = SharedSink::default();
    let mut engine = Engine::new();
    engine
        .load_inline_scene("format: 1\nseed: 7\nentities: []\n")
        .unwrap();
    engine.set_recording(sink.clone()).unwrap();
    let original = drive_hashes(&mut engine, commands).unwrap();
    engine.stop_recording().unwrap();

    // Replay it and compare the FULL per-frame WorldHash sequence.
    let replayed = replay_hashes(&sink.bytes(), ".").unwrap();
    assert_eq!(original, replayed);
    assert!(original.len() >= 4, "trace should span several frames");
}

#[test]
fn a_recorded_reparent_replays_to_the_same_hash_sequence() {
    let at = |x: f32| {
        let mut components = BTreeMap::new();
        components.insert(
            "Transform".to_string(),
            json!({ "translation": [x, 0.0, 0.0], "rotation": [0.0, 30.0, 0.0] }),
        );
        Command::EntitySpawn(EntitySpawnParams {
            name: None,
            components,
            presentation: false,
        })
    };
    let (first, second) = (EntityId::new(0, 0), EntityId::new(1, 0));
    let commands = vec![
        at(5.0),
        at(1.0),
        reparent_command(second, Some(first), ReparentKeep::World),
        Command::SimStep(SimStepParams {
            ticks: 1,
            hash: false,
        }),
        reparent_command(second, None, ReparentKeep::Local),
        Command::SimStep(SimStepParams {
            ticks: 1,
            hash: false,
        }),
    ];
    let sink = SharedSink::default();
    let mut engine = Engine::new();
    engine
        .load_inline_scene("format: 1\nseed: 7\nentities: []\n")
        .unwrap();
    engine.set_recording(sink.clone()).unwrap();
    let original = drive_hashes(&mut engine, commands).unwrap();
    engine.stop_recording().unwrap();
    assert_eq!(original, replay_hashes(&sink.bytes(), ".").unwrap());
}

/// The `L1018` message and help are user-facing text: `Parent`'s dangling case is byte-identical to
/// the wording from before the diagnostic was generalized to other reference fields.
#[test]
fn l1018_wording_is_pinned() {
    let fresh = || {
        let root = temp_project();
        let mut engine = Engine::with_project_root(root.path());
        engine
            .load_inline_scene("format: 1\nentities: []\n")
            .unwrap();
        engine
    };

    let mut engine = fresh();
    let (child, parent) = spawn_dangling_child(&mut engine, "child");
    let error = save_err(&mut engine);
    assert_eq!(
        error.message,
        format!(
            "cannot save: entity {child} (`child`) has a `Parent` pointing at {parent}, which is not in the scene"
        )
    );
    assert_eq!(
        error.help.as_deref(),
        Some(
            format!(
                "repair the reference first — `component.set` the `Parent` on {child} to a live entity, or `component.remove` it"
            )
            .as_str()
        )
    );

    let mut engine = fresh();
    let a = spawn_named(&mut engine, "a");
    let b = spawn_named(&mut engine, "b");
    let carrier = spawn_joint(&mut engine, "carrier", a, b);
    ok(
        &mut engine,
        Command::EntityDestroy(EntityDestroyParams { entity: b }),
    );
    assert_eq!(
        save_err(&mut engine).help.as_deref(),
        Some(
            format!(
                "repair the reference first — `component.set` the `Joint` on {carrier} so `b` names a live entity, or `component.remove` it"
            )
            .as_str()
        )
    );

    let mut engine = fresh();
    let other = spawn_named(&mut engine, "other");
    let child = spawn_child(&mut engine, "child", other);
    force_parent(&mut engine, child, child);
    assert_eq!(
        save_err(&mut engine).help.as_deref(),
        Some(
            format!(
                "repair the reference first — `component.set` the `Parent` on {child} to a live entity other than its carrier, or `component.remove` it"
            )
            .as_str()
        )
    );
}

/// A required entity reference whose serializer skips the field, so the saved value lacks it.
#[derive(serde::Serialize, serde::Deserialize, schemars::JsonSchema, Clone, Copy)]
struct Skipped {
    #[schemars(with = "ludion_ecs::EntityRefSchema")]
    #[serde(skip_serializing_if = "always")]
    target: EntityId,
}

fn always(_: &EntityId) -> bool {
    true
}

/// A component whose serialized value omits a required entity reference is a coded refusal on save
/// (`L0007`), not a panic in the remap.
#[test]
fn a_required_reference_missing_from_the_serialized_value_is_l0007_on_save() {
    let root = temp_project();
    let mut engine = Engine::builder()
        .components(|r| r.register::<Skipped>("Skipped"))
        .project_root(root.path())
        .build()
        .unwrap();
    engine
        .load_inline_scene("format: 1\nentities: []\n")
        .unwrap();
    let info = engine.registry().get("Skipped").expect("registered");
    assert!(
        !info.entity_refs()[0].optional,
        "the field must reach the required branch"
    );
    let other = spawn_named(&mut engine, "other");
    let wire = json!({ "target": { "index": other.index, "generation": other.generation } });
    assert_eq!(
        err_code(&mut engine, spawn_components("e", &[("Skipped", wire)])),
        "L1014"
    );
    let holder = spawn_named(&mut engine, "holder");
    engine
        .world_mut()
        .insert(holder, Skipped { target: other })
        .unwrap();
    let error = dispatch(
        &mut engine,
        Command::SceneSave(SceneSaveParams {
            path: "out.yaml".into(),
            force: false,
        }),
    )
    .expect_err("the save should be refused");
    assert_eq!(error.code.as_str(), "L0007");
    assert!(error.message.contains("`Skipped`"), "{}", error.message);
}

#[derive(serde::Serialize, serde::Deserialize, schemars::JsonSchema, Clone, Copy)]
struct Inner {
    #[schemars(with = "ludion_ecs::EntityRefSchema")]
    holder: EntityId,
}

/// A reference that is optional only through an enclosing `Option<struct>`: `null` is not valid at
/// the field itself.
#[derive(serde::Serialize, serde::Deserialize, schemars::JsonSchema, Clone, Copy)]
struct Wrapped {
    inner: Option<Inner>,
}

/// An `Option<EntityId>` field: `null` is valid there.
#[derive(serde::Serialize, serde::Deserialize, schemars::JsonSchema, Clone, Copy)]
struct Hold {
    #[schemars(with = "Option<ludion_ecs::EntityRefSchema>")]
    holder: Option<EntityId>,
}

/// Only a nullable reference is written `null` when its target is gone; one that is optional through
/// an enclosing `Option<struct>` refuses with `L1018`, as writing `null` there would not reload.
#[test]
fn a_dangling_reference_saves_null_only_where_the_field_is_nullable() {
    let root = temp_project();
    let mut engine = Engine::builder()
        .components(|r| {
            r.register::<Wrapped>("Wrapped")?;
            r.register::<Hold>("Hold")
        })
        .project_root(root.path())
        .build()
        .unwrap();
    engine
        .load_inline_scene("format: 1\nentities: []\n")
        .unwrap();
    let wrapped = &engine.registry().get("Wrapped").unwrap().entity_refs()[0];
    assert!(wrapped.optional && !wrapped.nullable);
    let hold = &engine.registry().get("Hold").unwrap().entity_refs()[0];
    assert!(hold.optional && hold.nullable);

    let gone = spawn_named(&mut engine, "gone");
    let reference = json!({ "index": gone.index, "generation": gone.generation });
    let wrapped = spawn_with(
        &mut engine,
        "wrapped",
        "Wrapped",
        json!({ "inner": { "holder": reference } }),
    );
    ok(
        &mut engine,
        Command::EntityDestroy(EntityDestroyParams { entity: gone }),
    );
    assert_eq!(save_err(&mut engine).code.as_str(), "L1018");

    ok(
        &mut engine,
        Command::EntityDestroy(EntityDestroyParams { entity: wrapped }),
    );
    let other = spawn_named(&mut engine, "other");
    spawn_with(
        &mut engine,
        "hold",
        "Hold",
        json!({ "holder": { "index": other.index, "generation": other.generation } }),
    );
    ok(
        &mut engine,
        Command::EntityDestroy(EntityDestroyParams { entity: other }),
    );
    ok(
        &mut engine,
        Command::SceneSave(SceneSaveParams {
            path: "out.yaml".into(),
            force: false,
        }),
    );
    let saved = std::fs::read_to_string(root.join("out.yaml")).expect("saved");
    assert!(saved.contains("holder: null"), "{saved}");
}

// --- Wire entity-reference checks ----------------------------------------------------------------

/// Two sim entities (`a` 0, `b` 1) and two presentation entities (`popup`, `popup2`).
fn reference_world() -> (Engine, EntityId, EntityId, EntityId, EntityId) {
    let mut engine = Engine::new();
    engine
        .load_inline_scene(
            "format: 1
entities:
  - name: a
    components:
      Transform: {}
  - name: b
    components:
      Transform: {}
  - name: popup
    presentation: true
    components:
      Transform: {}
  - name: popup2
    presentation: true
    components:
      Transform: {}
",
        )
        .unwrap();
    let sim: Vec<EntityId> = engine.world().entities().collect();
    let presentation: Vec<EntityId> = engine.world().presentation_entities().collect();
    (engine, sim[0], sim[1], presentation[0], presentation[1])
}

fn id_json(id: EntityId) -> Value {
    json!({ "index": id.index, "generation": id.generation })
}

fn set_command(entity: EntityId, component: &str, value: Value) -> Command {
    Command::ComponentSet(ComponentSetParams {
        entity,
        component: component.into(),
        value,
    })
}

fn spawn_command(components: &[(&str, Value)]) -> Command {
    Command::EntitySpawn(EntitySpawnParams {
        name: None,
        components: components
            .iter()
            .map(|(name, value)| (name.to_string(), value.clone()))
            .collect(),
        presentation: false,
    })
}

/// Everything a refused command must leave alone: the entity count and both allocators.
fn world_shape(engine: &Engine) -> (usize, usize, Value) {
    let world = engine.world();
    (
        world.entities().count(),
        world.presentation_entities().count(),
        json!([
            format!("{:?}", world.allocator_state()),
            format!("{:?}", world.presentation_allocator_state()),
        ]),
    )
}

/// Dispatches `command`, expecting the refusal `code` at `path`, and that the world shape holds.
fn assert_refused(engine: &mut Engine, command: Command, code: &str, path: &str) {
    let before = world_shape(engine);
    let error = dispatch(engine, command).expect_err("the command should be refused");
    assert_eq!(error.code.as_str(), code, "{}", error.message);
    assert_eq!(error.path.as_deref(), Some(path), "{}", error.message);
    assert_eq!(world_shape(engine), before, "a refusal changes nothing");
}

/// Dispatches a `component.set` expecting a refusal, and that the component keeps its value.
fn assert_set_refused(
    engine: &mut Engine,
    entity: EntityId,
    component: &str,
    value: Value,
    code: &str,
    path: &str,
) {
    let before = engine
        .world()
        .get::<ludion_ecs::Parent>(entity)
        .unwrap()
        .cloned();
    let before_value = component_value_opt(engine, entity, component);
    assert_refused(engine, set_command(entity, component, value), code, path);
    assert_eq!(component_value_opt(engine, entity, component), before_value);
    assert_eq!(
        engine
            .world()
            .get::<ludion_ecs::Parent>(entity)
            .unwrap()
            .cloned(),
        before
    );
}

fn component_value_opt(engine: &Engine, entity: EntityId, component: &str) -> Option<Value> {
    engine
        .registry()
        .serialize(component, engine.world(), entity)
        .unwrap()
}

const RIGID_BOX: fn() -> Value =
    || json!({ "shape": { "box": { "half_extents": [0.5, 0.5, 0.5] } }, "body": { "rigid": {} } });
const STATIC_BOX: fn() -> Value =
    || json!({ "shape": { "box": { "half_extents": [0.5, 0.5, 0.5] } }, "body": { "static": {} } });

#[test]
fn component_set_parent_takes_the_reparent_rules() {
    let (mut engine, a, b, popup, _) = reference_world();

    // Self and cycle: `L1224`.
    assert_set_refused(&mut engine, a, "Parent", id_json(a), "L1224", "/index");
    force_parent(&mut engine, b, a);
    assert_set_refused(&mut engine, a, "Parent", id_json(b), "L1224", "/index");

    // A sim entity under a presentation entity: `L1225`.
    assert_set_refused(&mut engine, a, "Parent", id_json(popup), "L1225", "/index");

    // A dead parent: `L0002`.
    let ghost = spawn_named(&mut engine, "ghost");
    ok(
        &mut engine,
        Command::EntityDestroy(EntityDestroyParams { entity: ghost }),
    );
    assert_set_refused(&mut engine, a, "Parent", id_json(ghost), "L0002", "/index");

    // A rigid body and a static solver collider under a parent: `L1221` / `L1222`.
    let rigid = spawn_with(&mut engine, "rigid", "Collider", RIGID_BOX());
    assert_set_refused(&mut engine, rigid, "Parent", id_json(a), "L1221", "/index");
    let wall = spawn_with(&mut engine, "wall", "Collider", STATIC_BOX());
    assert_set_refused(&mut engine, wall, "Parent", id_json(a), "L1222", "/index");

    // Too deep: a chain of 64 ancestors takes no further child.
    let mut tip = spawn_named(&mut engine, "chain0");
    for i in 1..=64 {
        let next = spawn_named(&mut engine, &format!("chain{i}"));
        force_parent(&mut engine, next, tip);
        tip = next;
    }
    let leaf = spawn_named(&mut engine, "leaf");
    assert_set_refused(&mut engine, leaf, "Parent", id_json(tip), "L1260", "/index");
}

#[test]
fn a_valid_component_set_parent_replies_with_previous_and_keeps_transform_bits() {
    let (mut engine, a, b, _, _) = reference_world();
    ok(
        &mut engine,
        set_command(b, "Transform", json!({ "translation": [3.0, 0.0, 0.0] })),
    );
    let transform = component_value(&mut engine, b, "Transform");
    match ok(&mut engine, set_command(b, "Parent", id_json(a))) {
        ResponseBody::ComponentSet { previous } => assert_eq!(previous, None),
        other => panic!("{other:?}"),
    }
    assert_eq!(component_value(&mut engine, b, "Parent"), id_json(a));
    assert_eq!(
        component_value(&mut engine, b, "Transform"),
        transform,
        "a raw Parent write keeps the local bits"
    );
    match ok(&mut engine, set_command(b, "Parent", id_json(a))) {
        ResponseBody::ComponentSet { previous } => assert_eq!(previous, Some(id_json(a))),
        other => panic!("{other:?}"),
    }
}

#[test]
fn entity_spawn_parent_takes_the_reparent_rules() {
    let (mut engine, a, _, popup, _) = reference_world();

    assert_refused(
        &mut engine,
        spawn_command(&[("Parent", id_json(a)), ("Collider", RIGID_BOX())]),
        "L1221",
        "/index",
    );
    assert_refused(
        &mut engine,
        spawn_command(&[("Parent", id_json(a)), ("Collider", STATIC_BOX())]),
        "L1222",
        "/index",
    );
    assert_refused(
        &mut engine,
        spawn_command(&[("Parent", id_json(popup))]),
        "L1225",
        "/index",
    );
    let ghost = spawn_named(&mut engine, "ghost");
    ok(
        &mut engine,
        Command::EntityDestroy(EntityDestroyParams { entity: ghost }),
    );
    assert_refused(
        &mut engine,
        spawn_command(&[("Parent", id_json(ghost))]),
        "L0002",
        "/index",
    );

    let child = spawn_child(&mut engine, "child", a);
    assert_eq!(component_value(&mut engine, child, "Parent"), id_json(a));
}

#[test]
fn a_non_parent_reference_naming_its_carrier_is_refused_only_where_the_schema_forbids_it() {
    let (mut engine, a, _, _, _) = reference_world();
    let player = json!({ "pattern": "", "started": 0, "target": id_json(a) });
    assert_set_refused(
        &mut engine,
        a,
        "PatternPlayer",
        player,
        "L1017",
        "/target/index",
    );

    // `Volley.source` allows naming its carrier.
    ok(
        &mut engine,
        set_command(a, "Volley", json!({ "source": id_json(a) })),
    );
}

#[test]
fn a_sim_carrier_naming_a_presentation_entity_is_l1036_on_both_commands() {
    let (mut engine, a, _, popup, popup2) = reference_world();
    let aimed =
        |target: EntityId| json!({ "pattern": "", "started": 0, "target": id_json(target) });
    assert_set_refused(
        &mut engine,
        a,
        "PatternPlayer",
        aimed(popup),
        "L1036",
        "/target/index",
    );
    assert_refused(
        &mut engine,
        spawn_command(&[("PatternPlayer", aimed(popup))]),
        "L1036",
        "/target/index",
    );
    let message = dispatch(
        &mut engine,
        spawn_command(&[("PatternPlayer", aimed(popup))]),
    )
    .unwrap_err()
    .message;
    assert_eq!(
        message,
        format!(
            "`PatternPlayer`'s `target` on sim entity being spawned names presentation entity {popup}; the sim would hash a presentation id"
        )
    );

    // A presentation carrier may name a presentation entity.
    ok(
        &mut engine,
        set_command(popup, "PatternPlayer", aimed(popup2)),
    );
}

fn instance_of(root: EntityId, part: &str) -> Value {
    json!({ "source": "prefabs/gate.yaml", "part": part, "root": id_json(root) })
}

fn destroy(engine: &mut Engine, entity: EntityId) {
    ok(
        engine,
        Command::EntityDestroy(EntityDestroyParams { entity }),
    );
}

fn spawned(engine: &mut Engine, components: &[(&str, Value)]) -> EntityId {
    match ok(engine, spawn_command(components)) {
        ResponseBody::Spawned { entity } => entity,
        other => panic!("expected Spawned, got {other:?}"),
    }
}

fn presentation_spawn(components: &[(&str, Value)]) -> Command {
    match spawn_command(components) {
        Command::EntitySpawn(params) => Command::EntitySpawn(EntitySpawnParams {
            presentation: true,
            ..params
        }),
        _ => unreachable!("spawn_command builds an entity.spawn"),
    }
}

fn spawned_presentation(engine: &mut Engine, components: &[(&str, Value)]) -> EntityId {
    match ok(engine, presentation_spawn(components)) {
        ResponseBody::Spawned { entity } => entity,
        other => panic!("expected Spawned, got {other:?}"),
    }
}

#[test]
fn a_presentation_spawn_is_never_hashed_and_saves_as_presentation() {
    let root = temp_project();
    let mut engine = Engine::with_project_root(root.path());
    engine
        .load_inline_scene("format: 1\nseed: 7\nentities: []\n")
        .unwrap();
    let before = sim_hash(&mut engine);
    let entity = spawned_presentation(&mut engine, &[("Transform", json!({}))]);
    assert!(ludion_ecs::is_presentation(entity));
    assert_eq!(engine.world().entities().count(), 0);
    assert_eq!(engine.world().presentation_entities().count(), 1);
    assert_eq!(
        sim_hash(&mut engine),
        before,
        "a presentation spawn is never hashed"
    );

    spawned(&mut engine, &[("Transform", json!({}))]);
    assert_ne!(sim_hash(&mut engine), before, "a sim spawn moves the hash");

    ok(&mut engine, save_cmd("out.yaml", false));
    let saved = std::fs::read_to_string(root.join("out.yaml")).expect("saved");
    assert!(saved.contains("presentation: true"), "{saved}");
}

#[test]
fn presentation_range_in_the_editor_undo_matches_the_engine() {
    let undo = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../editor/app/src/editor/undo.ts");
    let text = std::fs::read_to_string(&undo).expect("editor undo.ts");
    let pinned = format!("PRESENTATION_BASE = {};", ludion_ecs::PRESENTATION_BASE);
    assert!(
        text.contains(&pinned),
        "editor/app/src/editor/undo.ts must declare `{pinned}`"
    );
}

#[test]
fn redo_of_a_placed_presentation_prefab_respawns_flagged_and_repairs_its_own_dead_id() {
    let (mut engine, _, _, popup, _) = reference_world();
    destroy(&mut engine, popup);
    let root = spawned_presentation(
        &mut engine,
        &[("PrefabInstance", instance_of(popup, "root"))],
    );
    ok(
        &mut engine,
        set_command(root, "PrefabInstance", instance_of(root, "root")),
    );
    assert!(ludion_ecs::is_presentation(root));
}

#[test]
fn undo_of_a_deleted_presentation_prefab_respawns_every_part_flagged_with_remapped_references() {
    let (mut engine, _, _, popup, popup2) = reference_world();
    destroy(&mut engine, popup2);
    destroy(&mut engine, popup);
    let root = spawned_presentation(
        &mut engine,
        &[("PrefabInstance", instance_of(popup, "root"))],
    );
    let second = spawned_presentation(
        &mut engine,
        &[
            ("PrefabInstance", instance_of(root, "arm")),
            ("Parent", id_json(root)),
        ],
    );
    ok(
        &mut engine,
        set_command(root, "PrefabInstance", instance_of(root, "root")),
    );
    assert!(ludion_ecs::is_presentation(root) && ludion_ecs::is_presentation(second));
    assert_eq!(
        component_value(&mut engine, second, "Parent"),
        id_json(root)
    );
}

#[test]
fn undo_of_one_deleted_presentation_child_respawns_under_its_live_presentation_parent() {
    let (mut engine, _, _, popup, _) = reference_world();
    let child = spawned_presentation(
        &mut engine,
        &[("Transform", json!({})), ("Parent", id_json(popup))],
    );
    let ResponseBody::EntityDestroyed { components, .. } = ok(
        &mut engine,
        Command::EntityDestroy(EntityDestroyParams { entity: child }),
    ) else {
        panic!("entity.destroy answers EntityDestroyed");
    };
    let respawn: Vec<(String, Value)> = components.into_iter().collect();
    let borrowed: Vec<(&str, Value)> = respawn
        .iter()
        .map(|(n, v)| (n.as_str(), v.clone()))
        .collect();
    let again = spawned_presentation(&mut engine, &borrowed);
    assert!(engine.world().is_alive(popup));
    assert!(ludion_ecs::is_presentation(again));
    assert_eq!(
        component_value(&mut engine, again, "Parent"),
        id_json(popup)
    );
}

#[test]
fn a_mixed_group_respawns_each_member_as_its_own_kind() {
    let (mut engine, _, _, _, _) = reference_world();
    let sim_root = spawned(&mut engine, &[("Transform", json!({}))]);
    let visual = spawned_presentation(
        &mut engine,
        &[("Transform", json!({})), ("Parent", id_json(sim_root))],
    );
    let ResponseBody::EntityDestroyed {
        components,
        descendants,
    } = ok(
        &mut engine,
        Command::EntityDestroy(EntityDestroyParams { entity: sim_root }),
    )
    else {
        panic!("entity.destroy answers EntityDestroyed");
    };
    assert_eq!(descendants.len(), 1);
    assert_eq!(descendants[0].entity, visual);

    let root_parts: Vec<(String, Value)> = components.into_iter().collect();
    let borrowed: Vec<(&str, Value)> = root_parts
        .iter()
        .map(|(n, v)| (n.as_str(), v.clone()))
        .collect();
    let new_root = spawned(&mut engine, &borrowed);
    let mut child_parts: Vec<(String, Value)> =
        descendants[0].components.clone().into_iter().collect();
    for (name, value) in &mut child_parts {
        if name == "Parent" {
            *value = id_json(new_root);
        }
    }
    let borrowed: Vec<(&str, Value)> = child_parts
        .iter()
        .map(|(n, v)| (n.as_str(), v.clone()))
        .collect();
    let new_visual = spawned_presentation(&mut engine, &borrowed);

    assert!(!ludion_ecs::is_presentation(new_root));
    assert!(ludion_ecs::is_presentation(new_visual));
    assert_eq!(
        component_value(&mut engine, new_visual, "Parent"),
        id_json(new_root)
    );
}

#[test]
fn a_sim_spawn_or_set_naming_a_presentation_entity_stays_refused() {
    let (mut engine, a, _, popup, popup2) = reference_world();
    let aimed =
        |target: EntityId| json!({ "pattern": "", "started": 0, "target": id_json(target) });
    assert_refused(
        &mut engine,
        spawn_command(&[("Parent", id_json(popup))]),
        "L1225",
        "/index",
    );
    assert_refused(
        &mut engine,
        spawn_command(&[("PatternPlayer", aimed(popup))]),
        "L1036",
        "/target/index",
    );
    destroy(&mut engine, popup2);
    assert_refused(
        &mut engine,
        spawn_command(&[("PatternPlayer", aimed(popup2))]),
        "L1036",
        "/target/index",
    );
    assert_set_refused(
        &mut engine,
        a,
        "PatternPlayer",
        aimed(popup2),
        "L1036",
        "/target/index",
    );
}

#[test]
fn a_flagged_spawn_still_refuses_a_dead_parent_and_an_unregistered_component() {
    let (mut engine, _, _, popup, _) = reference_world();
    destroy(&mut engine, popup);
    assert_refused(
        &mut engine,
        presentation_spawn(&[("Parent", id_json(popup))]),
        "L0002",
        "/index",
    );
    let before = world_shape(&engine);
    let error = dispatch(
        &mut engine,
        presentation_spawn(&[("NoSuchThing", json!({}))]),
    )
    .expect_err("an unregistered component is refused");
    assert_eq!(error.code.as_str(), "L0004", "{}", error.message);
    assert_eq!(world_shape(&engine), before);
}

#[test]
fn a_dead_non_parent_reference_is_accepted_on_both_commands() {
    let (mut engine, a, _, _, _) = reference_world();
    let ghost = spawn_named(&mut engine, "ghost");
    ok(
        &mut engine,
        Command::EntityDestroy(EntityDestroyParams { entity: ghost }),
    );
    let aimed = json!({ "pattern": "", "started": 0, "target": id_json(ghost) });
    ok(&mut engine, set_command(a, "PatternPlayer", aimed.clone()));
    spawn_one(&mut engine, "PatternPlayer", aimed);
}

// --- what a command accepts, a save can be loaded from -------------------------------------------

fn every_feature() -> ludion_engine::EngineBuilder {
    Engine::builder()
        .cover(Default::default())
        .perception(Default::default())
        .dialogue(Default::default())
        .sequences()
        .components(ludion_engine::trail::register)
        .components(ludion_engine::surface_ribbon::register)
        .components(ludion_engine::ai_levels::register)
        .components(ludion_engine::formation::register)
        .components(ludion_engine::target_assist::register)
        .components(ludion_engine::attack_places::register)
}

const PHYSICS_SCENE: &str = "format: 1\nseed: 7\nphysics:\n  space: free\nentities: []\n";

fn spawn_components(name: &str, components: &[(&str, Value)]) -> Command {
    Command::EntitySpawn(EntitySpawnParams {
        name: Some(name.to_string()),
        components: components
            .iter()
            .map(|(component, value)| (component.to_string(), value.clone()))
            .collect(),
        presentation: false,
    })
}

#[test]
fn every_component_spawned_empty_is_refused_or_saves_a_scene_that_loads() {
    // Rules between two entities, which one value cannot be judged by.
    const BETWEEN_ENTITIES: &[&str] = &["SkinBone", "ParentJoint"];
    let root = temp_project();
    let boot = || {
        let mut engine = every_feature()
            .project_root(root.path())
            .build()
            .expect("boots");
        engine.load_inline_scene(PHYSICS_SCENE).unwrap();
        engine
    };
    let names: Vec<String> = boot()
        .registry()
        .iter()
        .map(|info| info.name().to_string())
        .filter(|name| !BETWEEN_ENTITIES.contains(&name.as_str()))
        .collect();
    let mut failures = Vec::new();
    for name in &names {
        let mut engine = boot();
        if dispatch(&mut engine, spawn_components("e", &[(name, json!({}))])).is_err() {
            continue;
        }
        match engine.scene_text() {
            Err(d) => failures.push(format!("{name}: save {}: {}", d.code, d.message)),
            Ok(text) => {
                if let Err(d) = boot().load_inline_scene(&text) {
                    failures.push(format!("{name}: load {}: {}", d[0].code, d[0].message));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

#[test]
fn a_warned_value_is_accepted_and_reported_once() {
    let mut engine = engine();
    let rect = json!({"fill": true, "size": [10.0, 10.0]});
    let reply = dispatch(&mut engine, spawn_components("e", &[("UiRect", rect)]));
    let entity = match reply.map(|r| r.body) {
        Ok(ResponseBody::Spawned { entity }) => entity,
        other => panic!("the spawn is accepted, got {other:?}"),
    };
    ok(
        &mut engine,
        Command::ComponentSet(ludion_protocol::command::ComponentSetParams {
            entity,
            component: "UiRect".into(),
            value: json!({"fill": true, "size": [10.0, 10.0], "color": [1.0, 0.0, 0.0, 1.0]}),
        }),
    );
    let warned = engine
        .world()
        .resource::<ludion_engine::Diagnostics>()
        .map_or(0, |d| {
            d.reported(ludion_core::codes::code::UI_RECT_FILL_IGNORES_PLACEMENT)
                .count()
        });
    assert_eq!(warned, 1);
}

#[test]
fn a_save_that_will_not_load_says_so_first() {
    let root = temp_project();
    let mut engine = Engine::with_project_root(root.path());
    engine.load_inline_scene(PHYSICS_SCENE).unwrap();
    let skin = spawn_named(&mut engine, "plain");
    spawn_with(
        &mut engine,
        "part",
        "SkinBone",
        json!({"skin": skin, "bone": "root"}),
    );
    let diagnostics = match ok(&mut engine, save_cmd("broken.yaml", false)) {
        ResponseBody::SceneSaved { diagnostics, .. } => diagnostics,
        other => panic!("expected SceneSaved, got {other:?}"),
    };
    let text = std::fs::read_to_string(root.join("broken.yaml")).unwrap();
    let loaded = Engine::with_project_root(root.path()).load_inline_scene(&text);
    assert!(loaded.is_err(), "the scene does not load");
    assert!(
        diagnostics[0].message.contains("will not load"),
        "{}: {}",
        diagnostics[0].code,
        diagnostics[0].message
    );
}

#[test]
fn a_save_after_a_load_keeps_the_bytes_when_an_optional_reference_is_dead() {
    let root = temp_project();
    let mut engine = Engine::with_project_root(root.path());
    engine.load_inline_scene(EMPTY_SCENE).unwrap();
    let group = spawn_named(&mut engine, "group");
    spawn_with(
        &mut engine,
        "label",
        "UiText",
        json!({"text": "a", "group": group}),
    );
    engine.world_mut().despawn(group).unwrap();
    let first = engine.scene_text().expect("the world saves");
    engine.load_inline_scene(&first).expect("the save loads");
    assert_eq!(first, engine.scene_text().unwrap());
}

#[test]
fn a_save_never_replaces_a_good_file_with_one_that_does_not_load() {
    let root = temp_project();
    let mut engine = every_feature()
        .project_root(root.path())
        .build()
        .expect("boots");
    engine.load_inline_scene(PHYSICS_SCENE).unwrap();
    ok(&mut engine, save_cmd("level.yaml", false));
    let good = std::fs::read_to_string(root.join("level.yaml")).unwrap();
    let _ = dispatch(
        &mut engine,
        spawn_components("e", &[("Perceiver", json!({}))]),
    );
    let _ = dispatch(&mut engine, save_cmd("level.yaml", false));
    let now = std::fs::read_to_string(root.join("level.yaml")).unwrap();
    if now != good {
        every_feature()
            .project_root(root.path())
            .build()
            .expect("boots")
            .load_inline_scene(&now)
            .expect("the file that replaced the good one loads");
    }
}

// --- a computed number that leaves the range of a scene number -------------------------------------

/// `engine` still snapshots, and its save loads.
fn assert_snapshots_and_reloads(engine: &mut Engine, root: &std::path::Path) {
    let snapshot = dispatch(engine, Command::EngineSnapshot);
    let text = engine.scene_text();
    let mut failures = Vec::new();
    if let Err(d) = snapshot {
        failures.push(format!("snapshot {}: {}", d.code, d.message));
    }
    match text {
        Err(d) => failures.push(format!("save {}: {}", d.code, d.message)),
        Ok(text) => {
            if text.contains("null") {
                failures.push(format!("the save holds null:\n{text}"));
            }
            if let Err(d) = Engine::with_project_root(root).load_inline_scene(&text) {
                failures.push(format!("load {}: {}", d[0].code, d[0].message));
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

#[test]
fn a_spawn_whose_composed_scale_overflows_leaves_a_world_that_saves() {
    let root = temp_project();
    std::fs::write(
        root.join("big.prefab.yaml"),
        "format: 1\nkind: prefab\nname: big\nentities:\n  - name: base\n    components:\n      Transform:\n        scale:\n          - 4.0\n          - 4.0\n          - 4.0\n",
    )
    .unwrap();
    let mut engine = Engine::with_project_root(root.path());
    engine.load_inline_scene(EMPTY_SCENE).unwrap();
    let _ = dispatch(
        &mut engine,
        Command::PrefabSpawn(ludion_protocol::command::PrefabSpawnParams {
            path: "big.prefab.yaml".into(),
            transform: Some(ludion_protocol::command::Placement {
                translation: [0.0; 3],
                rotation: [0.0; 3],
                scale: [3e38; 3],
            }),
            name: Some("big-1".into()),
            presentation: false,
        }),
    );
    assert_snapshots_and_reloads(&mut engine, root.path());
}

#[test]
fn a_reparent_keeping_an_unholdable_world_pose_leaves_a_world_that_saves() {
    let root = temp_project();
    let mut engine = Engine::with_project_root(root.path());
    engine.load_inline_scene(EMPTY_SCENE).unwrap();
    let parent = spawn_with(
        &mut engine,
        "parent",
        "Transform",
        json!({"scale": [1e-20, 1e-20, 1e-20]}),
    );
    let child = spawn_with(
        &mut engine,
        "child",
        "Transform",
        json!({"translation": [1e25, 0.0, 0.0]}),
    );
    let _ = dispatch(
        &mut engine,
        Command::EntityReparent(ludion_protocol::command::EntityReparentParams {
            entity: child,
            parent: Some(parent),
            keep: ludion_protocol::command::ReparentKeep::World,
        }),
    );
    assert_snapshots_and_reloads(&mut engine, root.path());
}

#[test]
fn a_sight_target_without_points_is_refused_or_saves_a_scene_that_loads() {
    let boot = || {
        let mut engine = every_feature().build().expect("boots");
        engine.load_inline_scene(PHYSICS_SCENE).unwrap();
        engine
    };
    let mut engine = boot();
    let value = json!({"class": "player"});
    if dispatch(
        &mut engine,
        spawn_components("e", &[("SightTarget", value)]),
    )
    .is_ok()
    {
        let text = engine.scene_text().expect("the world saves");
        boot().load_inline_scene(&text).expect("the save loads");
    }
}

// --- references to removed entities ------------------------------------------------------------

#[test]
fn a_reference_to_a_live_unsaved_entity_and_an_unmarked_dead_one_are_refused() {
    use ludion_engine::localization::LocaleState;
    use ludion_engine::{Sense, StimulusRecord, UiValueStep};

    let root = temp_project();
    let boot = || {
        let mut engine = Engine::builder()
            .project_root(root.path())
            .localization()
            .build()
            .expect("boots");
        engine.load_inline_scene(PHYSICS_SCENE).unwrap();
        engine
    };
    let refused = |engine: &Engine| engine.scene_text().expect_err("refused").code.to_string();
    let record = |perceiver| StimulusRecord {
        perceiver,
        source: None,
        sense: Sense::Sight,
        kind: String::new(),
        last_position: [0.0; 3],
        last_direction: [0.0; 3],
        first_sensed_tick: 0,
        last_sensed_tick: 0,
        sensed_now: false,
        strength: 0.0,
        zone: 0,
    };
    let step = |target| -> UiValueStep {
        serde_json::from_value(json!({ "target": target, "steps": 1 })).unwrap()
    };

    // Marked and unmarked references to an entity that is alive but never saved.
    let mut engine = boot();
    let world = engine.world_mut();
    let locale = world.spawn();
    world.insert(locale, LocaleState::default()).unwrap();
    let holder = world.spawn();
    world.insert(holder, record(locale)).unwrap();
    assert_eq!(refused(&engine), "L1018");
    let world = engine.world_mut();
    world.remove::<StimulusRecord>(holder).unwrap();
    world.insert(holder, step(locale)).unwrap();
    assert_eq!(refused(&engine), "L1018");

    let mut engine = boot();
    let a = spawn_named(&mut engine, "a");
    let b = spawn_named(&mut engine, "b");
    spawn_with(
        &mut engine,
        "joint",
        "Joint",
        json!({"a": a, "b": b, "kind": {"fixed": {}}}),
    );
    engine.world_mut().despawn(a).unwrap();
    assert_eq!(refused(&engine), "L1018");

    // An unmarked reference to a record that is left out.
    let mut engine = boot();
    let world = engine.world_mut();
    let perceiver = world.spawn();
    let held = world.spawn();
    world.insert(held, record(perceiver)).unwrap();
    let pointing = world.spawn();
    world.insert(pointing, step(held)).unwrap();
    world.despawn(perceiver).unwrap();
    assert_eq!(refused(&engine), "L1018");
}

#[test]
fn a_save_that_leaves_out_dead_references_changes_nothing_in_the_world() {
    use ludion_engine::{CoverHolder, Sense, StimulusRecord};
    use ludion_physics::{CharacterMotorState, IgnoreCollisions};

    let mut engine = every_feature().build().expect("boots");
    engine.load_inline_scene(PHYSICS_SCENE).unwrap();
    let world = engine.world_mut();
    let gone = world.spawn();
    let holder = world.spawn();
    let record = world.spawn();
    let skin_part = world.spawn();
    world
        .insert(
            record,
            StimulusRecord {
                perceiver: gone,
                source: None,
                sense: Sense::Sight,
                kind: String::new(),
                last_position: [0.0; 3],
                last_direction: [0.0; 3],
                first_sensed_tick: 0,
                last_sensed_tick: 0,
                sensed_now: false,
                strength: 0.0,
                zone: 0,
            },
        )
        .unwrap();
    let cover = CoverHolder {
        sources: vec![gone],
        ..CoverHolder::default()
    };
    world.insert(holder, cover).unwrap();
    world
        .insert(holder, IgnoreCollisions { with: vec![gone] })
        .unwrap();
    let motor = CharacterMotorState {
        ground: Some(gone),
        ..CharacterMotorState::default()
    };
    world.insert(holder, motor).unwrap();
    let bone = serde_json::from_value(json!({ "skin": gone, "bone": "root" })).unwrap();
    world
        .insert::<ludion_engine::SkinBone>(skin_part, bone)
        .unwrap();
    world.despawn(gone).unwrap();

    let hash = engine.world_hash().unwrap();
    let text = engine.scene_text().expect("the world saves");
    assert_eq!(engine.world_hash().unwrap(), hash);
    assert!(
        !text.contains("StimulusRecord") && !text.contains("SkinBone"),
        "{text}"
    );
    every_feature()
        .build()
        .expect("boots")
        .load_inline_scene(&text)
        .expect("the save loads");
}

#[test]
fn a_recorded_session_over_a_warned_scene_replays_to_the_same_hashes() {
    let scene = "format: 1\nseed: 7\nentities:\n  - name: hud\n    components:\n      UiRect:\n        size:\n          - 10.0\n          - 10.0\n        fill: true\n";
    let step = || {
        Command::SimStep(SimStepParams {
            ticks: 1,
            hash: false,
        })
    };
    let sink = SharedSink::default();
    let mut engine = Engine::new();
    engine.load_inline_scene(scene).unwrap();

    // Loading it says nothing to the world: the same entity spawned from Rust hashes alike.
    let mut built = Engine::new();
    built
        .load_inline_scene("format: 1\nseed: 7\nentities: []\n")
        .unwrap();
    let rect: ludion_components::UiRect =
        serde_json::from_value(json!({"fill": true, "size": [10.0, 10.0]})).unwrap();
    let world = built.world_mut();
    let entity = world.spawn();
    world
        .insert(entity, ludion_engine::Name("hud".into()))
        .unwrap();
    world.insert(entity, rect).unwrap();
    assert_eq!(engine.world_hash().unwrap(), built.world_hash().unwrap());

    engine.set_recording(sink.clone()).unwrap();
    let original = drive_hashes(&mut engine, vec![step(), step(), step()]).unwrap();
    engine.stop_recording().unwrap();
    assert_eq!(original, replay_hashes(&sink.bytes(), ".").unwrap());
}

// --- a warned value, over the wire ---------------------------------------------------------------

const EMPTY_SEEDED: &str = "format: 1\nseed: 7\nentities: []\n";

fn warned_rect() -> Value {
    json!({"fill": true, "size": [10.0, 10.0]})
}

fn set_component(entity: EntityId, component: &str, value: Value) -> Command {
    Command::ComponentSet(ComponentSetParams {
        entity,
        component: component.into(),
        value,
    })
}

fn spawned_one(engine: &mut Engine, component: &str, value: Value) -> EntityId {
    match ok(engine, spawn_components("e", &[(component, value)])) {
        ResponseBody::Spawned { entity } => entity,
        other => panic!("expected Spawned, got {other:?}"),
    }
}

/// How many times the ignored-placement warning has been listed since the last load.
fn rect_warnings(engine: &Engine) -> u64 {
    engine
        .reported_diagnostics()
        .entries()
        .iter()
        .filter(|entry| {
            entry.diagnostic.code == ludion_core::codes::code::UI_RECT_FILL_IGNORES_PLACEMENT
        })
        .map(|entry| entry.times)
        .sum()
}

#[test]
fn a_warned_rect_saves_and_loads_to_the_same_bytes() {
    let mut engine = engine();
    spawned_one(&mut engine, "UiRect", warned_rect());
    let first = engine.scene_text().expect("the world saves");
    let mut reloaded = Engine::new();
    reloaded.load_inline_scene(&first).expect("the save loads");
    assert_eq!(reloaded.scene_text().unwrap(), first);
}

#[test]
fn a_warning_is_listed_again_only_when_the_value_goes_wrong_again() {
    let mut engine = engine();
    ok(&mut engine, Command::SimPause);
    let entity = spawned_one(&mut engine, "UiRect", warned_rect());
    assert_eq!(rect_warnings(&engine), 1, "listed without a tick");

    ok(&mut engine, set_component(entity, "UiRect", warned_rect()));
    assert_eq!(rect_warnings(&engine), 1, "the same value is silent");

    ok(&mut engine, set_component(entity, "UiRect", json!({})));
    ok(&mut engine, set_component(entity, "UiRect", warned_rect()));
    assert_eq!(rect_warnings(&engine), 2, "repaired, then wrong again");

    ok(
        &mut engine,
        Command::ComponentRemove(ComponentRemoveParams {
            entity,
            component: "UiRect".into(),
        }),
    );
    ok(&mut engine, set_component(entity, "UiRect", warned_rect()));
    assert_eq!(rect_warnings(&engine), 3, "removed, then set again");

    ok(
        &mut engine,
        Command::EntityDestroy(EntityDestroyParams { entity }),
    );
    let reused = spawned_one(&mut engine, "UiRect", warned_rect());
    assert_eq!(reused.index(), entity.index());
    assert_eq!(rect_warnings(&engine), 4, "another entity in the slot");

    engine.load_inline_scene(EMPTY_SEEDED).unwrap();
    spawned_one(&mut engine, "UiRect", warned_rect());
    assert_eq!(rect_warnings(&engine), 1, "a load starts over");
}

static SWITCH_ASKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn switch_when_asked(world: &mut ludion_ecs::World, _: &ludion_ecs::SystemCtx) {
    if SWITCH_ASKED.swap(false, Ordering::Relaxed)
        && let Some(switch) = world.resource_mut::<ludion_engine::SceneSwitch>()
    {
        switch.request("next.yaml".to_string(), "gate".to_string(), Vec::new());
    }
}

#[test]
fn a_switched_scene_lists_the_warning_again_for_the_same_id() {
    let root = temp_project();
    let next =
        "format: 1\nname: next\nentities:\n  - name: gate\n    components:\n      Transform: {}\n";
    std::fs::write(root.join("next.yaml"), next).unwrap();
    let mut engine = Engine::builder()
        .project_root(root.path())
        .system("switch", switch_when_asked)
        .build()
        .expect("boots");
    engine.load_inline_scene(EMPTY_SEEDED).unwrap();
    let before = spawned_one(&mut engine, "UiRect", warned_rect());
    // To `next`, then a restart of it: each rebuilt world reuses the id.
    for warnings in [2, 3] {
        SWITCH_ASKED.store(true, Ordering::Relaxed);
        for _ in 0..3 {
            engine.advance_live();
        }
        assert!(engine.last_transition_error().is_none());
        let gate = engine.world().entities().next().expect("the gate");
        assert_eq!(gate, before, "the new world reuses the id");
        ok(&mut engine, set_component(gate, "UiRect", warned_rect()));
        assert_eq!(rect_warnings(&engine), warnings);
    }
}

fn good_perceiver() -> Value {
    json!({"sight": [
        {"name": "inner", "range": 6.0, "half_angle_deg": 60.0, "detects": ["player"]}
    ]})
}

fn perceiving() -> Engine {
    let mut engine = every_feature().build().expect("boots");
    engine.load_inline_scene(PHYSICS_SCENE).unwrap();
    engine
}

#[test]
fn a_refused_value_changes_nothing() {
    let mut engine = perceiving();
    let entity = spawned_one(&mut engine, "Perceiver", good_perceiver());
    let value = component_value(&mut engine, entity, "Perceiver");
    let hash = sim_hash(&mut engine);

    let set = set_component(entity, "Perceiver", json!({}));
    assert!(dispatch(&mut engine, set).is_err());
    let spawn = spawn_components("f", &[("Perceiver", json!({}))]);
    assert!(dispatch(&mut engine, spawn).is_err());

    assert_eq!(component_value(&mut engine, entity, "Perceiver"), value);
    assert_eq!(sim_hash(&mut engine), hash);
}

#[test]
fn a_spawn_refusal_names_its_component_once() {
    let mut engine = perceiving();
    let joint = json!({
        "a": {"index": 5, "generation": 0},
        "b": {"index": 6, "generation": 0},
        "kind": {"fixed": {}},
        "zero": [0.0, 0.0, 0.0, 0.0]
    });
    let refused = dispatch(&mut engine, spawn_components("e", &[("Joint", joint)])).unwrap_err();
    assert!(
        refused.message.starts_with("component `Joint`: "),
        "{}",
        refused.message
    );
    let refused = dispatch(
        &mut engine,
        spawn_components("e", &[("Perceiver", json!({}))]),
    )
    .unwrap_err();
    assert_eq!(
        refused.message.matches("Perceiver").count(),
        1,
        "{}",
        refused.message
    );
}

/// A recording made before the completed value was judged replays as it did.
#[test]
fn a_recording_that_holds_a_value_refused_since_replays() {
    use ludion_protocol::replay::{ReplayReader, ReplayRecord, ReplayWriter};

    let root = temp_project();
    let boot = || every_feature().project_root(root.path());
    let sink = SharedSink::default();
    let mut engine = boot().build().expect("boots");
    engine.load_inline_scene(PHYSICS_SCENE).unwrap();
    engine.set_recording(sink.clone()).unwrap();
    recorded(
        &mut engine,
        spawn_components("e", &[("Perceiver", good_perceiver())]),
    );
    recorded(
        &mut engine,
        Command::SimStep(SimStepParams {
            ticks: 2,
            hash: false,
        }),
    );
    engine.stop_recording().unwrap();

    let recorded = sink.bytes();
    let reader = ReplayReader::new(&recorded).unwrap();
    let mut writer = ReplayWriter::new(Vec::new(), reader.header()).unwrap();
    let mut emptied = 0;
    for mut record in reader.records().unwrap() {
        if let ReplayRecord::Command {
            command: Command::EntitySpawn(params),
            ..
        } = &mut record
        {
            params.components.insert("Perceiver".into(), json!({}));
            emptied += 1;
        }
        writer.write_record(&record).unwrap();
    }
    assert_eq!(emptied, 1);
    let bytes = writer.into_inner().unwrap();
    let trace = ludion_engine::replay_hashes_with(boot(), &bytes, root.path()).unwrap();
    assert_eq!(trace.last().unwrap().0.as_u64(), 2);

    let mut live = perceiving();
    let spawn = spawn_components("e", &[("Perceiver", json!({}))]);
    assert!(dispatch(&mut live, spawn).is_err());
}

// --- a save that would replace a scene with text that will not load ------------------------------

const LEVEL: &str = "format: 1\nentities:\n  - name: mover\n    components:\n      Transform: {}\n";

/// An engine over `level.yaml`, loaded from a root of its own, and that file's bytes.
fn over_level() -> (Scratched<Engine>, EntityId, String) {
    let root = temp_project();
    std::fs::write(root.join("level.yaml"), LEVEL).unwrap();
    let mut engine = Engine::with_project_root(root.path());
    let load = Command::SceneLoad(SceneLoadParams {
        path: "level.yaml".into(),
    });
    ok(&mut engine, load);
    let mover = engine.world().entities().next().expect("the mover");
    (root.holding(engine), mover, LEVEL.to_string())
}

fn lose_the_number(engine: &mut Engine, entity: EntityId) {
    let transform = Transform {
        translation: [f32::INFINITY, 0.0, 0.0],
        ..Transform::default()
    };
    engine.world_mut().insert(entity, transform).unwrap();
}

fn on_disk(engine: &Engine, file: &str) -> String {
    std::fs::read_to_string(engine.project_root().join(file)).unwrap()
}

fn first_finding(engine: &mut Engine, path: &str, force: bool) -> Diagnostic {
    match ok(engine, save_cmd(path, force)) {
        ResponseBody::SceneSaved { diagnostics, .. } => {
            diagnostics.into_iter().next().expect("one")
        }
        other => panic!("expected SceneSaved, got {other:?}"),
    }
}

#[test]
fn a_save_of_a_number_that_is_not_finite_leaves_the_file_and_the_base() {
    let (mut engine, mover, before) = over_level();
    lose_the_number(&mut engine, mover);
    let refused = dispatch(&mut engine, save_cmd("level.yaml", false)).unwrap_err();
    assert_eq!(refused.code.as_str(), "L3061", "{refused:?}");
    assert!(refused.message.contains("`mover`"), "{}", refused.message);
    assert!(
        refused.message.contains("not finite"),
        "{}",
        refused.message
    );
    assert_eq!(on_disk(&engine, "level.yaml"), before);

    engine
        .world_mut()
        .insert(mover, Transform::default())
        .unwrap();
    ok(&mut engine, save_cmd("level.yaml", false));
}

#[test]
fn a_new_path_and_a_forced_save_write_text_that_will_not_load_and_say_so() {
    let (mut engine, mover, before) = over_level();
    lose_the_number(&mut engine, mover);
    for (path, force) in [("copy.yaml", false), ("level.yaml", true)] {
        let finding = first_finding(&mut engine, path, force);
        assert!(
            finding.message.contains("will not load"),
            "{}",
            finding.message
        );
        assert_ne!(on_disk(&engine, path), before);
    }
}

#[test]
fn a_save_refused_over_a_changed_file_names_both() {
    let (mut engine, mover, before) = over_level();
    let theirs = format!("{before}  - name: theirs\n    components: {{}}\n");
    std::fs::write(engine.project_root().join("level.yaml"), &theirs).unwrap();
    lose_the_number(&mut engine, mover);
    let refused = dispatch(&mut engine, save_cmd("level.yaml", false)).unwrap_err();
    assert_eq!(refused.code.as_str(), "L3061", "{refused:?}");
    assert!(
        refused.message.contains("also changed on disk"),
        "{}",
        refused.message
    );
    assert!(refused.related.iter().any(|d| d.code.as_str() == "L3058"));
    assert_eq!(on_disk(&engine, "level.yaml"), theirs);
}

#[test]
fn a_lost_skin_is_refused_over_a_scene_and_written_elsewhere() {
    let (mut engine, _, before) = over_level();
    let skin = spawn_named(&mut engine, "plain");
    spawn_with(
        &mut engine,
        "part",
        "SkinBone",
        json!({"skin": skin, "bone": "root"}),
    );
    let refused = dispatch(&mut engine, save_cmd("level.yaml", false)).unwrap_err();
    assert_eq!(refused.code.as_str(), "L3061", "{refused:?}");
    assert!(
        refused.related.iter().any(|d| d.code.as_str() == "L1194"),
        "{refused:?}"
    );
    assert_eq!(on_disk(&engine, "level.yaml"), before);
    for (path, force) in [("copy.yaml", false), ("level.yaml", true)] {
        let finding = first_finding(&mut engine, path, force);
        assert!(
            finding.message.contains("will not load"),
            "{}",
            finding.message
        );
    }
}

#[test]
fn a_save_whose_preload_will_not_load_is_refused_over_a_scene() {
    let root = temp_project();
    let prefab =
        "format: 1\nkind: prefab\nname: p\nentities:\n  - name: base\n    components: {}\n";
    std::fs::write(root.join("p.prefab.yaml"), prefab).unwrap();
    std::fs::write(root.join("a.yaml"), LEVEL).unwrap();
    let preloading = "format: 1\npreload:\n  - p.prefab.yaml\nentities: []\n";
    std::fs::write(root.join("b.yaml"), preloading).unwrap();
    let mut engine = Engine::with_project_root(root.path());
    for path in ["a.yaml", "b.yaml"] {
        let load = Command::SceneLoad(SceneLoadParams { path: path.into() });
        ok(&mut engine, load);
    }
    std::fs::write(
        root.join("p.prefab.yaml"),
        prefab.replace("components: {}", "components:\n      Nothing: {}"),
    )
    .unwrap();

    let refused = dispatch(&mut engine, save_cmd("a.yaml", false)).unwrap_err();
    assert_eq!(refused.code.as_str(), "L3061", "{refused:?}");
    assert!(
        refused.message.contains("p.prefab.yaml"),
        "{}",
        refused.message
    );
    assert_eq!(on_disk(&engine, "a.yaml"), LEVEL);
    let finding = first_finding(&mut engine, "new.yaml", false);
    assert!(
        finding.message.contains("will not load"),
        "{}",
        finding.message
    );
}

#[test]
fn a_conflict_over_a_file_that_does_not_parse_says_the_new_text_will_not_load() {
    let (mut engine, mover, _) = over_level();
    let theirs = "format: 1\nentities: [\n";
    std::fs::write(engine.project_root().join("level.yaml"), theirs).unwrap();
    lose_the_number(&mut engine, mover);
    let refused = dispatch(&mut engine, save_cmd("level.yaml", false)).unwrap_err();
    assert_eq!(refused.code.as_str(), "L3058", "{refused:?}");
    assert!(
        refused.message.contains("will not load either") && refused.message.contains("`mover`"),
        "{}",
        refused.message
    );
    assert!(refused.related.iter().any(|d| d.code.as_str() == "L3061"));
    assert_eq!(on_disk(&engine, "level.yaml"), theirs);
}

#[derive(serde::Serialize, serde::Deserialize, schemars::JsonSchema, Clone, Debug)]
struct NoteDoc {
    text: String,
}

const CHECKED: &str = "format: 1\nentities:\n  - name: anchor\n    components: {}\n  - name: mover\n    components: {}\n";

/// A game whose document pass refuses a world that has `anchor` and no `mover`, over `level.yaml`
/// and one note, and `mover`.
fn over_checked_level() -> (Scratched<Engine>, EntityId) {
    let root = temp_project();
    std::fs::write(root.join("level.yaml"), CHECKED).unwrap();
    std::fs::write(
        root.join("note.yaml"),
        "format: 1\nkind: note\ntext: hello\n",
    )
    .unwrap();
    let mut engine = Engine::builder()
        .doc_kind::<NoteDoc>("note")
        .validate_docs(|world| {
            let has = |name: &str| {
                world.entities().any(|id| {
                    world
                        .get::<ludion_engine::Name>(id)
                        .unwrap()
                        .is_some_and(|held| held.0 == name)
                })
            };
            let mut found = vec![Diagnostic::new(
                code::DOC_SET_OVER_CAPACITY,
                "one note more than the board shows",
            )];
            if has("anchor") && !has("mover") {
                found.push(
                    Diagnostic::new(code::DOC_REFERENCE_UNRESOLVED, "no entity is named `mover`")
                        .with_path("note/note.yaml/text"),
                );
            }
            found
        })
        .project_root(root.path())
        .build()
        .unwrap();
    ok(&mut engine, load_cmd("level.yaml"));
    let mover = engine
        .world()
        .entities()
        .find(|&id| {
            engine
                .world()
                .get::<ludion_engine::Name>(id)
                .unwrap()
                .is_some_and(|name| name.0 == "mover")
        })
        .expect("the mover");
    (root.holding(engine), mover)
}

#[test]
fn a_save_that_a_document_pass_would_refuse_is_refused_over_a_scene() {
    let (mut engine, mover) = over_checked_level();
    ok(
        &mut engine,
        Command::EntityDestroy(EntityDestroyParams { entity: mover }),
    );
    let hash = engine.world_hash().unwrap();
    let warnings = engine.doc_validation_warnings().to_vec();
    assert!(!warnings.is_empty());
    let refused = dispatch(&mut engine, save_cmd("level.yaml", false)).unwrap_err();
    assert_eq!(refused.code.as_str(), "L3061", "{refused:?}");
    assert!(
        refused.message.contains("document checks fail")
            && refused.message.contains("note/note.yaml/text")
            && !refused.message.contains("will not load"),
        "{}",
        refused.message
    );
    assert!(
        refused
            .related
            .iter()
            .any(|d| d.code == code::DOC_REFERENCE_UNRESOLVED
                && d.message == "no entity is named `mover`"),
        "{refused:?}"
    );
    assert_eq!(on_disk(&engine, "level.yaml"), CHECKED);
    assert_eq!(engine.world_hash().unwrap(), hash);
    assert_eq!(engine.doc_validation_warnings(), warnings);

    let finding = first_finding(&mut engine, "level.yaml", true);
    assert!(
        finding.message.contains("will not load")
            && finding.message.contains("document checks fail"),
        "{}",
        finding.message
    );
    assert_ne!(on_disk(&engine, "level.yaml"), CHECKED);
}

#[test]
fn a_save_under_a_broken_document_names_the_document() {
    let (mut engine, _) = over_checked_level();
    std::fs::write(
        engine.project_root().join("note.yaml"),
        "format: 1\nkind: note\ntxt: hello\n",
    )
    .unwrap();
    let refused = dispatch(&mut engine, save_cmd("level.yaml", false)).unwrap_err();
    assert_eq!(refused.code.as_str(), "L3061", "{refused:?}");
    assert!(
        refused
            .message
            .contains("the document `note.yaml` of the project is broken")
            && !refused.message.contains("new text will not load"),
        "{}",
        refused.message
    );
    assert_eq!(on_disk(&engine, "level.yaml"), CHECKED);
    let finding = first_finding(&mut engine, "copy.yaml", false);
    assert!(
        finding
            .message
            .contains("the document `note.yaml` of the project is broken"),
        "{}",
        finding.message
    );
}

#[test]
fn a_forced_save_over_the_broken_document_does_not_call_it_broken() {
    let (mut engine, _) = over_checked_level();
    let theirs = "format: 1\nkind: note\ntext: [ {{{ \n";
    std::fs::write(engine.project_root().join("level.yaml"), theirs).unwrap();
    match ok(&mut engine, save_cmd("level.yaml", true)) {
        ResponseBody::SceneSaved { diagnostics, .. } => assert!(
            !diagnostics.iter().any(|d| d.message.contains("broken")),
            "{diagnostics:?}"
        ),
        other => panic!("expected SceneSaved, got {other:?}"),
    }
}

/// A link to a folder of the project is a second spelling of the files in it.
#[cfg(unix)]
#[test]
fn a_forced_save_over_the_broken_document_by_another_spelling_does_not_call_it_broken() {
    let (mut engine, _) = over_checked_level();
    let theirs = "format: 1\nkind: note\ntext: [ {{{ \n";
    let root = engine.project_root().to_path_buf();
    std::fs::write(root.join("level.yaml"), theirs).unwrap();
    std::os::unix::fs::symlink(".", root.join("same")).unwrap();
    match ok(&mut engine, save_cmd("same/level.yaml", true)) {
        ResponseBody::SceneSaved { diagnostics, .. } => assert!(
            !diagnostics.iter().any(|d| d.message.contains("broken")),
            "{diagnostics:?}"
        ),
        other => panic!("expected SceneSaved, got {other:?}"),
    }
}

#[test]
fn a_save_that_passes_the_document_checks_is_written() {
    let (mut engine, _) = over_checked_level();
    ok(&mut engine, save_cmd("level.yaml", false));
}

#[test]
fn findings_that_a_load_accepts_do_not_refuse_the_save() {
    let (mut engine, _, _) = over_level();
    spawn_with(&mut engine, "hud", "UiRect", warned_rect());
    let parent = spawn_named(&mut engine, "parent");
    let rigid = spawn_with(&mut engine, "rigid", "Collider", RIGID_BOX());
    force_parent(&mut engine, rigid, parent);
    ok(&mut engine, save_cmd("level.yaml", false));
    ok(&mut engine, save_cmd("level.yaml", false));
}

#[test]
fn a_refused_save_keeps_the_first_faults_own_words() {
    let root = temp_project();
    std::fs::write(root.join("level.yaml"), LEVEL).unwrap();
    let mut engine = every_feature()
        .project_root(root.path())
        .build()
        .expect("boots");
    let load = Command::SceneLoad(SceneLoadParams {
        path: "level.yaml".into(),
    });
    ok(&mut engine, load);
    // Two unnamed entities: one without sample points, then one with an infinity.
    for (points, visibility) in [
        (json!([]), 1.0),
        (json!([{"offset": [0.0, 1.0, 0.0]}]), f32::INFINITY),
    ] {
        let value = json!({"class": "player", "points": points});
        let mut target: ludion_engine::SightTarget = serde_json::from_value(value).unwrap();
        target.visibility = visibility;
        let entity = engine.world_mut().spawn();
        engine.world_mut().insert(entity, target).unwrap();
    }
    let refused = dispatch(&mut engine, save_cmd("level.yaml", false)).unwrap_err();
    assert_eq!(refused.code.as_str(), "L3061", "{refused:?}");
    assert!(
        refused.message.contains("holds 0 sample points"),
        "{}",
        refused.message
    );
    assert!(
        !refused.message.contains("not finite"),
        "{}",
        refused.message
    );
}

// --- a pose that cannot be stored is refused ------------------------------------------------------

/// `one.prefab.yaml` of scale 1 and `big.prefab.yaml` of scale 4.
fn pose_project() -> ScratchDir {
    let root = temp_project();
    std::fs::write(
        root.join("off.prefab.yaml"),
        "format: 1\nkind: prefab\nname: off\nentities:\n  - name: base\n    components:\n      Transform:\n        translation:\n          - 10.0\n          - 0.0\n          - 0.0\n",
    )
    .unwrap();
    std::fs::write(
        root.join("outer.prefab.yaml"),
        "format: 1\nkind: prefab\nname: outer\nentities:\n  - name: inner\n    prefab: big.prefab.yaml\n    transform:\n      scale:\n        - 1e38\n        - 1e38\n        - 1e38\n",
    )
    .unwrap();
    for (name, scale) in [("one", "1.0"), ("big", "4.0")] {
        std::fs::write(
            root.join(format!("{name}.prefab.yaml")),
            format!(
                "format: 1\nkind: prefab\nname: {name}\nentities:\n  - name: base\n    components:\n      Transform:\n        scale:\n          - {scale}\n          - {scale}\n          - {scale}\n"
            ),
        )
        .unwrap();
    }
    root
}

fn over_empty(root: &std::path::Path) -> Engine {
    let mut engine = Engine::with_project_root(root);
    engine.load_inline_scene(EMPTY_SCENE).unwrap();
    engine
}

fn spawn_scaled(path: &str, scale: f32) -> Command {
    Command::PrefabSpawn(ludion_protocol::command::PrefabSpawnParams {
        path: path.into(),
        transform: Some(ludion_protocol::command::Placement {
            translation: [0.0; 3],
            rotation: [0.0; 3],
            scale: [scale; 3],
        }),
        name: None,
        presentation: false,
    })
}

#[test]
fn a_refused_spawn_names_the_part_and_leaves_the_allocator() {
    let root = pose_project();
    let mut engine = over_empty(root.path());
    let mut fresh = over_empty(root.path());
    let hash = engine.world_hash().unwrap();
    let refused = dispatch(&mut engine, spawn_scaled("big.prefab.yaml", 3e38)).unwrap_err();
    assert_eq!(refused.code.as_str(), "L1014", "{refused:?}");
    assert_eq!(refused.path.as_deref(), Some("/params/transform"));
    assert!(
        refused.message.contains("part `base` would get a `scale`"),
        "{}",
        refused.message
    );
    for said in ["[3e38, 3e38, 3e38]", "[4.0, 4.0, 4.0]"] {
        assert!(refused.message.contains(said), "{}", refused.message);
    }
    let offset = dispatch(&mut engine, spawn_scaled("off.prefab.yaml", 3e38)).unwrap_err();
    for said in [
        "would get a `translation`",
        "`scale` [3e38, 3e38, 3e38]",
        "[10.0, 0.0, 0.0]",
    ] {
        assert!(offset.message.contains(said), "{}", offset.message);
    }
    let nested = dispatch(&mut engine, spawn_scaled("outer.prefab.yaml", 1.0)).unwrap_err();
    for said in ["entry `inner`", "[1e38, 1e38, 1e38]", "[4.0, 4.0, 4.0]"] {
        assert!(nested.message.contains(said), "{}", nested.message);
    }
    let adrift = ludion_engine::Transform {
        translation: [f32::INFINITY, 0.0, 0.0],
        ..Default::default()
    };
    let endless = ludion_engine::spawn_prefab(
        engine.world_mut(),
        "one.prefab.yaml",
        Some(adrift),
        None,
        false,
    )
    .unwrap_err();
    assert!(
        endless[0].message.contains("placement's own `translation`")
            && !endless[0].message.contains("part"),
        "{}",
        endless[0].message
    );
    assert_eq!(engine.world_hash().unwrap(), hash);
    let good = spawn_scaled("big.prefab.yaml", 1.0);
    assert_eq!(ok(&mut engine, good.clone()), ok(&mut fresh, good));
    ok(&mut engine, spawn_scaled("one.prefab.yaml", 3e38));
}

#[test]
fn a_reparent_to_an_unholdable_local_is_refused_and_keep_local_is_not() {
    let root = temp_project();
    let mut engine = over_empty(root.path());
    let transform = "Transform";
    let tiny = spawn_with(
        &mut engine,
        "tiny",
        transform,
        json!({"scale": [1e-20, 1e-20, 1e-20]}),
    );
    let huge = spawn_with(
        &mut engine,
        "huge",
        transform,
        json!({"scale": [1e20, 1e20, 1e20]}),
    );
    let far = json!({"translation": [1e25, 0.0, 0.0]});
    let child = spawn_with(&mut engine, "child", transform, far.clone());
    let other = spawn_with(&mut engine, "other", transform, far);
    let near = spawn_with(
        &mut engine,
        "near",
        transform,
        json!({"translation": [1.0, 0.0, 0.0]}),
    );
    ok(
        &mut engine,
        reparent_command(other, Some(huge), ReparentKeep::Local),
    );

    let hash = engine.world_hash().unwrap();
    for (entity, parent, said, scale) in [
        (child, Some(tiny), "keeping the world pose of", "1e-20"),
        (other, None, "removing the parent of", "1e20"),
    ] {
        let command = reparent_command(entity, parent, ReparentKeep::World);
        let refused = dispatch(&mut engine, command).unwrap_err();
        assert_eq!(refused.code.as_str(), "L1014", "{refused:?}");
        assert!(refused.message.contains(said), "{}", refused.message);
        for said in ["`translation`", "1e25", scale] {
            assert!(refused.message.contains(said), "{}", refused.message);
        }
        assert_eq!(engine.world_hash().unwrap(), hash);
    }
    ok(
        &mut engine,
        reparent_command(near, Some(tiny), ReparentKeep::World),
    );
    ok(
        &mut engine,
        reparent_command(other, None, ReparentKeep::Local),
    );
    let mut adrift = ludion_engine::Transform::default();
    adrift.translation[0] = f32::INFINITY;
    engine.world_mut().insert(near, adrift).unwrap();
    let command = reparent_command(near, None, ReparentKeep::World);
    let refused = dispatch(&mut engine, command).unwrap_err();
    let said = "the child's own `translation` is not a finite f32";
    assert!(refused.message.contains(said), "{}", refused.message);
}

/// Records `drive` over `scene`, applies `rewrite` to the header scene and every record, and replays.
fn replay_rewritten(
    root: &std::path::Path,
    scene: &str,
    drive: impl FnOnce(&mut Engine),
    rewrite: impl Fn(&mut String, &mut Command),
) -> u64 {
    use ludion_protocol::replay::{ReplayReader, ReplayRecord, ReplayWriter, SceneRef};

    let boot = || Engine::builder().project_root(root);
    let sink = SharedSink::default();
    let mut engine = boot().build().expect("boots");
    engine.load_inline_scene(scene).unwrap();
    engine.set_recording(sink.clone()).unwrap();
    drive(&mut engine);
    recorded(
        &mut engine,
        Command::SimStep(SimStepParams {
            ticks: 1,
            hash: false,
        }),
    );
    engine.stop_recording().unwrap();

    let recorded = sink.bytes();
    let reader = ReplayReader::new(&recorded).unwrap();
    let mut header = reader.header().clone();
    let SceneRef::Inline { document } = &mut header.scene else {
        panic!("an inline header");
    };
    let original = document.clone();
    let mut unused = Command::EngineDescribe;
    rewrite(document, &mut unused);
    let mut rewritten = *document != original;
    let mut writer = ReplayWriter::new(Vec::new(), &header).unwrap();
    for mut record in reader.records().unwrap() {
        if let ReplayRecord::Command { command, .. } = &mut record {
            let original = command.clone();
            rewrite(&mut String::new(), command);
            rewritten |= *command != original;
        }
        writer.write_record(&record).unwrap();
    }
    assert!(rewritten, "the rewrite changed nothing");
    let bytes = writer.into_inner().unwrap();
    let trace = ludion_engine::replay_hashes_with(boot(), &bytes, root).unwrap();
    trace.last().unwrap().0.as_u64()
}

#[test]
fn a_recording_that_holds_an_unholdable_spawn_replays() {
    let root = pose_project();
    let drive = |engine: &mut Engine| {
        recorded(engine, spawn_scaled("big.prefab.yaml", 2.0));
    };
    let frames = replay_rewritten(root.path(), EMPTY_SCENE, drive, |_, command| {
        if let Command::PrefabSpawn(params) = command {
            params.transform.as_mut().unwrap().scale = [3e38; 3];
        }
    });
    assert_eq!(frames, 1);
}

#[test]
fn a_recording_that_holds_an_unholdable_reparent_replays() {
    let root = temp_project();
    let drive = |engine: &mut Engine| {
        let tiny = json!({"scale": [1e-20, 1e-20, 1e-20]});
        let mut spawn = |name, transform| match recorded(
            engine,
            spawn_components(name, &[("Transform", transform)]),
        ) {
            ResponseBody::Spawned { entity } => entity,
            other => panic!("expected Spawned, got {other:?}"),
        };
        let parent = spawn("tiny", tiny);
        let near = json!({"translation": [1.0, 0.0, 0.0]});
        let child = spawn("child", near);
        recorded(
            engine,
            reparent_command(child, Some(parent), ReparentKeep::World),
        );
    };
    let frames = replay_rewritten(root.path(), EMPTY_SCENE, drive, |_, command| {
        if let Command::EntitySpawn(params) = command
            && params.name.as_deref() == Some("child")
        {
            let far = json!({"translation": [1e25, 0.0, 0.0]});
            params.components.insert("Transform".into(), far);
        }
    });
    assert_eq!(frames, 1);
}

#[test]
fn a_recording_whose_scene_holds_a_wide_entry_replays() {
    let root = pose_project();
    let scene = "format: 1\nentities:\n  - name: one\n    prefab: one.prefab.yaml\n    transform:\n      translation:\n        - 1.0e30\n        - 0.0\n        - 0.0\n";
    let frames = replay_rewritten(
        root.path(),
        scene,
        |_| {},
        |document, _| {
            *document = document.replace("e30", "e39");
        },
    );
    assert_eq!(frames, 1);
}

#[test]
fn a_system_spawn_of_an_unholdable_pose_is_refused_live_and_applied_under_replay() {
    static SPAWNED: std::sync::Mutex<Vec<bool>> = std::sync::Mutex::new(Vec::new());
    fn spawn_wide(world: &mut ludion_ecs::World, ctx: &ludion_ecs::SystemCtx) {
        if ctx.frame.as_u64() == 1 {
            let at = Transform {
                scale: [3e38; 3],
                ..Transform::default()
            };
            let spawned =
                ludion_engine::spawn_prefab(world, "big.prefab.yaml", Some(at), None, false);
            SPAWNED.lock().unwrap().push(spawned.is_ok());
        }
    }

    let root = pose_project();
    let boot = || {
        Engine::builder()
            .project_root(root.path())
            .system("spawn_wide", spawn_wide)
    };
    let sink = SharedSink::default();
    let mut engine = boot().build().expect("boots");
    engine.load_inline_scene(EMPTY_SCENE).unwrap();
    engine.set_recording(sink.clone()).unwrap();
    recorded(
        &mut engine,
        Command::SimStep(SimStepParams {
            ticks: 3,
            hash: false,
        }),
    );
    engine.stop_recording().unwrap();
    ludion_engine::replay_hashes_with(boot(), &sink.bytes(), root.path()).unwrap();
    assert_eq!(*SPAWNED.lock().unwrap(), [false, true]);
}

#[test]
fn a_refusal_over_a_destroyed_nav_goal_names_the_lost_reference() {
    let root = temp_project();
    let scene = "format: 1\nentities:\n  - name: target\n    components:\n      Transform: {}\n  - name: unit\n    components:\n      Transform: {}\n      NavGroup:\n        goal:\n          entity:\n            index: 0\n            generation: 0\n";
    std::fs::write(root.join("nav.yaml"), scene).unwrap();
    let mut engine = Engine::builder()
        .project_root(root.path())
        .components(ludion_engine::formation::register)
        .nav(Default::default())
        .build()
        .unwrap();
    ok(
        &mut engine,
        Command::SceneLoad(SceneLoadParams {
            path: "nav.yaml".into(),
        }),
    );
    let ids: BTreeMap<String, EntityId> = engine
        .world_mut()
        .query_ids::<(&ludion_engine::Name,)>()
        .map(|(id, (name,))| (name.0.clone(), id))
        .collect();
    ok(
        &mut engine,
        Command::EntityDestroy(EntityDestroyParams {
            entity: ids["target"],
        }),
    );

    let refused = dispatch(&mut engine, save_cmd("nav.yaml", false)).unwrap_err();
    assert_eq!(refused.code.as_str(), "L3061", "{refused:?}");
    for said in [
        "`unit`",
        "NavGroup",
        "its `goal.entity` named an entity that no longer exists",
    ] {
        assert!(
            refused.message.contains(said),
            "{said}: {}",
            refused.message
        );
    }
    assert_eq!(
        std::fs::read_to_string(root.join("nav.yaml")).unwrap(),
        scene
    );

    ok(
        &mut engine,
        set_component(
            ids["unit"],
            "NavGroup",
            json!({"goal": {"at": [1.0, 0.0, 0.0]}}),
        ),
    );
    ok(&mut engine, save_cmd("nav.yaml", false));
}

#[test]
fn a_refusal_over_an_unnamed_entitys_lost_reference_says_only_the_loads_words() {
    let root = temp_project();
    let scene = "format: 1\nentities:\n  - name: target\n    components:\n      Transform: {}\n  - components:\n      Transform: {}\n      NavGroup:\n        goal:\n          entity:\n            index: 0\n            generation: 0\n";
    std::fs::write(root.join("nav.yaml"), scene).unwrap();
    let mut engine = Engine::builder()
        .project_root(root.path())
        .components(ludion_engine::formation::register)
        .nav(Default::default())
        .build()
        .unwrap();
    ok(
        &mut engine,
        Command::SceneLoad(SceneLoadParams {
            path: "nav.yaml".into(),
        }),
    );
    let target = engine
        .world_mut()
        .query_ids::<(&ludion_engine::Name,)>()
        .map(|(id, _)| id)
        .next()
        .unwrap();
    ok(
        &mut engine,
        Command::EntityDestroy(EntityDestroyParams { entity: target }),
    );

    let refused = dispatch(&mut engine, save_cmd("nav.yaml", false)).unwrap_err();
    assert_eq!(refused.code.as_str(), "L3061", "{refused:?}");
    assert!(
        refused.message.contains("neither `at` nor `entity`"),
        "{}",
        refused.message
    );
    assert!(
        !refused.message.contains("no longer exists"),
        "{}",
        refused.message
    );
}
