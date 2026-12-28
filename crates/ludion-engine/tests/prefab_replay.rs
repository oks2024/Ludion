//! Replay proof for runtime prefabs: a recording carries every prefab text the library read as an
//! inline `prefab_text` record, so a spawn/despawn/spawn session reproduces its hash trace from a
//! checkout where the prefab file has since changed or vanished, and a replay never falls back to disk.

use ludion_testkit::ScratchDir;
use std::path::Path;
use std::sync::{Arc, Mutex};

use ludion_core::ids::EntityId;
use ludion_core::time::FrameIndex;
use ludion_ecs::{SystemCtx, World};
use ludion_engine::{
    CheckpointConfig, Checkpoints, Engine, EngineBuilder, MapSpawn, SceneSwitch,
    replay_hashes_with, spawn_map, spawn_prefab,
};
use ludion_protocol::command::{
    AssetReloadParams, CheckpointNameParams, EngineRestoreParams, Placement, PrefabSpawnParams,
    SceneLoadParams, SimStepParams,
};
use ludion_protocol::replay::{ReplayReader, ReplayRecord, ReplayWriter};
use ludion_protocol::{Command, ResponseBody};
use ludion_sim::WorldHash;

const PATH: &str = "crate.prefab.yaml";

const V1: &str = "\
format: 1
kind: prefab
name: crate
entities:
  - name: base
    components:
      Transform:
        translation:
          - 1.0
          - 0.0
          - 0.0
  - name: lid
    components:
      Transform:
        translation:
          - 0.0
          - 1.0
          - 0.0
      Parent:
        index: 0
        generation: 0
      Joint:
        a:
          index: 0
          generation: 0
        b:
          index: 1
          generation: 0
        kind:
          fixed: {}
";

/// A different valid prefab: another translation and a third part.
const V2: &str = "\
format: 1
kind: prefab
name: crate
entities:
  - name: base
    components:
      Transform:
        translation:
          - 5.0
          - 0.0
          - 0.0
  - name: lid
    components:
      Transform:
        translation:
          - 0.0
          - 2.0
          - 0.0
      Parent:
        index: 0
        generation: 0
  - name: latch
    components:
      Transform:
        translation:
          - 0.0
          - 0.0
          - 3.0
";

const V3: &str = "\
format: 1
kind: prefab
name: crate
entities:
  - name: base
    components:
      Transform:
        translation:
          - 9.0
          - 9.0
          - 9.0
";

const SCENE: &str = "\
format: 1
seed: 3
entities:
  - name: camera
    components:
      Transform: {}
";

/// The ids each spawn returned, in spawn order.
#[derive(Default)]
struct Spawned(Vec<Vec<EntityId>>);

/// Spawns at 2 (named `a`), despawns the first spawn's root at 4 (the cascade takes the child), and
/// spawns again at 6 (named `b`).
fn spawner(world: &mut World, ctx: &SystemCtx) {
    match ctx.frame.as_u64() {
        2 | 6 => {
            let name = if ctx.frame.as_u64() == 2 { "a" } else { "b" };
            // A refused spawn (a replay whose record is missing) is a no-op, not a panic.
            if let Ok(ids) = spawn_prefab(world, PATH, None, Some(name), false) {
                let mut spawned = world.remove_resource::<Spawned>().unwrap_or_default();
                spawned.0.push(ids);
                world.insert_resource(spawned);
            }
        }
        4 => {
            if let Some(root) = world.resource::<Spawned>().map(|spawned| spawned.0[0][0]) {
                world.despawn(root).expect("the root is alive");
            }
        }
        _ => {}
    }
}

fn root(tag: &str) -> ScratchDir {
    let dir = ScratchDir::new(&format!("prefab-replay-{tag}"));
    std::fs::write(dir.join(PATH), V1).unwrap();
    dir
}

fn game(root: &Path) -> EngineBuilder {
    Engine::builder()
        .system("spawner", spawner)
        .project_root(root)
}

#[derive(Clone, Default)]
struct SharedSink(Arc<Mutex<Vec<u8>>>);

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

type Trace = Vec<(FrameIndex, WorldHash)>;

/// Steps `engine` one tick at a time until `until`, extending `trace` with each `(frame, hash)`.
fn run_to(engine: &mut Engine, until: u64, trace: &mut Trace) {
    while engine.frame().as_u64() < until {
        engine
            .execute(Command::SimStep(SimStepParams {
                ticks: 1,
                hash: false,
            }))
            .unwrap();
        trace.push((engine.frame(), engine.world_hash().unwrap()));
    }
}

fn start(engine: &mut Engine) -> Trace {
    engine.load_inline_scene(SCENE).unwrap();
    vec![(engine.frame(), engine.world_hash().unwrap())]
}

/// Records `steps` ticks of the spawner game over `root`, returning the live trace and the bytes.
fn record(root: &Path, steps: u64) -> (Trace, Vec<u8>) {
    let sink = SharedSink::default();
    let mut engine = game(root).build().unwrap();
    let mut trace = start(&mut engine);
    engine.set_recording(sink.clone()).unwrap();
    run_to(&mut engine, steps, &mut trace);
    engine.stop_recording().unwrap();
    (trace, sink.bytes())
}

fn prefab_texts(bytes: &[u8]) -> Vec<(FrameIndex, String)> {
    ReplayReader::new(bytes)
        .unwrap()
        .records()
        .unwrap()
        .into_iter()
        .filter_map(|record| match record {
            ReplayRecord::PrefabText {
                frame, document, ..
            } => Some((frame, document)),
            _ => None,
        })
        .collect()
}

fn replay(root: &Path, bytes: &[u8]) -> Trace {
    replay_hashes_with(game(root), bytes, root).unwrap()
}

#[test]
fn a_spawn_despawn_spawn_session_replays_from_a_changed_and_a_deleted_prefab() {
    let root = root("gate");
    let (live, bytes) = record(&root, 8);

    let texts = prefab_texts(&bytes);
    assert_eq!(texts.len(), 1, "one disk read, one record");
    assert_eq!(texts[0], (FrameIndex::new(2), V1.to_owned()));

    assert_eq!(replay(&root, &bytes), live, "unchanged checkout");
    std::fs::write(root.join(PATH), V2).unwrap();
    assert_eq!(replay(&root, &bytes), live, "a changed prefab file");
    std::fs::remove_file(root.join(PATH)).unwrap();
    assert_eq!(replay(&root, &bytes), live, "a deleted prefab file");
}

