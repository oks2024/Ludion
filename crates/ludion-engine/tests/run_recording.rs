//! In-game run recording: `EngineBuilder::run_recordings` installs a `RunRecording` resource; a
//! persisting host restarts the run at the next free-running boundary and records it to an ordinary
//! `.lrp` that replays to the live trace.

use ludion_core::rng::DeterministicRng;
use ludion_core::time::FrameIndex;
use ludion_ecs::{SystemCtx, World};
use ludion_engine::{
    CheckpointConfig, Checkpoints, Engine, EngineBuilder, Profile, ReplayPlayback,
    ReplayPlaybackConfig, ResumeOutcome, RunRecording, RunRecordingConfig, RunRecordingRequest,
    RunSave, replay_hashes_with,
};
use ludion_engine::{SceneSwitch, Transform};
use ludion_protocol::command::{
    InputInjectParams, SceneLoadParams, SceneSaveParams, SequencePlayParams, SequenceSeekParams,
};
use ludion_protocol::replay::{ReplayReader, ReplayRecord};
use ludion_protocol::{Command, ResponseBody};
use ludion_sim::{InputState, Key, WorldHash};
use ludion_testkit::ScratchDir;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

type Trace = Vec<(FrameIndex, WorldHash)>;

/// A component whose value depends on the RNG and on input, so a wrong restart diverges.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
struct Tally {
    sum: u64,
    edges: u32,
    held: u32,
}

const HUB: &str = "format: 1\nname: hub\nseed: 5\nentities:\n  - name: t\n    components:\n      Tally:\n        sum: 0\n        edges: 0\n        held: 0\n";

fn fresh_dir(name: &str) -> ScratchDir {
    ScratchDir::new(&format!("runrec-{name}"))
}

fn tally(world: &mut World, _ctx: &SystemCtx) {
    let roll = world
        .resource_mut::<DeterministicRng>()
        .map(DeterministicRng::next_u32)
        .unwrap_or(0);
    let (held, edge) = {
        let input = world.resource::<InputState>().unwrap();
        (input.is_held(Key::W), input.was_pressed(Key::W))
    };
    for (t,) in world.query::<(&mut Tally,)>() {
        t.sum = t.sum.wrapping_add(u64::from(roll));
        t.edges += u32::from(edge);
        t.held += u32::from(held);
    }
}

fn config(keyframe_every: u64) -> RunRecordingConfig {
    RunRecordingConfig {
        dir: "save/replays".to_string(),
        keyframe_every,
    }
}

fn game(dir: &Path, persist: bool, keyframe_every: u64) -> EngineBuilder {
    let mut builder = Engine::builder()
        .project_root(dir)
        .run_recordings(config(keyframe_every))
        .components(|registry| {
            registry.register::<Tally>("Tally")?;
            Ok(())
        })
        .system("tally", tally);
    if persist {
        builder = builder.persist_profile();
    }
    builder
}

fn boot(builder: EngineBuilder) -> Engine {
    let mut engine = builder.build().expect("boots");
    engine.load_inline_scene(HUB).unwrap();
    engine
}

fn press(engine: &mut Engine, kind: &str) {
    engine
        .execute(Command::InputInject(InputInjectParams {
            frame: None,
            event: json!({ "kind": kind, "key": "W" }),
        }))
        .unwrap();
}

fn recording(engine: &mut Engine) -> &mut RunRecording {
    engine.world_mut().resource_mut::<RunRecording>().unwrap()
}

fn start(engine: &mut Engine, name: &str) {
    recording(engine).start(name);
}

fn sample(engine: &mut Engine) -> (FrameIndex, WorldHash) {
    (engine.frame(), engine.world_hash().unwrap())
}

fn error_code(engine: &Engine) -> Option<String> {
    engine
        .run_recording_error()
        .map(|d| d.code.as_str().to_string())
}

fn replays_dir(dir: &Path) -> PathBuf {
    dir.join("save/replays")
}

fn leftovers(dir: &Path) -> Vec<String> {
    std::fs::read_dir(replays_dir(dir))
        .map(|entries| {
            entries
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .filter(|name| !name.ends_with(".lrp"))
                .collect()
        })
        .unwrap_or_default()
}

#[derive(Clone, Default)]
struct SharedSink(Arc<Mutex<Vec<u8>>>);

impl Write for SharedSink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_run_started_mid_session_replays_to_its_live_trace() {
    let dir = fresh_dir("acceptance");
    let mut engine = boot(game(&dir, true, 3600));
    press(&mut engine, "key_down");
    let mut earlier = Vec::new();
    for _ in 0..7 {
        engine.advance_live();
        earlier.push(sample(&mut engine));
    }
    assert_eq!(engine.frame().as_u64(), 7);

