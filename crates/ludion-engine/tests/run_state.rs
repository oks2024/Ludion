//! The `run` object of `engine.describe`, and what a `scene.load` keeps of the host's pacing.

use std::sync::{Arc, Mutex};

use ludion_core::ids::EntityId;
use ludion_ecs::{SystemCtx, World};
use ludion_engine::{
    CheckpointConfig, Engine, EngineBuilder, Name, ReplayPlayback, ReplayPlaybackConfig,
    RunRecording, RunRecordingConfig, verify_replay_keyframes,
};
use ludion_protocol::command::{
    AssetReloadParams, CheckpointNameParams, ComponentSetParams, EngineRestoreParams,
    QueryEntitiesParams, SceneLoadParams, SimSetSpeedParams, SimStepParams,
};
use ludion_protocol::{Command, ResponseBody};
use ludion_sim::RunState;
use ludion_testkit::ScratchDir;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug)]
struct Fuse {
    armed: bool,
}

/// Panics while any fuse is armed.
fn burn(world: &mut World, _ctx: &SystemCtx) {
    let armed = world.query::<(&Fuse,)>().any(|(fuse,)| fuse.armed);
    assert!(!armed, "the fuse blew");
}

const LEVEL: &str = "\
format: 1
entities:
  - name: wire
    components:
      Fuse:
        armed: false
";

const VARIANT: &str = "\
format: 1
base: level.yaml
entities:
  - name: own
    components:
      Transform: {}
";

fn project(tag: &str) -> ScratchDir {
    let dir = ScratchDir::new(&format!("run-state-{tag}"));
    std::fs::write(dir.join("level.yaml"), LEVEL).unwrap();
    std::fs::write(dir.join("variant.yaml"), VARIANT).unwrap();
    std::fs::write(dir.join("broken.yaml"), "format: 1\nentities: [oops\n").unwrap();
    dir
}

fn builder(root: &ScratchDir) -> EngineBuilder {
    EngineBuilder::new()
        .project_root(root.path())
        .components(|registry| registry.register::<Fuse>("Fuse"))
        .system("burn", burn)
}

/// An engine that loaded `scene` from a root of its own.
fn over(tag: &str, scene: &str) -> (ScratchDir, Engine) {
    let root = project(tag);
    let mut engine = builder(&root).build().expect("the test engine builds");
    load(&mut engine, scene);
    (root, engine)
}

fn ok(engine: &mut Engine, command: Command) -> ResponseBody {
    engine.execute(command).expect("command succeeded").body
}

fn load(engine: &mut Engine, path: &str) {
    ok(engine, load_cmd(path));
}

fn load_cmd(path: &str) -> Command {
    Command::SceneLoad(SceneLoadParams { path: path.into() })
}

fn step(engine: &mut Engine, ticks: u64) -> Result<(), String> {
    engine
        .execute(Command::SimStep(SimStepParams { ticks, hash: false }))
        .map(|_| ())
        .map_err(|diagnostic| diagnostic.code.to_string())
}

fn speed(engine: &mut Engine, speed: f64) {
    ok(engine, Command::SimSetSpeed(SimSetSpeedParams { speed }));
}

fn entity(engine: &mut Engine, wanted: &str) -> EntityId {
    engine
        .world_mut()
        .query_ids::<(&Name,)>()
        .find(|(_, (name,))| name.0 == wanted)
        .map(|(id, _)| id)
        .expect("the entity exists")
}

fn set_fuse(engine: &mut Engine, armed: bool) {
    let wire = entity(engine, "wire");
    ok(
        engine,
        Command::ComponentSet(ComponentSetParams {
            entity: wire,
            component: "Fuse".into(),
            value: json!({ "armed": armed }),
        }),
    );
}

fn run(engine: &mut Engine) -> Value {
    match ok(engine, Command::EngineDescribe) {
        ResponseBody::EngineDescription { description } => description["run"].clone(),
        other => panic!("{other:?}"),
    }
}