#[test]
fn a_reload_is_recorded_and_the_later_spawn_replays_the_new_text() {
    let root = root("reload");
    let sink = SharedSink::default();
    let mut engine = game(&root).build().unwrap();
    let mut trace = start(&mut engine);
    engine.set_recording(sink.clone()).unwrap();
    run_to(&mut engine, 4, &mut trace);
    std::fs::write(root.join(PATH), V2).unwrap();
    let reload_frame = engine.frame();
    engine
        .execute(Command::AssetReload(AssetReloadParams {
            path: Some(PATH.to_owned()),
        }))
        .unwrap();
    run_to(&mut engine, 8, &mut trace);
    engine.stop_recording().unwrap();
    let bytes = sink.bytes();

    let texts = prefab_texts(&bytes);
    assert_eq!(
        texts,
        vec![
            (FrameIndex::new(2), V1.to_owned()),
            (reload_frame, V2.to_owned())
        ]
    );

    std::fs::write(root.join(PATH), V3).unwrap();
    assert_eq!(replay(&root, &bytes), trace);
    std::fs::remove_file(root.join(PATH)).unwrap();
    assert_eq!(replay(&root, &bytes), trace);

    // The frame-6 spawn is the three-part v2 on the live run too.
    let spawned = engine.world().resource::<Spawned>().unwrap();
    assert_eq!(spawned.0[0].len(), 2);
    assert_eq!(spawned.0[1].len(), 3);
}

#[test]
fn arming_after_the_first_read_is_refused_and_records_nothing() {
    let root = root("arm");
    let sink = SharedSink::default();
    let mut engine = game(&root).build().unwrap();
    let mut trace = start(&mut engine);
    run_to(&mut engine, 3, &mut trace);

    // The held prefab text was read at frame 2; a recording armed now would start mid-session.
    let refused = engine.set_recording(sink.clone()).unwrap_err();
    assert_eq!(refused.code.as_str(), "L3047");
    assert!(!engine.is_recording());
    assert!(sink.bytes().is_empty());
}

#[test]
fn a_recording_without_its_prefab_record_is_refused_not_read_from_disk() {
    let root = root("miss");
    let (live, bytes) = record(&root, 8);

    let reader = ReplayReader::new(&bytes).unwrap();
    let mut stripped = Vec::new();
    let mut writer = ReplayWriter::new(&mut stripped, reader.header()).unwrap();
    for record in reader.records().unwrap() {
        if !matches!(record, ReplayRecord::PrefabText { .. }) {
            writer.write_record(&record).unwrap();
        }
    }
    writer.into_inner().unwrap();

    // The file is still on disk: only a library that read it would reproduce the live trace.
    let replayed = replay(&root, &stripped);
    assert_ne!(replayed, live, "the spawn must be refused");
    assert_eq!(
        replayed[1], live[1],
        "the traces agree until the spawn frame"
    );
}

/// Steps `ticks` ticks one at a time, extending `trace` with each `(frame, hash)`.
fn run_ticks(engine: &mut Engine, ticks: u64, trace: &mut Trace) {
    for _ in 0..ticks {
        engine
            .execute(Command::SimStep(SimStepParams {
                ticks: 1,
                hash: false,
            }))
            .unwrap();
        trace.push((engine.frame(), engine.world_hash().unwrap()));
    }
}

/// A command between ticks restamps the last trace entry, as a replay's drive does.
fn restamp(engine: &mut Engine, trace: &mut Trace) {
    *trace.last_mut().unwrap() = (engine.frame(), engine.world_hash().unwrap());
}

fn wire_spawn(engine: &mut Engine, path: &str, name: &str) -> Vec<EntityId> {
    let reply = engine
        .execute(Command::PrefabSpawn(PrefabSpawnParams {
            path: path.to_owned(),
            transform: None::<Placement>,
            name: Some(name.to_owned()),
            presentation: false,
        }))
        .unwrap();
    match reply.body {
        ResponseBody::PrefabSpawned { entities } => entities,
        other => panic!("unexpected reply {other:?}"),
    }
}

#[test]
fn a_spawn_after_a_rebuild_with_the_file_gone_replays_as_refused() {
    let root = root("rebuild");
    std::fs::write(root.join("scene.yaml"), SCENE).unwrap();
    let sink = SharedSink::default();
    let mut engine = game(&root).build().unwrap();
    let mut trace = start(&mut engine);
    engine.set_recording(sink.clone()).unwrap();
    run_ticks(&mut engine, 4, &mut trace);
    assert!(
        engine.world().resource::<Spawned>().is_some(),
        "the first spawn read the file"
    );

    std::fs::remove_file(root.join(PATH)).unwrap();
    engine
        .execute(Command::SceneLoad(SceneLoadParams {
            path: "scene.yaml".to_owned(),
        }))
        .unwrap();
    restamp(&mut engine, &mut trace);
    run_ticks(&mut engine, 4, &mut trace);
    assert!(
        engine.world().resource::<Spawned>().is_none(),
        "the rebuilt library re-reads the missing file and refuses"
    );
    engine.stop_recording().unwrap();
    let bytes = sink.bytes();

    assert_eq!(replay(&root, &bytes), trace);
}

#[test]
fn a_restore_rewinding_past_a_read_replays_the_text_read_after_it() {
    let root = root("restore");
    let sink = SharedSink::default();
    let mut engine = game(&root).build().unwrap();
    let mut trace = start(&mut engine);
    engine.set_recording(sink.clone()).unwrap();
    run_ticks(&mut engine, 1, &mut trace);
    let snapshot = match engine.execute(Command::EngineSnapshot).unwrap().body {
        ResponseBody::Snapshot { snapshot } => snapshot,
        other => panic!("unexpected reply {other:?}"),
    };
    // One tick past the spawn, so its hash is not the entry the restore restamps.
    run_ticks(&mut engine, 3, &mut trace);
    assert_eq!(engine.world().resource::<Spawned>().unwrap().0[0].len(), 2);

    std::fs::write(root.join(PATH), V2).unwrap();
    engine
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .unwrap();
    restamp(&mut engine, &mut trace);
    run_ticks(&mut engine, 2, &mut trace);
    engine.stop_recording().unwrap();
    let bytes = sink.bytes();

    assert_eq!(replay(&root, &bytes), trace, "the file as recorded");
    std::fs::write(root.join(PATH), V3).unwrap();
    assert_eq!(replay(&root, &bytes), trace, "a changed file");
}