    start(&mut engine, "first");
    engine.advance_live();
    assert_eq!(engine.frame(), FrameIndex::ZERO, "the run restarted at 0");
    assert_eq!(
        engine.world().resource::<RunRecording>().unwrap().active(),
        Some("first")
    );
    let mut live: Trace = vec![sample(&mut engine)];
    for tick in 1..=20u64 {
        match tick {
            4 => press(&mut engine, "key_down"),
            12 => press(&mut engine, "key_up"),
            _ => {}
        }
        engine.advance_live();
        live.push(sample(&mut engine));
    }
    recording(&mut engine).stop();
    engine.advance_live();
    live.push(sample(&mut engine));

    let path = engine.run_recording_path("first");
    assert!(path.is_file(), "{path:?}");
    assert!(leftovers(&dir).is_empty(), "{:?}", leftovers(&dir));
    assert_eq!(error_code(&engine), None);
    let recording = engine.world().resource::<RunRecording>().unwrap();
    assert_eq!(
        (recording.active(), recording.last_finished()),
        (None, Some("first"))
    );

    let bytes = std::fs::read(&path).unwrap();
    let replayed = replay_hashes_with(game(&dir, false, 3600), &bytes, &dir).unwrap();
    assert_eq!(replayed, live);
    assert_ne!(
        live[3].1, earlier[2].1,
        "the run differs from the session at the same frame: the reset mattered"
    );
}

#[test]
fn keyframe_every_sets_the_interval_and_the_ends_stay() {
    let dir = fresh_dir("keyframes");
    let mut engine = boot(game(&dir, true, 4));
    start(&mut engine, "k");
    engine.advance_live();
    for _ in 0..9 {
        engine.advance_live();
    }
    recording(&mut engine).stop();
    engine.advance_live();
    assert_eq!(engine.frame().as_u64(), 10);

    let bytes = std::fs::read(engine.run_recording_path("k")).unwrap();
    let frames: Vec<u64> = ReplayReader::new(&bytes)
        .unwrap()
        .records()
        .unwrap()
        .into_iter()
        .filter_map(|record| match record {
            ReplayRecord::Keyframe { frame, .. } => Some(frame.as_u64()),
            _ => None,
        })
        .collect();
    assert_eq!(frames, vec![0, 4, 8, 10]);
}

#[test]
fn without_persistence_a_request_is_only_logged() {
    let dir = fresh_dir("no-persist");
    let mut engine = boot(game(&dir, false, 3600));
    for _ in 0..3 {
        engine.advance_live();
    }
    start(&mut engine, "x");
    engine.advance_live();
    assert_eq!(engine.frame().as_u64(), 4, "no reset");
    recording(&mut engine).stop();
    engine.advance_live();
    assert_eq!(engine.frame().as_u64(), 5);

    let log = engine.run_recording_log().unwrap();
    let requests: Vec<_> = log
        .iter()
        .map(|e| (e.frame.as_u64(), e.request.clone()))
        .collect();
    assert_eq!(
        requests,
        vec![
            (3, RunRecordingRequest::Start("x".to_string())),
            (4, RunRecordingRequest::Stop)
        ]
    );
    assert!(!dir.join("save").exists(), "no IO without persistence");
    assert!(!engine.is_recording());
}

#[test]
fn a_session_recording_refuses_a_run_start() {
    let dir = fresh_dir("session");
    let sink = SharedSink::default();
    let mut engine = boot(game(&dir, true, 3600));
    engine.set_recording(sink.clone()).unwrap();
    let mut live: Trace = vec![sample(&mut engine)];
    for _ in 0..3 {
        engine.advance_live();
        live.push(sample(&mut engine));
    }
    start(&mut engine, "nope");
    engine.advance_live();
    live.push(sample(&mut engine));
    assert_eq!(engine.frame().as_u64(), 4, "no reset");
    assert_eq!(error_code(&engine).as_deref(), Some("L1402"));
    assert!(engine.is_recording());
    assert!(!replays_dir(&dir).exists());
    for _ in 0..2 {
        engine.advance_live();
        live.push(sample(&mut engine));
    }
    engine.stop_recording().unwrap();

    let bytes = sink.0.lock().unwrap().clone();
    let replayed = replay_hashes_with(game(&dir, false, 3600), &bytes, &dir).unwrap();
    assert_eq!(replayed, live);
}