fn edits(engine: &mut Engine) -> u64 {
    run(engine)["edits"].as_u64().expect("a count of edits")
}

fn step_into_panic(engine: &mut Engine) {
    set_fuse(engine, true);
    assert_eq!(step(engine, 1).unwrap_err(), "L4007");
}

/// Ticks freely into the panic.
fn run_into_panic(engine: &mut Engine) {
    set_fuse(engine, true);
    ok(engine, Command::SimResume);
    assert!(engine.advance_live());
    assert_eq!(engine.run_state(), RunState::Paused, "the panic pauses");
}

// --- the `run` object ---------------------------------------------------------------------------

#[test]
fn describe_names_the_state_and_the_speed() {
    let (_root, mut engine) = over("state", "level.yaml");
    let first = run(&mut engine);
    assert_eq!(first["state"], json!("running"), "{first}");
    assert_eq!(first["speed"], json!(1.0));
    assert_eq!(first["playback"], Value::Null);
    assert_eq!(first["panic"], Value::Null);

    ok(&mut engine, Command::SimPause);
    speed(&mut engine, 0.25);
    let paused = run(&mut engine);
    assert_eq!(paused["state"], json!("paused"));
    assert_eq!(paused["speed"], json!(0.25));
}

#[test]
fn a_panic_stays_in_describe_until_a_resume() {
    let (_root, mut engine) = over("panic-resume", "level.yaml");
    step_into_panic(&mut engine);
    assert_eq!(run(&mut engine)["panic"]["code"], json!("L4007"));
    assert_eq!(
        run(&mut engine)["panic"]["code"],
        json!("L4007"),
        "not taken"
    );
    ok(&mut engine, Command::SimPause);
    assert_eq!(run(&mut engine)["panic"]["code"], json!("L4007"));
    ok(&mut engine, Command::SimResume);
    assert_eq!(run(&mut engine)["panic"], Value::Null);
}

#[test]
fn a_load_and_a_restore_clear_the_panic() {
    let (_root, mut engine) = over("panic-clear", "level.yaml");
    let snapshot = match ok(&mut engine, Command::EngineSnapshot) {
        ResponseBody::Snapshot { snapshot } => snapshot,
        other => panic!("{other:?}"),
    };

    step_into_panic(&mut engine);
    assert_eq!(run(&mut engine)["panic"]["code"], json!("L4007"));
    load(&mut engine, "level.yaml");
    assert_eq!(run(&mut engine)["panic"], Value::Null);

    step_into_panic(&mut engine);
    ok(
        &mut engine,
        Command::EngineRestore(EngineRestoreParams { snapshot }),
    );
    assert_eq!(run(&mut engine)["panic"], Value::Null);
}

/// An engine with a checkpoint `a` of the loaded level, before any panic.
fn with_checkpoint(tag: &str) -> (ScratchDir, Engine) {
    let root = project(tag);
    let mut engine = builder(&root)
        .checkpoints(CheckpointConfig { max_slots: 2 })
        .build()
        .expect("the test engine builds");
    load(&mut engine, "level.yaml");
    ok(&mut engine, Command::CheckpointCapture(slot()));
    (root, engine)
}

fn slot() -> CheckpointNameParams {
    CheckpointNameParams { name: "a".into() }
}

#[test]
fn a_checkpoint_restore_clears_the_panic_and_stays_paused() {
    let (_root, mut engine) = with_checkpoint("checkpoint-free");
    run_into_panic(&mut engine);
    ok(&mut engine, Command::CheckpointRestore(slot()));
    assert_eq!(run(&mut engine)["panic"], Value::Null);
    assert_eq!(engine.run_state(), RunState::Paused);
    load(&mut engine, "level.yaml");
    assert_eq!(
        engine.run_state(),
        RunState::Running,
        "nobody asked for the pause"
    );
}