#[test]
fn a_same_frame_reload_between_two_wire_spawns_replays_in_order() {
    let root = root("same-frame");
    let sink = SharedSink::default();
    let mut engine = Engine::builder().project_root(&*root).build().unwrap();
    let mut trace = start(&mut engine);
    engine.set_recording(sink.clone()).unwrap();
    run_ticks(&mut engine, 2, &mut trace);
    assert_eq!(wire_spawn(&mut engine, PATH, "a").len(), 2);
    restamp(&mut engine, &mut trace);
    std::fs::write(root.join(PATH), V2).unwrap();
    engine
        .execute(Command::AssetReload(AssetReloadParams {
            path: Some(PATH.to_owned()),
        }))
        .unwrap();
    assert_eq!(wire_spawn(&mut engine, PATH, "b").len(), 3);
    restamp(&mut engine, &mut trace);
    run_ticks(&mut engine, 2, &mut trace);
    engine.stop_recording().unwrap();
    let bytes = sink.bytes();

    // Both texts carry one stamp: a stamp-only lookup cannot order them, the stream position can.
    let texts = prefab_texts(&bytes);
    assert_eq!(texts.len(), 2);
    assert_eq!(texts[0].0, texts[1].0);
    assert_eq!((texts[0].1.as_str(), texts[1].1.as_str()), (V1, V2));

    let bare = |root: &Path| replay_hashes_with(Engine::builder(), &bytes, root).unwrap();
    std::fs::write(root.join(PATH), V3).unwrap();
    assert_eq!(bare(&root), trace);
    std::fs::remove_file(root.join(PATH)).unwrap();
    assert_eq!(bare(&root), trace);
}

/// Spawns once, at frame 3.
fn spawn_at_three(world: &mut World, ctx: &SystemCtx) {
    if ctx.frame.as_u64() == 3 {
        spawn_prefab(world, PATH, None, Some("late"), false).expect("the prefab is readable");
    }
}

#[test]
fn a_free_run_read_mid_batch_is_stamped_at_its_tick() {
    let root = root("free-run");
    let sink = SharedSink::default();
    let mut engine = Engine::builder()
        .system("spawn_at_three", spawn_at_three)
        .project_root(&*root)
        .build()
        .unwrap();
    let mut trace = start(&mut engine);
    engine.set_recording(sink.clone()).unwrap();
    engine.execute(Command::SimResume).unwrap();
    restamp(&mut engine, &mut trace);
    for _ in 0..6 {
        assert!(engine.advance_live());
        trace.push((engine.frame(), engine.world_hash().unwrap()));
    }
    engine.stop_recording().unwrap();
    let bytes = sink.bytes();

    assert_eq!(
        prefab_texts(&bytes),
        vec![(FrameIndex::new(3), V1.to_owned())]
    );
    let replayed = replay_hashes_with(
        Engine::builder()
            .system("spawn_at_three", spawn_at_three)
            .project_root(&*root),
        &bytes,
        &root,
    )
    .unwrap();
    assert_eq!(replayed, trace);
}

#[test]
fn a_reload_through_a_dotted_path_refreshes_the_held_prefab() {
    let root = root("dotted");
    let mut engine = Engine::builder().project_root(&*root).build().unwrap();
    engine.load_inline_scene(SCENE).unwrap();
    assert_eq!(wire_spawn(&mut engine, "./crate.prefab.yaml", "a").len(), 2);

    std::fs::write(root.join(PATH), V2).unwrap();
    let reply = engine
        .execute(Command::AssetReload(AssetReloadParams {
            path: Some("./crate.prefab.yaml".to_owned()),
        }))
        .unwrap();
    match reply.body {
        ResponseBody::AssetsReloaded { paths, .. } => assert!(!paths.is_empty()),
        other => panic!("unexpected reply {other:?}"),
    }
    assert_eq!(wire_spawn(&mut engine, PATH, "b").len(), 3);
}

const OUTER: &str = "\
format: 1
kind: prefab
name: outer
entities:
  - name: hull
    components:
      Transform: {}
  - name: inner
    prefab: inner.prefab.yaml
    transform:
      translation:
        - 0.0
        - 2.0
        - 0.0
";

const INNER: &str = "\
format: 1
kind: prefab
name: inner
entities:
  - name: gun
    components:
      Transform: {}
";

fn nested_spawner(world: &mut World, ctx: &SystemCtx) {
    if ctx.frame.as_u64() == 2 {
        // A refused spawn (a replay whose record is missing) is a no-op, not a panic.
        let _ = spawn_prefab(world, "outer.prefab.yaml", None, Some("o"), false);
    }
}

#[test]
fn a_nested_spawn_records_both_texts_and_replays_from_deleted_files() {
    let root = root("nested");
    std::fs::write(root.join("outer.prefab.yaml"), OUTER).unwrap();
    std::fs::write(root.join("inner.prefab.yaml"), INNER).unwrap();
    let game = |root: &Path| {
        Engine::builder()
            .system("nested_spawner", nested_spawner)
            .project_root(root)
    };

    let sink = SharedSink::default();
    let mut engine = game(&root).build().unwrap();
    let mut live = start(&mut engine);
    engine.set_recording(sink.clone()).unwrap();
    run_to(&mut engine, 5, &mut live);
    engine.stop_recording().unwrap();
    let bytes = sink.bytes();

    let mut texts: Vec<String> = prefab_texts(&bytes)
        .into_iter()
        .map(|(_, document)| document)
        .collect();
    texts.sort();
    let mut want = vec![OUTER.to_owned(), INNER.to_owned()];
    want.sort();
    assert_eq!(
        texts, want,
        "the outer and the nested read are both recorded"
    );

    std::fs::remove_file(root.join("outer.prefab.yaml")).unwrap();
    std::fs::remove_file(root.join("inner.prefab.yaml")).unwrap();
    assert_eq!(
        replay_hashes_with(game(&root), &bytes, &root).unwrap(),
        live
    );
}

// --- Scene-load reads and nested reloads -------------------------------------------------------

/// A different valid inner prefab: the gun sits elsewhere.
const INNER_MOVED: &str = "\
format: 1
kind: prefab
name: inner
entities:
  - name: gun
    components:
      Transform:
        translation:
          - 3.0
          - 0.0
          - 0.0
";

/// The inner prefab with its only part renamed, so an override on `gun` has nothing to land on.
const INNER_RENAMED: &str = "\
format: 1
kind: prefab
name: inner
entities:
  - name: barrel
    components:
      Transform: {}
";

/// An outer prefab whose nested instance overrides the inner `gun`.
const OUTER_OVERRIDING: &str = "\
format: 1
kind: prefab
name: outer
entities:
  - name: hull
    components:
      Transform: {}
  - name: inner
    prefab: inner.prefab.yaml
    overrides:
      gun:
        Transform:
          translation:
            - 0.0
            - 0.0
            - 4.0
";

/// A scene whose `o` entry is an instance of the nesting outer prefab.
const INSTANCE_SCENE: &str = "\
format: 1
seed: 4
entities:
  - name: camera
    components:
      Transform: {}
  - name: o
    prefab: outer.prefab.yaml
";