#[test]
fn a_bad_name_is_refused_without_a_reset() {
    let dir = fresh_dir("bad-name");
    let mut engine = boot(game(&dir, true, 3600));
    for _ in 0..3 {
        engine.advance_live();
    }
    start(&mut engine, "a/b");
    engine.advance_live();
    assert_eq!(engine.frame().as_u64(), 4);
    assert_eq!(error_code(&engine).as_deref(), Some("L1402"));
    assert!(
        engine
            .world()
            .resource::<RunRecording>()
            .unwrap()
            .active()
            .is_none()
    );
    assert!(!replays_dir(&dir).exists());
}

#[test]
fn starting_while_active_finishes_the_previous_run() {
    let dir = fresh_dir("restart");
    let mut engine = boot(game(&dir, true, 3600));
    start(&mut engine, "one");
    engine.advance_live();
    for _ in 0..3 {
        engine.advance_live();
    }
    start(&mut engine, "two");
    engine.advance_live();
    assert_eq!(engine.frame(), FrameIndex::ZERO);
    assert!(engine.run_recording_path("one").is_file());
    let recording = engine.world().resource::<RunRecording>().unwrap();
    assert_eq!(
        (recording.active(), recording.last_finished()),
        (Some("two"), Some("one"))
    );
    engine.advance_live();
    recording_stop_and_tick(&mut engine);
    assert!(engine.run_recording_path("two").is_file());
    assert_eq!(error_code(&engine), None);
}

#[test]
fn a_link_at_a_temp_name_is_replaced_not_written_through() {
    let dir = fresh_dir("temp-link");
    let outside = dir.join("outside.txt");
    std::fs::write(&outside, "keep").unwrap();
    let mut engine = boot(game(&dir, true, 3600));
    let path = engine.run_recording_path("linked");
    std::fs::create_dir_all(replays_dir(&dir)).unwrap();
    // The names are numbered per process, so a range ahead of the next one covers the run's.
    let probe = ludion_core::atomic::temp_sibling(&path);
    let probe = probe.file_name().unwrap().to_str().unwrap();
    let stem = probe.strip_suffix(".tmp").unwrap();
    let (stem, next) = stem.rsplit_once('.').unwrap();
    let next: u64 = next.parse().unwrap();
    for n in next + 1..next + 257 {
        let link = replays_dir(&dir).join(format!("{stem}.{n}.tmp"));
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, link).unwrap();
        #[cfg(windows)]
        if let Err(error) = std::os::windows::fs::symlink_file(&outside, link) {
            eprintln!("skipped: this system makes no file link ({error})");
            return;
        }
    }

    start(&mut engine, "linked");
    engine.advance_live();
    recording_stop_and_tick(&mut engine);

    assert_eq!(error_code(&engine), None);
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "keep");
    assert!(std::fs::symlink_metadata(&path).unwrap().is_file());
}

fn recording_stop_and_tick(engine: &mut Engine) {
    recording(engine).stop();
    engine.advance_live();
}

#[test]
fn a_zero_interval_is_refused_at_build() {
    let error = game(&fresh_dir("zero"), false, 0)
        .build()
        .err()
        .expect("refused");
    assert_eq!(error.code.as_str(), "L1403");
}

#[derive(Serialize, Deserialize, JsonSchema, Default, Clone, Debug, PartialEq)]
struct Save {
    runs: u32,
    pending_run: u32,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Default)]
struct Probe {
    pending: u32,
}

fn project_pending(world: &mut World, _ctx: &SystemCtx) {
    let pending = world
        .resource::<Profile<Save>>()
        .map_or(0, |p| p.get().pending_run);
    for (probe,) in world.query::<(&mut Probe,)>() {
        probe.pending = pending;
    }
}

const PROBE_HUB: &str = "format: 1\nname: probe\nentities:\n  - name: p\n    components:\n      Probe:\n        pending: 0\n";

fn probe_game(dir: &Path, persist: bool) -> EngineBuilder {
    let mut builder = Engine::builder()
        .project_root(dir)
        .profile::<Save>()
        .run_recordings(config(3600))
        .components(|registry| registry.register::<Probe>("Probe"))
        .system("project_pending", project_pending);
    if persist {
        builder = builder.persist_profile();
    }
    builder
}