#[test]
fn a_checkpoint_restore_after_a_step_panic_leaves_the_clients_pause() {
    let (_root, mut engine) = with_checkpoint("checkpoint-step");
    ok(&mut engine, Command::SimPause);
    step_into_panic(&mut engine);
    ok(&mut engine, Command::CheckpointRestore(slot()));
    assert_eq!(run(&mut engine)["panic"], Value::Null);
    load(&mut engine, "level.yaml");
    assert_eq!(engine.run_state(), RunState::Paused);
}

#[test]
fn edits_counts_what_changes_the_world() {
    for scene in ["level.yaml", "variant.yaml"] {
        let (_root, mut engine) = over("edits", scene);
        let start = edits(&mut engine);
        set_fuse(&mut engine, false);
        assert_eq!(edits(&mut engine), start + 1, "{scene}: a set counts");

        ok(
            &mut engine,
            Command::QueryEntities(QueryEntitiesParams::default()),
        );
        ok(&mut engine, Command::SimPause);
        step(&mut engine, 2).unwrap();
        speed(&mut engine, 2.0);
        ok(&mut engine, Command::SimResume);
        let wire = entity(&mut engine, "wire");
        engine
            .execute(Command::ComponentSet(ComponentSetParams {
                entity: wire,
                component: "Nothing".into(),
                value: json!({}),
            }))
            .expect_err("an unknown component is refused");
        assert_eq!(
            edits(&mut engine),
            start + 1,
            "{scene}: nothing else counts"
        );

        load(&mut engine, scene);
        assert_eq!(edits(&mut engine), start + 2, "{scene}: a load counts");
    }
}

#[test]
fn a_playback_is_named_and_its_pause_is_the_state() {
    let root = project("playback");
    let mut engine = builder(&root)
        .run_recordings(RunRecordingConfig::default())
        .replay_playback(ReplayPlaybackConfig::default())
        .persist_profile()
        .build()
        .expect("the test engine builds");
    load(&mut engine, "level.yaml");
    let recording = |engine: &mut Engine| {
        engine
            .world_mut()
            .resource_mut::<RunRecording>()
            .unwrap()
            .start("run");
    };
    recording(&mut engine);
    for _ in 0..10 {
        engine.advance_live();
    }
    engine
        .world_mut()
        .resource_mut::<RunRecording>()
        .unwrap()
        .stop();
    engine.advance_live();
    engine
        .world_mut()
        .resource_mut::<ReplayPlayback>()
        .unwrap()
        .play("run", "level.yaml");
    engine.advance_live();
    engine.advance_live();

    let playing = run(&mut engine);
    assert_eq!(
        playing["playback"],
        json!({ "name": "run", "paused": false })
    );
    assert_eq!(playing["state"], json!("running"), "{playing}");

    engine.pause_playback();
    let held = run(&mut engine);
    assert_eq!(held["playback"], json!({ "name": "run", "paused": true }));
    assert_eq!(held["state"], json!("paused"));
}

// --- a step answers for its own ticks -----------------------------------------------------------

#[test]
fn a_step_does_not_answer_with_the_panic_of_an_earlier_tick() {
    let (_root, mut engine) = over("step-after-panic", "level.yaml");
    run_into_panic(&mut engine);
    set_fuse(&mut engine, false);
    step(&mut engine, 1).expect("the step's own tick runs clean");
    assert_eq!(run(&mut engine)["panic"]["code"], json!("L4007"));
}

#[test]
fn a_step_that_panics_again_answers_with_its_own_tick() {
    let (_root, mut engine) = over("step-panics-again", "level.yaml");
    run_into_panic(&mut engine);
    let frame = engine.frame().as_u64();
    let found = engine
        .execute(Command::SimStep(SimStepParams {
            ticks: 1,
            hash: false,
        }))
        .expect_err("the fuse is still armed");
    assert_eq!(found.code.to_string(), "L4007");
    assert!(
        found.message.contains(&format!("on frame {frame}:")),
        "{found}"
    );
}

// --- a load keeps the pause and the speed -------------------------------------------------------