/// A district whose `o` entry is an instance of the nesting outer prefab, with the switch's anchor.
const INSTANCE_DISTRICT: &str = "\
format: 1
seed: 4
entities:
  - name: gate-from-start
    components:
      Transform:
        translation:
          - 40.0
          - 0.0
          - -10.0
  - name: o
    prefab: outer.prefab.yaml
";

/// A root holding the nesting prefab pair and the instance scene files.
fn nested_root(tag: &str) -> ScratchDir {
    let root = root(tag);
    std::fs::write(root.join("outer.prefab.yaml"), OUTER).unwrap();
    std::fs::write(root.join("inner.prefab.yaml"), INNER).unwrap();
    std::fs::write(root.join("scene.yaml"), INSTANCE_SCENE).unwrap();
    std::fs::write(root.join("next.yaml"), INSTANCE_DISTRICT).unwrap();
    root
}

/// The record stream as markers, in stream order: `None` for a scene load or switch, the document
/// for a prefab text.
fn stream(bytes: &[u8]) -> Vec<Option<String>> {
    ReplayReader::new(bytes)
        .unwrap()
        .records()
        .unwrap()
        .into_iter()
        .filter_map(|record| match record {
            ReplayRecord::PrefabText { document, .. } => Some(Some(document)),
            ReplayRecord::SceneLoad { .. } | ReplayRecord::SceneSwitch { .. } => Some(None),
            _ => None,
        })
        .collect()
}

/// Replays `bytes` from `root` unchanged, after the nesting files are edited, then deleted.
fn assert_replays_without_the_prefab_files(root: &Path, bytes: &[u8], live: &Trace) {
    let bare = |root: &Path| replay_hashes_with(Engine::builder(), bytes, root).unwrap();
    assert_eq!(&bare(root), live, "unchanged checkout");
    std::fs::write(root.join("outer.prefab.yaml"), V3).unwrap();
    std::fs::write(root.join("inner.prefab.yaml"), INNER_MOVED).unwrap();
    assert_eq!(&bare(root), live, "changed prefab files");
    std::fs::remove_file(root.join("outer.prefab.yaml")).unwrap();
    std::fs::remove_file(root.join("inner.prefab.yaml")).unwrap();
    assert_eq!(&bare(root), live, "deleted prefab files");
}

#[test]
fn a_scene_load_of_an_instance_scene_records_its_reads_in_the_new_epoch() {
    let root = nested_root("load-reads");
    let sink = SharedSink::default();
    let mut engine = Engine::builder().project_root(&*root).build().unwrap();
    let mut trace = start(&mut engine);
    engine.set_recording(sink.clone()).unwrap();
    run_ticks(&mut engine, 2, &mut trace);
    engine
        .execute(Command::SceneLoad(SceneLoadParams {
            path: "scene.yaml".to_owned(),
        }))
        .unwrap();
    restamp(&mut engine, &mut trace);
    run_ticks(&mut engine, 3, &mut trace);
    engine.stop_recording().unwrap();
    let bytes = sink.bytes();

    let records = stream(&bytes);
    assert_eq!(records[0], None, "the scene load comes first");
    let mut texts: Vec<String> = records[1..].iter().flatten().cloned().collect();
    texts.sort();
    let mut want = vec![OUTER.to_owned(), INNER.to_owned()];
    want.sort();
    assert_eq!(texts, want, "both reads follow the scene load");

    assert_replays_without_the_prefab_files(&root, &bytes, &trace);
}

#[test]
fn a_header_scene_with_instances_replays_from_deleted_prefab_files() {
    let root = nested_root("header");
    let sink = SharedSink::default();
    let mut engine = Engine::builder().project_root(&*root).build().unwrap();
    engine.load_inline_scene(INSTANCE_SCENE).unwrap();
    let mut trace = vec![(engine.frame(), engine.world_hash().unwrap())];
    engine.set_recording(sink.clone()).unwrap();
    run_to(&mut engine, 5, &mut trace);
    engine.stop_recording().unwrap();
    let bytes = sink.bytes();

    let texts = prefab_texts(&bytes);
    assert_eq!(texts.len(), 2);
    assert!(texts.iter().all(|(frame, _)| *frame == FrameIndex::ZERO));

    assert_replays_without_the_prefab_files(&root, &bytes, &trace);
}

/// Requests a switch to `next.yaml` on frame 2, carrying nothing.
fn switch_at_two(world: &mut World, ctx: &SystemCtx) {
    if ctx.frame.as_u64() == 2
        && let Some(switch) = world.resource_mut::<ludion_engine::SceneSwitch>()
    {
        switch.request("next.yaml", "gate-from-start", Vec::new());
    }
}

#[test]
fn a_district_switch_into_instances_replays_from_deleted_prefab_files() {
    let root = nested_root("switch");
    let sink = SharedSink::default();
    let mut engine = Engine::builder()
        .system("switch_at_two", switch_at_two)
        .project_root(&*root)
        .build()
        .unwrap();
    let mut trace = start(&mut engine);
    engine.set_recording(sink.clone()).unwrap();
    run_to(&mut engine, 6, &mut trace);
    engine.stop_recording().unwrap();
    let bytes = sink.bytes();

    let texts: Vec<String> = stream(&bytes).into_iter().flatten().collect();
    assert_eq!(texts.len(), 2, "the switch recorded both reads: {texts:?}");

    std::fs::remove_file(root.join("next.yaml")).unwrap();
    let replayed = |root: &Path| {
        replay_hashes_with(
            Engine::builder().system("switch_at_two", switch_at_two),
            &bytes,
            root,
        )
        .unwrap()
    };
    assert_eq!(replayed(&root), trace, "unchanged prefab files");
    std::fs::write(root.join("outer.prefab.yaml"), V3).unwrap();
    std::fs::write(root.join("inner.prefab.yaml"), INNER_MOVED).unwrap();
    assert_eq!(replayed(&root), trace, "changed prefab files");
    std::fs::remove_file(root.join("outer.prefab.yaml")).unwrap();
    std::fs::remove_file(root.join("inner.prefab.yaml")).unwrap();
    assert_eq!(replayed(&root), trace, "deleted prefab files");
}

/// Spawns the outer prefab at frames 2 and 6, named `first` and `second`.
fn twice_spawner(world: &mut World, ctx: &SystemCtx) {
    let name = match ctx.frame.as_u64() {
        2 => "first",
        6 => "second",
        _ => return,
    };
    let _ = spawn_prefab(world, "outer.prefab.yaml", None, Some(name), false);
}

/// The translation of the entity named `name`.
fn translation_of(world: &mut World, name: &str) -> [f32; 3] {
    world
        .query::<(&ludion_engine::Name, &ludion_engine::Transform)>()
        .find(|(named, _)| named.0 == name)
        .map(|(_, transform)| transform.translation)
        .unwrap_or_else(|| panic!("no entity named `{name}`"))
}