#[test]
fn the_run_starts_from_the_live_profile_with_unsaved_writes() {
    let dir = fresh_dir("profile");
    std::fs::create_dir_all(dir.join("save")).unwrap();
    std::fs::write(
        dir.join("save/profile.yaml"),
        "format: 1\nkind: profile\nruns: 1\npending_run: 7\n",
    )
    .unwrap();
    let mut engine = probe_game(&dir, true).build().unwrap();
    engine.load_inline_scene(PROBE_HUB).unwrap();
    engine.advance_live();
    // Unsaved: nothing calls `save()`.
    engine
        .world_mut()
        .resource_mut::<Profile<Save>>()
        .unwrap()
        .get_mut()
        .pending_run = 42;

    start(&mut engine, "p");
    engine.advance_live();
    assert_eq!(engine.frame(), FrameIndex::ZERO);
    assert_eq!(
        engine
            .world()
            .resource::<Profile<Save>>()
            .unwrap()
            .get()
            .pending_run,
        42
    );
    let mut live: Trace = vec![sample(&mut engine)];
    for _ in 0..3 {
        engine.advance_live();
        live.push(sample(&mut engine));
    }
    recording_stop_and_tick(&mut engine);
    live.push(sample(&mut engine));

    let bytes = std::fs::read(engine.run_recording_path("p")).unwrap();
    let header = ReplayReader::new(&bytes)
        .unwrap()
        .header()
        .profile
        .clone()
        .unwrap();
    assert!(header.contains("pending_run: 42"), "{header}");
    let replayed = replay_hashes_with(probe_game(&dir, false), &bytes, &dir).unwrap();
    assert_eq!(replayed, live);
}

fn run_save(engine: &mut Engine) -> &mut RunSave {
    engine.world_mut().resource_mut::<RunSave>().unwrap()
}

#[test]
fn a_suspend_finalizes_the_open_run_recording() {
    let dir = fresh_dir("suspend-finalizes");
    let mut engine = boot(game(&dir, true, 3600).run_save());
    press(&mut engine, "key_down");
    for _ in 0..3 {
        engine.advance_live();
    }
    start(&mut engine, "cut");
    engine.advance_live();
    let mut live: Trace = vec![sample(&mut engine)];
    for _ in 0..4 {
        engine.advance_live();
        live.push(sample(&mut engine));
    }
    run_save(&mut engine).suspend();
    engine.advance_live();
    live.push(sample(&mut engine));

    assert!(dir.join("save/suspend.json").is_file());
    let path = engine.run_recording_path("cut");
    assert!(path.is_file(), "{path:?}");
    assert!(leftovers(&dir).is_empty(), "{:?}", leftovers(&dir));
    let resource = engine.world().resource::<RunRecording>().unwrap();
    assert_eq!(
        (resource.active(), resource.last_finished()),
        (None, Some("cut"))
    );
    assert_eq!(error_code(&engine), None);

    let bytes = std::fs::read(&path).unwrap();
    let replayed = replay_hashes_with(game(&dir, false, 3600), &bytes, &dir).unwrap();
    assert_eq!(replayed, live);
    engine.advance_live();
    assert_eq!(
        std::fs::read(&path).unwrap(),
        bytes,
        "later ticks do not extend it"
    );
}

#[test]
fn a_resume_while_recording_is_refused_and_keeps_the_save() {
    let dir = fresh_dir("resume-refused");
    let mut engine = boot(game(&dir, true, 3600).run_save());
    engine.advance_live();
    run_save(&mut engine).suspend();
    engine.advance_live();
    let save = dir.join("save/suspend.json");
    let before = std::fs::read(&save).unwrap();

    start(&mut engine, "open");
    engine.advance_live();
    assert_eq!(
        engine.world().resource::<RunRecording>().unwrap().active(),
        Some("open")
    );
    run_save(&mut engine).resume();
    engine.advance_live();

    let resource = engine.world().resource::<RunSave>().unwrap();
    assert!(matches!(
        resource.last_resume(),
        Some(ResumeOutcome::Refused {
            kind: ludion_engine::RefusalKind::Recording,
            ..
        })
    ));
    assert!(resource.pending().is_some(), "the suspended run is kept");
    assert_eq!(
        engine.run_save_error().unwrap().help.as_deref(),
        Some("the suspended run is kept; call `RunRecording::stop()`, then `resume()` again")
    );
    assert_eq!(std::fs::read(&save).unwrap(), before);
    let backups = std::fs::read_dir(dir.join("save"))
        .unwrap()
        .filter(|e| {
            let name = e.as_ref().unwrap().file_name();
            let name = name.to_string_lossy();
            name.contains(".bak") || name.ends_with(".resuming")
        })
        .count();
    assert_eq!(backups, 0);
    assert_eq!(
        engine.run_save_error().map(|d| d.code.as_str().to_string()),
        Some("L1401".to_string())
    );
    assert_eq!(
        engine.world().resource::<RunRecording>().unwrap().active(),
        Some("open"),
        "the recording stays open"
    );
}