#[test]
fn a_load_keeps_a_pause_and_the_speed() {
    let (_root, mut engine) = over("keep-paused", "level.yaml");
    step(&mut engine, 3).unwrap();
    speed(&mut engine, 0.25);
    load(&mut engine, "level.yaml");
    assert_eq!(engine.run_state(), RunState::Paused);
    assert_eq!(engine.speed().factor(), 0.25);
    assert_eq!(engine.frame().as_u64(), 0);
    assert!(!engine.advance_live(), "nothing ticks");
}

#[test]
fn a_load_keeps_a_running_engine_running_at_its_speed() {
    let (_root, mut engine) = over("keep-running", "level.yaml");
    speed(&mut engine, 2.0);
    load(&mut engine, "level.yaml");
    assert_eq!(engine.run_state(), RunState::Running);
    assert_eq!(engine.speed().factor(), 2.0);
}

#[test]
fn a_refused_load_changes_nothing() {
    let (_root, mut engine) = over("refused", "level.yaml");
    speed(&mut engine, 0.25);
    run_into_panic(&mut engine);
    for path in ["missing.yaml", "broken.yaml"] {
        engine.execute(load_cmd(path)).expect_err(path);
        assert_eq!(engine.run_state(), RunState::Paused, "{path}");
        assert_eq!(engine.speed().factor(), 0.25, "{path}");
        assert_eq!(run(&mut engine)["panic"]["code"], json!("L4007"), "{path}");
    }
    load(&mut engine, "level.yaml");
    assert_eq!(engine.run_state(), RunState::Running);
}

#[test]
fn a_load_ends_the_pause_of_a_panic_on_a_free_running_tick() {
    let (_root, mut engine) = over("panic-free", "level.yaml");
    speed(&mut engine, 2.0);
    run_into_panic(&mut engine);
    load(&mut engine, "level.yaml");
    assert_eq!(engine.run_state(), RunState::Running);
    assert_eq!(engine.speed().factor(), 2.0);
}

#[test]
fn a_load_keeps_a_pause_asked_for_after_a_panic() {
    let (_root, mut engine) = over("panic-pause", "level.yaml");
    run_into_panic(&mut engine);
    ok(&mut engine, Command::SimPause);
    load(&mut engine, "level.yaml");
    assert_eq!(engine.run_state(), RunState::Paused);
}

#[test]
fn a_load_keeps_the_pause_when_a_step_panicked() {
    let (_root, mut engine) = over("panic-step", "level.yaml");
    ok(&mut engine, Command::SimPause);
    step_into_panic(&mut engine);
    load(&mut engine, "level.yaml");
    assert_eq!(engine.run_state(), RunState::Paused);
}

#[test]
fn a_reload_of_a_base_file_keeps_the_pause() {
    let (_root, mut engine) = over("base-reload", "variant.yaml");
    ok(&mut engine, Command::SimPause);
    speed(&mut engine, 0.25);
    ok(
        &mut engine,
        Command::AssetReload(AssetReloadParams {
            path: Some("level.yaml".into()),
        }),
    );
    assert_eq!(engine.run_state(), RunState::Paused);
    assert_eq!(engine.speed().factor(), 0.25);
}

#[derive(Clone, Default)]
struct Sink(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Sink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_recording_with_a_load_while_paused_verifies_clean() {
    let (root, mut engine) = over("recorded", "level.yaml");
    let sink = Sink::default();
    engine.set_recording(sink.clone()).expect("recording arms");
    step(&mut engine, 3).unwrap();
    load(&mut engine, "level.yaml");
    assert_eq!(engine.run_state(), RunState::Paused);
    step(&mut engine, 2).unwrap();
    ok(&mut engine, Command::SimResume);
    for _ in 0..3 {
        assert!(engine.advance_live());
    }
    engine.stop_recording().expect("the recording closes");
    let bytes = sink.0.lock().unwrap().clone();

    let report =
        verify_replay_keyframes(builder(&root), &bytes, root.path()).expect("the replay drives");
    assert!(report.is_clean(), "{report}");
}