fn reload(engine: &mut Engine, path: &str) -> Result<(), String> {
    engine
        .execute(Command::AssetReload(AssetReloadParams {
            path: Some(path.to_owned()),
        }))
        .map(|_| ())
        .map_err(|error| error.message)
}

#[test]
fn reloading_a_nested_prefab_refreshes_the_outer_live_and_in_replay() {
    let root = nested_root("nested-reload");
    let sink = SharedSink::default();
    let mut engine = Engine::builder()
        .system("twice_spawner", twice_spawner)
        .project_root(&*root)
        .build()
        .unwrap();
    let mut trace = start(&mut engine);
    engine.set_recording(sink.clone()).unwrap();
    run_to(&mut engine, 4, &mut trace);
    std::fs::write(root.join("inner.prefab.yaml"), INNER_MOVED).unwrap();
    reload(&mut engine, "inner.prefab.yaml").unwrap();
    run_to(&mut engine, 8, &mut trace);
    engine.stop_recording().unwrap();
    let bytes = sink.bytes();

    let world = engine.world_mut();
    assert_eq!(translation_of(world, "first/inner/gun"), [0.0, 2.0, 0.0]);
    assert_eq!(translation_of(world, "second/inner/gun"), [3.0, 2.0, 0.0]);

    let replayed = |root: &Path| {
        replay_hashes_with(
            Engine::builder().system("twice_spawner", twice_spawner),
            &bytes,
            root,
        )
        .unwrap()
    };
    std::fs::remove_file(root.join("outer.prefab.yaml")).unwrap();
    std::fs::remove_file(root.join("inner.prefab.yaml")).unwrap();
    assert_eq!(replayed(&root), trace, "both prefab files deleted");
}

#[test]
fn arming_after_a_reload_relogs_the_text_the_load_read_then_the_reload() {
    let root = nested_root("arm-reload");
    let sink = SharedSink::default();
    let mut engine = Engine::builder()
        .system("twice_spawner", twice_spawner)
        .project_root(&*root)
        .build()
        .unwrap();
    engine.load_inline_scene(INSTANCE_SCENE).unwrap();
    std::fs::write(root.join("inner.prefab.yaml"), INNER_MOVED).unwrap();
    reload(&mut engine, "inner.prefab.yaml").unwrap();
    let mut trace = vec![(engine.frame(), engine.world_hash().unwrap())];
    engine.set_recording(sink.clone()).unwrap();
    run_to(&mut engine, 8, &mut trace);
    engine.stop_recording().unwrap();
    let bytes = sink.bytes();

    let world = engine.world_mut();
    assert_eq!(translation_of(world, "o/inner/gun"), [0.0, 2.0, 0.0]);
    assert_eq!(translation_of(world, "second/inner/gun"), [3.0, 2.0, 0.0]);

    let replayed = |root: &Path| {
        replay_hashes_with(
            Engine::builder().system("twice_spawner", twice_spawner),
            &bytes,
            root,
        )
        .unwrap()
    };
    std::fs::remove_file(root.join("outer.prefab.yaml")).unwrap();
    std::fs::remove_file(root.join("inner.prefab.yaml")).unwrap();
    assert_eq!(replayed(&root), trace, "both prefab files deleted");
}

#[test]
fn a_nested_edit_that_breaks_the_outer_is_refused_naming_it() {
    let root = nested_root("nested-break");
    std::fs::write(root.join("outer.prefab.yaml"), OUTER_OVERRIDING).unwrap();
    let mut engine = Engine::builder()
        .system("twice_spawner", twice_spawner)
        .project_root(&*root)
        .build()
        .unwrap();
    engine.load_inline_scene(SCENE).unwrap();
    let mut trace = Trace::new();
    run_to(&mut engine, 4, &mut trace);
    assert_eq!(
        translation_of(engine.world_mut(), "first/inner/gun"),
        [0.0, 0.0, 4.0]
    );

    std::fs::write(root.join("inner.prefab.yaml"), INNER_RENAMED).unwrap();
    let refusal = reload(&mut engine, "inner.prefab.yaml").unwrap_err();
    assert!(
        refusal.contains("outer.prefab.yaml") && refusal.contains("breaks"),
        "{refusal}"
    );

    run_to(&mut engine, 8, &mut trace);
    assert_eq!(
        translation_of(engine.world_mut(), "second/inner/gun"),
        [0.0, 0.0, 4.0],
        "a later spawn still composes the old inner"
    );
}

/// What a scripted tick asks for.
#[derive(Clone, Copy)]
enum Act {
    Capture,
    Restore,
    Spawn(&'static str),
    Room,
    Switch,
}

/// Each scripted spawn's outcome, in order: the part count, or the refusal's code. Kept outside the
/// world, which a restore rewinds.
type Outcomes = Arc<Mutex<Vec<Result<usize, String>>>>;

fn scripted(root: &Path, script: &[(u64, Act)], outcomes: &Outcomes) -> EngineBuilder {
    let script = script.to_vec();
    let outcomes = Arc::clone(outcomes);
    Engine::builder()
        .project_root(root)
        .checkpoints(CheckpointConfig { max_slots: 4 })
        .system("director", move |world: &mut World, ctx: &SystemCtx| {
            for (_, act) in script.iter().filter(|(at, _)| *at == ctx.frame.as_u64()) {
                let spawned = match act {
                    Act::Capture => {
                        world.resource_mut::<Checkpoints>().unwrap().capture("a");
                        continue;
                    }
                    Act::Restore => {
                        world.resource_mut::<Checkpoints>().unwrap().restore("a");
                        continue;
                    }
                    Act::Switch => {
                        world.resource_mut::<SceneSwitch>().unwrap().request(
                            "next.yaml",
                            "gate-from-start",
                            Vec::new(),
                        );
                        continue;
                    }
                    Act::Spawn(path) => spawn_prefab(world, path, None, None, false),
                    Act::Room => spawn_map(world, "crypt.map.yaml", MapSpawn::default()),
                };
                outcomes.lock().unwrap().push(
                    spawned
                        .map(|ids| ids.len())
                        .map_err(|found| found[0].code.as_str().to_owned()),
                );
            }
        })
}

/// A recording of the scripted game, and the live side of it.
struct Session {
    script: Vec<(u64, Act)>,
    engine: Engine,
    outcomes: Outcomes,
    sink: SharedSink,
    trace: Trace,
    // Declared last, so dropped after the engine.
    root: ScratchDir,
}

impl Session {
    fn new(root: ScratchDir, scene: &str, script: &[(u64, Act)]) -> Self {
        let outcomes = Outcomes::default();
        let sink = SharedSink::default();
        let mut engine = scripted(&root, script, &outcomes).build().unwrap();
        engine.load_inline_scene(scene).unwrap();
        let trace = vec![(engine.frame(), engine.world_hash().unwrap())];
        engine.set_recording(sink.clone()).unwrap();
        Session {
            root,
            script: script.to_vec(),
            engine,
            outcomes,
            sink,
            trace,
        }
    }