#[test]
fn a_suspend_after_a_recording_refusal_backs_the_save_up() {
    let dir = fresh_dir("resume-refused-then-suspend");
    let mut first = boot(game(&dir, true, 3600).run_save());
    first.advance_live();
    run_save(&mut first).suspend();
    first.advance_live();
    drop(first);
    let save = dir.join("save/suspend.json");
    let before = std::fs::read(&save).unwrap();

    let mut engine = boot(game(&dir, true, 3600).run_save());
    start(&mut engine, "open");
    engine.advance_live();
    run_save(&mut engine).resume();
    engine.advance_live();
    run_save(&mut engine).suspend();
    engine.advance_live();

    let backups: Vec<PathBuf> = std::fs::read_dir(dir.join("save"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.to_string_lossy().contains(".bak."))
        .collect();
    assert_eq!(backups.len(), 1, "{backups:?}");
    assert_eq!(std::fs::read(&backups[0]).unwrap(), before);
}

/// A load after the recording takes the run, so nothing is left to keep.
#[test]
fn a_resume_after_the_recording_stops_leaves_no_backup() {
    let dir = fresh_dir("resume-refused-then-stopped");
    let mut engine = boot(game(&dir, true, 3600).run_save());
    engine.advance_live();
    run_save(&mut engine).suspend();
    engine.advance_live();
    start(&mut engine, "open");
    engine.advance_live();
    run_save(&mut engine).resume();
    engine.advance_live();
    recording(&mut engine).stop();
    engine.advance_live();
    run_save(&mut engine).resume();
    engine.advance_live();

    let resource = engine.world().resource::<RunSave>().unwrap();
    assert!(matches!(
        resource.last_resume(),
        Some(ResumeOutcome::Resumed { .. })
    ));
    let left = std::fs::read_dir(dir.join("save"))
        .unwrap()
        .filter(|entry| {
            let name = entry.as_ref().unwrap().file_name();
            name.to_string_lossy().contains(".bak")
        })
        .count();
    assert_eq!(left, 0);
}

const NEXT: &str = "format: 1\nname: next\nentities:\n  - name: gate\n    components:\n      Transform:\n        translation:\n          - 0.0\n          - 0.0\n          - 0.0\n      Tally:\n        sum: 0\n        edges: 0\n        held: 0\n";

fn switch_to_next(world: &mut World) {
    if let Some(switch) = world.resource_mut::<ludion_engine::SceneSwitch>() {
        switch.request("next.yaml".to_string(), "gate".to_string(), Vec::new());
    }
}

fn stop_and_switch(world: &mut World, ctx: &SystemCtx) {
    if ctx.frame.as_u64() == 4 {
        world.resource_mut::<RunRecording>().unwrap().stop();
        switch_to_next(world);
    }
}

fn suspend_and_switch(world: &mut World, ctx: &SystemCtx) {
    if ctx.frame.as_u64() == 4 {
        world.resource_mut::<RunSave>().unwrap().suspend();
        switch_to_next(world);
    }
}

#[test]
fn a_stop_in_a_switch_tick_still_publishes_the_file() {
    let dir = fresh_dir("stop-switch");
    std::fs::write(dir.join("next.yaml"), NEXT).unwrap();
    let mut engine = boot(game(&dir, true, 3600).system("stop_and_switch", stop_and_switch));
    start(&mut engine, "cut");
    engine.advance_live();
    let mut live: Trace = vec![sample(&mut engine)];
    for _ in 0..4 {
        engine.advance_live();
        live.push(sample(&mut engine));
    }
    engine.advance_live();
    live.push(sample(&mut engine));

    assert!(engine.last_transition_error().is_none());
    let path = engine.run_recording_path("cut");
    assert!(path.is_file(), "{path:?}");
    let resource = engine.world().resource::<RunRecording>().unwrap();
    assert_eq!(
        (resource.active(), resource.last_finished()),
        (None, Some("cut"))
    );
    assert_eq!(error_code(&engine), None);
    let bytes = std::fs::read(&path).unwrap();
    let replayer = game(&dir, false, 3600).system("stop_and_switch", stop_and_switch);
    let replayed = replay_hashes_with(replayer, &bytes, &dir).unwrap();
    assert_eq!(replayed, live);
}

#[test]
fn a_suspend_in_a_switch_tick_finalizes_and_a_later_resume_is_not_refused() {
    let dir = fresh_dir("suspend-switch");
    std::fs::write(dir.join("next.yaml"), NEXT).unwrap();
    let mut engine = boot(
        game(&dir, true, 3600)
            .run_save()
            .system("suspend_and_switch", suspend_and_switch),
    );
    start(&mut engine, "cut");
    engine.advance_live();
    for _ in 0..5 {
        engine.advance_live();
    }

    assert!(engine.last_transition_error().is_none());
    assert!(engine.run_recording_path("cut").is_file());
    let resource = engine.world().resource::<RunRecording>().unwrap();
    assert_eq!(
        (resource.active(), resource.last_finished()),
        (None, Some("cut"))
    );

    run_save(&mut engine).resume();
    engine.advance_live();
    assert!(
        matches!(
            engine.world().resource::<RunSave>().unwrap().last_resume(),
            Some(ResumeOutcome::Resumed { .. })
        ),
        "{:?}",
        engine.run_save_error()
    );
}

fn step(engine: &mut Engine, ticks: u64) {
    engine
        .execute(Command::SimStep(ludion_protocol::command::SimStepParams {
            ticks,
            hash: false,
        }))
        .unwrap();
}

#[test]
fn a_suspend_in_a_lockstep_step_finalizes_the_open_run_recording() {
    let dir = fresh_dir("suspend-lockstep");
    let mut engine = boot(game(&dir, true, 3600).run_save());
    start(&mut engine, "cut");
    engine.advance_live();
    let mut live: Trace = vec![sample(&mut engine)];
    for _ in 0..3 {
        engine.advance_live();
        live.push(sample(&mut engine));
    }
    engine.execute(Command::SimPause).unwrap();
    step(&mut engine, 1);
    live.push(sample(&mut engine));
    run_save(&mut engine).suspend();
    step(&mut engine, 1);
    live.push(sample(&mut engine));

    let path = engine.run_recording_path("cut");
    assert!(path.is_file(), "{path:?}");
    assert!(leftovers(&dir).is_empty(), "{:?}", leftovers(&dir));
    let resource = engine.world().resource::<RunRecording>().unwrap();
    assert_eq!(
        (resource.active(), resource.last_finished()),
        (None, Some("cut"))
    );
    assert_eq!(error_code(&engine), None);
    let bytes = std::fs::read(&path).unwrap();
    let replayed = replay_hashes_with(game(&dir, false, 3600), &bytes, &dir).unwrap();
    assert_eq!(replayed.last(), live.last());

    step(&mut engine, 2);
    assert_eq!(
        std::fs::read(&path).unwrap(),
        bytes,
        "later ticks do not extend it"
    );
}

fn leveled(dir: &Path, persist: bool) -> EngineBuilder {
    game(dir, persist, 3600)
        .checkpoints(CheckpointConfig { max_slots: 2 })
        .replay_playback(ReplayPlaybackConfig::default())
        .run_save()
        .system("capture", capture_at_four)
}

fn capture_at_four(world: &mut World, ctx: &SystemCtx) {
    if ctx.frame.as_u64() == 4 {
        world.resource_mut::<Checkpoints>().unwrap().capture("a");
    }
}

fn load_level(engine: &mut Engine) {
    engine
        .execute(Command::SceneLoad(SceneLoadParams {
            path: "level.yaml".into(),
        }))
        .unwrap();
}

/// Starts a run, captures a checkpoint in it and stops; the run's live trace.
fn record_capture(engine: &mut Engine) -> Trace {
    start(engine, "run");
    engine.advance_live();
    let mut live = vec![sample(engine)];
    for _ in 0..10 {
        engine.advance_live();
        live.push(sample(engine));
    }
    recording(engine).stop();
    engine.advance_live();
    live.push(sample(engine));
    live
}

#[test]
fn a_run_recorded_in_a_level_file_replays_and_plays_back_its_capture() {
    let dir = fresh_dir("level-capture");
    std::fs::write(dir.join("level.yaml"), HUB).unwrap();
    let mut engine = boot(leveled(&dir, true));
    load_level(&mut engine);
    let live = record_capture(&mut engine);
    let bytes = std::fs::read(engine.run_recording_path("run")).unwrap();
    let replayed = replay_hashes_with(leveled(&dir, false), &bytes, &dir).unwrap();
    assert_eq!(replayed, live);

    let mut engine = boot(leveled(&dir, true));
    engine
        .world_mut()
        .resource_mut::<ReplayPlayback>()
        .unwrap()
        .play("run", "level.yaml");
    engine.advance_live();
    assert_eq!(engine.playing(), Some("run"));
    let mut played = vec![sample(&mut engine)];
    while engine.advance_live() {
        played.push(sample(&mut engine));
    }
    assert_eq!(played, replayed);
}

#[test]
fn a_resumed_run_that_records_and_captures_replays_to_its_trace() {
    let dir = fresh_dir("resumed-capture");
    std::fs::write(dir.join("level.yaml"), HUB).unwrap();
    let mut engine = boot(leveled(&dir, true));
    load_level(&mut engine);
    engine
        .world_mut()
        .resource_mut::<RunSave>()
        .unwrap()
        .suspend();
    engine.advance_live();
    drop(engine);

    let mut engine = boot(leveled(&dir, true));
    engine
        .world_mut()
        .resource_mut::<RunSave>()
        .unwrap()
        .resume();
    engine.advance_live();
    assert!(engine.run_save_error().is_none());
    let live = record_capture(&mut engine);
    let bytes = std::fs::read(engine.run_recording_path("run")).unwrap();
    let replayed = replay_hashes_with(leveled(&dir, false), &bytes, &dir).unwrap();
    assert_eq!(replayed, live);
}

// A restart after a load rebuilds the level as its file is now; a recording carries what it reads.

const UPDATED: &str = "format: 1\nname: hub\nseed: 5\nentities:\n  - name: t\n    components:\n      Tally:\n        sum: 0\n        edges: 0\n        held: 0\n  - name: u\n    components:\n      Transform: {}\n";

fn restart_at_six(world: &mut World, ctx: &SystemCtx) {
    if ctx.frame.as_u64() == 6 {
        world
            .resource_mut::<SceneSwitch>()
            .unwrap()
            .restart(Vec::new());
    }
}

fn restarting(dir: &Path, persist: bool) -> EngineBuilder {
    leveled(dir, persist).system("restart", restart_at_six)
}

/// Suspends the level `level.yaml`, updates its file, then resumes it in an engine of `builder`.
fn resumed_before_an_update(dir: &Path, builder: impl Fn(&Path) -> EngineBuilder) -> Engine {
    std::fs::write(dir.join("level.yaml"), HUB).unwrap();
    let mut engine = boot(builder(dir));
    load_level(&mut engine);
    engine
        .world_mut()
        .resource_mut::<RunSave>()
        .unwrap()
        .suspend();
    engine.advance_live();
    drop(engine);
    std::fs::write(dir.join("level.yaml"), UPDATED).unwrap();
    let mut engine = boot(builder(dir));
    engine
        .world_mut()
        .resource_mut::<RunSave>()
        .unwrap()
        .resume();
    engine.advance_live();
    assert!(engine.run_save_error().is_none());
    assert_eq!(engine.world().entities().count(), 1);
    engine
}

fn restarted_count(engine: &mut Engine) -> usize {
    engine
        .world_mut()
        .resource_mut::<SceneSwitch>()
        .unwrap()
        .restart(Vec::new());
    engine.advance_live();
    engine.world().entities().count()
}

#[test]
fn a_recording_started_after_a_resume_carries_the_level_as_its_file_is_now() {
    let dir = fresh_dir("restart-recorded");
    let mut engine = resumed_before_an_update(&dir, |dir| restarting(dir, true));
    let live = record_capture(&mut engine);
    let bytes = std::fs::read(engine.run_recording_path("run")).unwrap();
    let reader = ReplayReader::new(&bytes).unwrap();
    let ludion_protocol::replay::SceneRef::Inline { document } = &reader.header().scene else {
        panic!("inline");
    };
    assert!(document.contains("name: u"), "{document}");
    let replayed = replay_hashes_with(restarting(&dir, false), &bytes, &dir).unwrap();
    assert_eq!(replayed, live);
}

#[test]
fn a_restart_under_a_recording_keeps_the_text_the_recording_started_from() {
    let dir = fresh_dir("restart-while-recording");
    let mut engine = resumed_before_an_update(&dir, |dir| restarting(dir, true));
    start(&mut engine, "run");
    engine.advance_live();
    std::fs::write(dir.join("level.yaml"), HUB).unwrap();
    assert_eq!(restarted_count(&mut engine), 2);
}

#[test]
fn a_recording_over_a_level_file_that_does_not_build_keeps_the_saved_text_and_tries_again() {
    let dir = fresh_dir("restart-recorded-broken");
    let mut engine = resumed_before_an_update(&dir, |dir| leveled(dir, true));
    std::fs::write(dir.join("level.yaml"), "format: 1\nentities: 7\n").unwrap();
    start(&mut engine, "run");
    engine.advance_live();
    assert_eq!(engine.run_recording_error(), None);
    assert_eq!(engine.world().entities().count(), 1);
    // Under the recording a restart keeps the text the recording carries.
    std::fs::write(dir.join("level.yaml"), UPDATED).unwrap();
    assert_eq!(restarted_count(&mut engine), 1);
    recording(&mut engine).stop();
    engine.advance_live();
    std::fs::write(dir.join("level.yaml"), UPDATED).unwrap();
    assert_eq!(restarted_count(&mut engine), 2);
}

#[test]
fn a_recording_start_that_read_the_file_is_as_good_as_a_load_of_it() {
    let dir = fresh_dir("restart-recorded-once");
    let mut engine = resumed_before_an_update(&dir, |dir| leveled(dir, true));
    start(&mut engine, "run");
    engine.advance_live();
    recording(&mut engine).stop();
    engine.advance_live();
    // The file's text is what the session knows, so a save over it is no conflict.
    engine
        .execute(Command::SceneSave(SceneSaveParams {
            path: "level.yaml".into(),
            force: false,
        }))
        .unwrap();
    std::fs::write(dir.join("level.yaml"), HUB).unwrap();
    assert_eq!(restarted_count(&mut engine), 2);
}

#[test]
fn a_keyframe_names_no_path_outside_the_project() {
    let dir = fresh_dir("keyframe-outside");
    std::fs::write(dir.join("level.yaml"), HUB).unwrap();
    let sidecar = dir.join("session.json");
    let mut first = boot(leveled(&dir, true));
    first.set_scene_session_file(Some(sidecar.clone()));
    load_level(&mut first);
    let taken = first.execute(Command::EngineSnapshot).unwrap().body;
    let ResponseBody::Snapshot { snapshot } = taken else {
        panic!("a snapshot: {taken:?}");
    };
    let text = std::fs::read_to_string(&sidecar).unwrap();
    let outside = text.replace("level.yaml", "../level.yaml");
    assert_ne!(outside, text);
    std::fs::write(&sidecar, outside).unwrap();

    let mut engine = boot(leveled(&dir, true));
    let params = ludion_protocol::command::EngineRestoreParams { snapshot };
    engine.execute(Command::EngineRestore(params)).unwrap();
    engine.adopt_scene_session(&sidecar).unwrap();
    start(&mut engine, "run");
    engine.advance_live();
    recording(&mut engine).stop();
    engine.advance_live();
    let bytes = std::fs::read(engine.run_recording_path("run")).unwrap();
    let reader = ReplayReader::new(&bytes).unwrap();
    let start = ludion_core::time::FrameIndex::new(0);
    let keyframe = reader.seek(start).unwrap().keyframe.unwrap().1;
    assert!(keyframe.get("entities").is_some());
    assert_eq!(keyframe.get("scene_path"), None);
}

#[test]
fn a_playback_that_falls_back_leaves_the_next_restart_reading_the_level_file() {
    let dir = fresh_dir("restart-after-playback");
    std::fs::write(dir.join("level.yaml"), HUB).unwrap();
    let mut recorder = boot(leveled(&dir, true));
    record_capture(&mut recorder);
    drop(recorder);
    std::fs::write(dir.join("back.yaml"), "not a scene\n").unwrap();
    let mut engine = resumed_before_an_update(&dir, |dir| leveled(dir, true));
    engine
        .world_mut()
        .resource_mut::<ReplayPlayback>()
        .unwrap()
        .play("run", "back.yaml");
    engine.advance_live();
    assert_eq!(engine.playing(), Some("run"));
    while engine.advance_live() {}
    assert_eq!(engine.playing(), None);
    assert_eq!(restarted_count(&mut engine), 2);
}

#[test]
fn a_sequence_seek_leaves_the_next_restart_reading_the_level_file() {
    let dir = fresh_dir("restart-after-seek");
    std::fs::write(
        dir.join("intro.yaml"),
        "format: 1\nkind: sequence\nlength_ticks: 100\ntracks: {}\n",
    )
    .unwrap();
    let mut engine = resumed_before_an_update(&dir, |dir| leveled(dir, true).sequences());
    let played = engine
        .execute(Command::SequencePlay(SequencePlayParams {
            sequence: "intro.yaml".into(),
            bindings: Default::default(),
        }))
        .unwrap();
    let ResponseBody::Sequence { player, .. } = played.body else {
        panic!("a sequence reply: {played:?}");
    };
    engine.advance_live();
    engine
        .execute(Command::SequenceSeek(SequenceSeekParams {
            player,
            tick: 3,
        }))
        .unwrap();
    // A seek leaves the sim paused.
    engine.execute(Command::SimResume).unwrap();
    restarted_count(&mut engine);
    let added = engine.world_mut().query_ids::<(&Transform,)>().count();
    assert_eq!(added, 1, "the file's second entity");
}