    fn run_to(&mut self, until: u64) {
        run_to(&mut self.engine, until, &mut self.trace);
    }

    fn command(&mut self, command: Command) {
        self.engine.execute(command).unwrap();
        restamp(&mut self.engine, &mut self.trace);
    }

    fn outcomes(&self) -> Vec<Result<usize, String>> {
        self.outcomes.lock().unwrap().clone()
    }

    /// Stops the recording, deletes `gone`, and replays every hash.
    fn assert_replays_without(mut self, gone: &[&str]) {
        self.engine.stop_recording().unwrap();
        for path in gone {
            std::fs::remove_file(self.root.join(path)).unwrap();
        }
        let builder = scripted(&self.root, &self.script, &Outcomes::default());
        let replayed = replay_hashes_with(builder, &self.sink.bytes(), &self.root).unwrap();
        assert_eq!(replayed, self.trace);
    }
}

fn unresolved() -> Result<usize, String> {
    Err("L1230".to_owned())
}

fn scripted_spawns_replay(tag: &str, script: &[(u64, Act)], spawns: usize) {
    let mut session = Session::new(root(tag), SCENE, script);
    session.run_to(8);
    assert_eq!(session.outcomes(), vec![Ok(2); spawns]);
    session.assert_replays_without(&[PATH]);
}

#[test]
fn a_spawn_a_checkpoint_restore_and_a_spawn_replay() {
    let script = [
        (2, Act::Spawn(PATH)),
        (3, Act::Capture),
        (4, Act::Restore),
        (6, Act::Spawn(PATH)),
    ];
    scripted_spawns_replay("cp-around", &script, 2);
}

#[test]
fn a_first_spawn_after_a_checkpoint_restore_replays() {
    let script = [(1, Act::Capture), (3, Act::Restore), (5, Act::Spawn(PATH))];
    scripted_spawns_replay("cp-first", &script, 1);
}

#[test]
fn a_spawn_between_the_capture_and_the_restore_replays() {
    let script = [
        (1, Act::Capture),
        (2, Act::Spawn(PATH)),
        (4, Act::Restore),
        (6, Act::Spawn(PATH)),
    ];
    scripted_spawns_replay("cp-between", &script, 2);
}

#[test]
fn a_first_spawn_in_the_tick_of_the_restore_replays() {
    let script = [
        (1, Act::Capture),
        (4, Act::Spawn(PATH)),
        (4, Act::Restore),
        (6, Act::Spawn(PATH)),
    ];
    scripted_spawns_replay("cp-same-tick", &script, 2);
}

#[test]
fn a_reload_before_a_restore_stays_in_force_and_replays() {
    let script = [
        (1, Act::Capture),
        (2, Act::Spawn(PATH)),
        (6, Act::Restore),
        (8, Act::Spawn(PATH)),
    ];
    let mut session = Session::new(root("cp-reload"), SCENE, &script);
    session.run_to(4);
    std::fs::write(session.root.join(PATH), V2).unwrap();
    session.command(Command::AssetReload(AssetReloadParams {
        path: Some(PATH.to_owned()),
    }));
    session.run_to(10);
    assert_eq!(session.outcomes(), vec![Ok(2), Ok(3)]);
    session.assert_replays_without(&[PATH]);
}

#[test]
fn an_edit_on_disk_reaches_a_spawn_after_a_restore_only_through_a_reload() {
    let script = [
        (1, Act::Capture),
        (2, Act::Spawn(PATH)),
        (4, Act::Restore),
        (6, Act::Spawn(PATH)),
        (8, Act::Spawn(PATH)),
    ];
    let mut session = Session::new(root("cp-edit"), SCENE, &script);
    session.run_to(3);
    std::fs::write(session.root.join(PATH), V2).unwrap();
    session.run_to(7);
    assert_eq!(session.outcomes(), vec![Ok(2), Ok(2)]);
    session.command(Command::AssetReload(AssetReloadParams {
        path: Some(PATH.to_owned()),
    }));
    session.run_to(9);
    assert_eq!(session.outcomes(), vec![Ok(2), Ok(2), Ok(3)]);
    session.assert_replays_without(&[PATH]);
}

const ROOM_KIT: &str =
    "format: 1\nkind: map-kit\nname: k\ntiles:\n  \".\":\n    - name: floor\n      shape: cube\n";
const ROOM_MAP: &str = "format: 1\nkind: map\nname: crypt\nkit: room.kit.yaml\ncell_size: 2.0\norigin:\n  - 0.0\n  - 0.0\nrows:\n  - \"..\"\n";

fn room_root(tag: &str, kit: &str) -> ScratchDir {
    let dir = root(tag);
    std::fs::write(dir.join("room.kit.yaml"), kit).unwrap();
    std::fs::write(dir.join("crypt.map.yaml"), ROOM_MAP).unwrap();
    dir
}

#[test]
fn a_room_spawn_around_a_checkpoint_restore_replays() {
    let script = [
        (2, Act::Room),
        (3, Act::Capture),
        (4, Act::Restore),
        (6, Act::Room),
    ];
    let mut session = Session::new(room_root("cp-room", ROOM_KIT), SCENE, &script);
    session.run_to(8);
    let outcomes = session.outcomes();
    assert!(
        outcomes[0].is_ok() && outcomes[0] == outcomes[1],
        "{outcomes:?}"
    );
    session.assert_replays_without(&["room.kit.yaml", "crypt.map.yaml"]);
}

/// A scene declaring the collider layer and surface named `name`.
fn declaring(name: &str) -> String {
    format!(
        "format: 1\nseed: 3\nphysics:\n  space: free\n  layers:\n    - name: {name}\n  surfaces:\n    - {name}\n\
         entities:\n  - name: gate-from-start\n    components:\n      Transform: {{}}\n"
    )
}

const LAYERED: &str = "format: 1\nkind: prefab\nname: layered\nentities:\n  - name: block\n    components:\n      Transform: {}\n      Collider:\n        shape:\n          box:\n            half_extents:\n              - 0.5\n              - 0.5\n              - 0.5\n        body: static\n        layer: stone\n";

/// Captures in a scene declaring `home`, switches to one declaring `away`, runs `act` there,
/// restores and runs it again.
fn across_physics(tag: &str, home: &str, away: &str, act: Act) -> Session {
    let kit = format!(
        "{ROOM_KIT}      collider:\n        box:\n          - 0.5\n          - 0.5\n          - 0.5\n        surface: stone\n"
    );
    let dir = room_root(tag, &kit);
    std::fs::write(dir.join("layered.prefab.yaml"), LAYERED).unwrap();
    std::fs::write(dir.join("next.yaml"), declaring(away)).unwrap();
    let script = [
        (1, Act::Capture),
        (2, Act::Switch),
        (4, act),
        (6, Act::Restore),
        (8, act),
    ];
    let mut session = Session::new(dir, &declaring(home), &script);
    session.run_to(10);
    session
}

#[test]
fn a_prefab_refused_by_another_scenes_physics_loads_after_restoring_out_of_it() {
    let session = across_physics(
        "cp-refused",
        "stone",
        "wood",
        Act::Spawn("layered.prefab.yaml"),
    );
    let outcomes = session.outcomes();
    assert!(outcomes[0].is_err() && outcomes[1] == Ok(1), "{outcomes:?}");
    session.assert_replays_without(&["layered.prefab.yaml", "next.yaml"]);
}

#[test]
fn a_room_compiled_under_another_scenes_physics_is_not_reused_after_a_restore() {
    let session = across_physics("cp-compiled", "wood", "stone", Act::Room);
    let outcomes = session.outcomes();
    assert!(outcomes[0].is_ok() && outcomes[1].is_err(), "{outcomes:?}");
    session.assert_replays_without(&["room.kit.yaml", "crypt.map.yaml", "next.yaml"]);
}

#[test]
fn a_failed_read_stays_failed_after_a_restore() {
    let script = [
        (1, Act::Capture),
        (2, Act::Spawn("late.prefab.yaml")),
        (4, Act::Restore),
        (6, Act::Spawn("late.prefab.yaml")),
    ];
    let mut session = Session::new(root("cp-failed"), SCENE, &script);
    session.run_to(5);
    std::fs::write(session.root.join("late.prefab.yaml"), V1).unwrap();
    session.run_to(8);
    assert_eq!(session.outcomes(), vec![unresolved(), unresolved()]);
    session.assert_replays_without(&["late.prefab.yaml"]);
}

#[test]
fn a_failed_nested_read_stays_failed_after_a_restore_across_physics() {
    let script = [
        (1, Act::Capture),
        (2, Act::Switch),
        (4, Act::Spawn("outer.prefab.yaml")),
        (6, Act::Restore),
        (8, Act::Spawn("outer.prefab.yaml")),
    ];
    let dir = root("cp-nested");
    std::fs::write(dir.join("outer.prefab.yaml"), OUTER).unwrap();
    std::fs::write(dir.join("next.yaml"), declaring("wood")).unwrap();
    let mut session = Session::new(dir, &declaring("stone"), &script);
    session.run_to(7);
    std::fs::write(session.root.join("inner.prefab.yaml"), INNER).unwrap();
    session.run_to(10);
    assert_eq!(session.outcomes(), vec![unresolved(), unresolved()]);
    session.assert_replays_without(&["inner.prefab.yaml", "outer.prefab.yaml", "next.yaml"]);
}

#[test]
fn a_restore_followed_by_a_scene_load_with_a_prefab_replays() {
    let script = [(2, Act::Spawn(PATH)), (4, Act::Capture), (6, Act::Restore)];
    let mut session = Session::new(nested_root("cp-load"), SCENE, &script);
    session.run_to(8);
    session.command(Command::SceneLoad(SceneLoadParams {
        path: "scene.yaml".to_owned(),
    }));
    session.run_to(3);
    assert_eq!(session.outcomes(), vec![Ok(2), Ok(2)]);
    session.assert_replays_without(&["outer.prefab.yaml", "inner.prefab.yaml"]);
}

/// A host's own spawn leaves its read in the library until the next tick, which the restore
/// forestalls.
#[test]
fn a_wire_restore_keeps_a_text_not_yet_recorded() {
    let script = [(5, Act::Spawn(PATH))];
    let mut session = Session::new(root("cp-wire"), SCENE, &script);
    session.run_to(2);
    let slot = || CheckpointNameParams {
        name: "a".to_owned(),
    };
    session.command(Command::CheckpointCapture(slot()));
    spawn_prefab(session.engine.world_mut(), PATH, None, None, false).unwrap();
    session.command(Command::CheckpointRestore(slot()));
    session.run_to(7);
    assert_eq!(session.outcomes(), vec![Ok(2)]);
    session.assert_replays_without(&[PATH]);
}

/// Spawns a user of the absent `inner.prefab.yaml`, restores, creates the file, spawns again, reloads
/// the file and spawns once more: only the last one succeeds.
fn recovers_through_a_reload(dir: ScratchDir, act: Act, gone: &[&str]) {
    let script = [
        (1, Act::Capture),
        (2, act),
        (4, Act::Restore),
        (6, act),
        (10, act),
    ];
    let mut session = Session::new(dir, SCENE, &script);
    session.run_to(5);
    std::fs::write(session.root.join("inner.prefab.yaml"), INNER).unwrap();
    session.run_to(8);
    assert_eq!(session.outcomes(), vec![unresolved(), unresolved()]);
    session.command(Command::AssetReload(AssetReloadParams {
        path: Some("inner.prefab.yaml".to_owned()),
    }));
    session.run_to(12);
    let outcomes = session.outcomes();
    assert!(outcomes[2].is_ok(), "{outcomes:?}");
    session.assert_replays_without(gone);
}

#[test]
fn a_prefab_missing_a_nested_file_recovers_through_its_reload() {
    let dir = root("nest-reload");
    std::fs::write(dir.join("outer.prefab.yaml"), OUTER).unwrap();
    recovers_through_a_reload(
        dir,
        Act::Spawn("outer.prefab.yaml"),
        &["outer.prefab.yaml", "inner.prefab.yaml"],
    );
}

#[test]
fn a_room_missing_a_nested_prefab_recovers_through_its_reload() {
    let dir = room_root("room-reload", ROOM_KIT);
    std::fs::write(
        dir.join("crypt.map.yaml"),
        format!("{ROOM_MAP}fragments:\n  - annex.yaml\n"),
    )
    .unwrap();
    std::fs::write(
        dir.join("annex.yaml"),
        "format: 1\nentities:\n  - name: annex\n    prefab: inner.prefab.yaml\n",
    )
    .unwrap();
    recovers_through_a_reload(
        dir,
        Act::Room,
        &[
            "crypt.map.yaml",
            "room.kit.yaml",
            "annex.yaml",
            "inner.prefab.yaml",
        ],
    );
}

/// A second user of a file whose read failed must not read it live: the replay holds no such read
/// for the first one's spawn.
#[test]
fn a_nested_file_that_failed_to_read_stays_unread_for_every_user() {
    let dir = root("nest-sticky");
    std::fs::write(dir.join("outer.prefab.yaml"), OUTER).unwrap();
    std::fs::write(dir.join("other.prefab.yaml"), OUTER).unwrap();
    let script = [
        (2, Act::Spawn("outer.prefab.yaml")),
        (6, Act::Spawn("other.prefab.yaml")),
        (8, Act::Spawn("inner.prefab.yaml")),
    ];
    let mut session = Session::new(dir, SCENE, &script);
    session.run_to(4);
    std::fs::write(session.root.join("inner.prefab.yaml"), INNER).unwrap();
    session.run_to(10);
    assert_eq!(session.outcomes(), vec![unresolved(); 3]);
    session.assert_replays_without(&[
        "outer.prefab.yaml",
        "other.prefab.yaml",
        "inner.prefab.yaml",
    ]);
}

const PLACED: &str = "\
format: 1
seed: 3
entities:
  - name: one
    prefab: crate.prefab.yaml
";

fn run_command(engine: &mut Engine, command: Command) {
    engine.execute(command).unwrap();
}

fn load_placed(engine: &mut Engine) {
    run_command(
        engine,
        Command::SceneLoad(SceneLoadParams {
            path: "placed.yaml".to_owned(),
        }),
    );
}

/// Records `session` over a paused engine, then replays the bytes and returns the replay's answer.
fn record_paused(tag: &str, session: impl FnOnce(&mut Engine)) -> Result<(), String> {
    let root = root(tag);
    std::fs::write(root.join("placed.yaml"), PLACED).unwrap();
    let sink = SharedSink::default();
    let mut engine = game(&root).build().unwrap();
    start(&mut engine);
    run_command(&mut engine, Command::SimPause);
    engine.set_recording(sink.clone()).unwrap();
    session(&mut engine);
    engine.stop_recording().map_err(|d| format!("{d:?}"))?;
    let replayed =
        replay_hashes_with(game(&root), &sink.bytes(), &*root).map_err(|d| format!("{d:?}"))?;
    if let Some((_, last)) = replayed.last() {
        let live = engine.world_hash().unwrap();
        if *last != live {
            return Err(format!("replay ends at {last:?}, live at {live:?}"));
        }
    }
    Ok(())
}

#[test]
fn two_loads_while_paused_then_a_step_replay() {
    record_paused("two-loads", |engine| {
        load_placed(engine);
        load_placed(engine);
        run_command(
            engine,
            Command::SimStep(SimStepParams {
                ticks: 1,
                hash: false,
            }),
        );
    })
    .unwrap();
}

#[test]
fn a_load_then_a_stop_without_a_tick_replays() {
    record_paused("load-stop", load_placed).unwrap();
}

#[test]
fn a_restore_a_save_and_a_load_then_a_stop_replay() {
    record_paused("restore-save-load", |engine| {
        load_placed(engine);
        run_command(
            engine,
            Command::SimStep(SimStepParams {
                ticks: 1,
                hash: false,
            }),
        );
        let snapshot = match engine.execute(Command::EngineSnapshot).unwrap().body {
            ResponseBody::Snapshot { snapshot } => snapshot,
            other => panic!("expected a snapshot, got {other:?}"),
        };
        run_command(
            engine,
            Command::EngineRestore(EngineRestoreParams { snapshot }),
        );
        run_command(
            engine,
            Command::SceneSave(ludion_protocol::command::SceneSaveParams {
                path: "saved.yaml".to_owned(),
                force: false,
            }),
        );
        run_command(
            engine,
            Command::SceneLoad(SceneLoadParams {
                path: "saved.yaml".to_owned(),
            }),
        );
    })
    .unwrap();
}

/// A free run whose last tick switched into the instance district: no tick follows to hand over
/// the texts the switch read before `then` runs and the recording stops.
fn record_up_to_a_switch(root: &Path, then: impl FnOnce(&mut Engine)) -> (Trace, Vec<u8>) {
    let sink = SharedSink::default();
    let mut engine = Engine::builder()
        .system("switch_at_two", switch_at_two)
        .project_root(root)
        .build()
        .unwrap();
    let mut trace = start(&mut engine);
    engine.set_recording(sink.clone()).unwrap();
    run_command(&mut engine, Command::SimResume);
    restamp(&mut engine, &mut trace);
    while engine.frame().as_u64() < 3 {
        assert!(engine.advance_live());
        trace.push((engine.frame(), engine.world_hash().unwrap()));
    }
    then(&mut engine);
    restamp(&mut engine, &mut trace);
    engine.stop_recording().unwrap();
    (trace, sink.bytes())
}

#[test]
fn a_stop_in_the_tick_of_a_switch_replays() {
    let root = nested_root("switch-stop");
    let (trace, bytes) = record_up_to_a_switch(&root, |_| {});

    for path in ["outer.prefab.yaml", "inner.prefab.yaml", "next.yaml"] {
        std::fs::remove_file(root.join(path)).unwrap();
    }
    let game = Engine::builder()
        .system("switch_at_two", switch_at_two)
        .project_root(&*root);
    assert_eq!(replay_hashes_with(game, &bytes, &root).unwrap(), trace);
}

/// The load replaces the switched world, so the hashes agree without the texts too: the stream
/// shows where they are filed.
#[test]
fn a_load_right_after_a_switch_files_its_reads_ahead_of_the_load() {
    let root = nested_root("switch-load");
    std::fs::write(root.join("plain.yaml"), SCENE).unwrap();
    let (trace, bytes) = record_up_to_a_switch(&root, |engine| {
        run_command(
            engine,
            Command::SceneLoad(SceneLoadParams {
                path: "plain.yaml".to_owned(),
            }),
        );
    });

    let records = stream(&bytes);
    assert!(
        matches!(records.as_slice(), [None, Some(_), Some(_), None]),
        "the switch, its two reads, then the load: {records:?}"
    );
    let game = Engine::builder()
        .system("switch_at_two", switch_at_two)
        .project_root(&*root);
    assert_eq!(replay_hashes_with(game, &bytes, &root).unwrap(), trace);
}

#[test]
fn a_text_alone_writes_no_closing_keyframe() {
    let root = root("text-alone");
    let sink = SharedSink::default();
    let mut engine = game(&root).build().unwrap();
    start(&mut engine);
    engine.set_recording(sink.clone()).unwrap();
    spawn_prefab(engine.world_mut(), PATH, None, None, false).unwrap();
    engine.stop_recording().unwrap();

    let records = ReplayReader::new(&sink.bytes()).unwrap().records().unwrap();
    assert!(
        matches!(
            records.as_slice(),
            [
                ReplayRecord::Keyframe { .. },
                ReplayRecord::PrefabText { .. }
            ]
        ),
        "{records:?}"
    );
}
