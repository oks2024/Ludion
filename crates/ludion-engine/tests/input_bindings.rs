//! The player's persisted input rebinds: `persist_input_bindings()` reads `save/input-bindings.yaml`
//! leniently at build and writes it on `Actions::save()`; without the switch the file is never
//! touched. A recording carries the overrides at start in its header (`save_docs`), a replay
//! installs them from there and never reads or writes the file, and a restore reverts to the
//! at-start overrides.

use super::player_profile::{
    assert_no_silent_cut, backup_contents, block_temps, keeps_one_replaced_file, unblock_temps,
    without_line_one,
};
use ludion_core::codes::code;
use ludion_ecs::{SystemCtx, World};
use ludion_engine::diagnostics::Diagnostics;
use ludion_engine::{
    CheckpointConfig, Checkpoints, Engine, EngineBuilder, ReplayPlayback, ReplayPlaybackConfig,
    ResumeOutcome, RunRecording, RunRecordingConfig, RunSave, SceneSwitch, replay_hashes_with,
};
use ludion_protocol::command::{EngineRestoreParams, InputInjectParams, SceneLoadParams};
use ludion_protocol::replay::{ReplayReader, ReplayRecord, ReplayWriter};
use ludion_protocol::{Command, ResponseBody};
use ludion_sim::rebind::{CaptureOptions, CaptureResult, CaptureSlot, Resolve};
use ludion_sim::{ActionName, Actions, Device, DeviceFacts, GamepadFamily, InputState, Key};
use ludion_testkit::{ScratchDir, Scratched};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const SCAN: ActionName = ActionName::new("scan");
const FILE: &str = "save/input-bindings.yaml";

const MAP: &str = "\
format: 1
kind: input-actions
actions:
  scan:
    kind: button
    bindings:
      - key: M
      - pad: right_shoulder
  jump:
    kind: button
    bindings:
      - key: Space
";

const SCENE: &str = "\
format: 1
seed: 1
entities:
  - name: hero
    components:
      Scans:
        count: 0
";

/// Counts the ticks `scan` was pressed, so the rebinding is visible to the `WorldHash`.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Default)]
struct Scans {
    count: u32,
}

fn count_scans(world: &mut World, _ctx: &SystemCtx) {
    let pressed = world
        .resource::<Actions>()
        .is_some_and(|actions| actions.pressed(SCAN));
    if pressed {
        for (scans,) in world.query::<(&mut Scans,)>() {
            scans.count += 1;
        }
    }
}

/// The player's controls screen, scripted: capture a keyboard binding for `scan` at frame 0, save
/// once the capture is bound.
fn rebinder(world: &mut World, ctx: &SystemCtx) {
    let Some(actions) = world.resource_mut::<Actions>() else {
        return;
    };
    if ctx.frame.as_u64() == 0 {
        actions
            .capture("scan", CaptureSlot::Keyboard, CaptureOptions::default())
            .unwrap();
    }
    if ctx.frame.as_u64() == 6 && *actions.capture_result() == CaptureResult::Bound {
        actions.save();
    }
}

fn fresh_dir(name: &str) -> ScratchDir {
    let dir = ScratchDir::new(&format!("input-bindings-{name}"));
    std::fs::create_dir_all(dir.join("content")).unwrap();
    dir
}

fn write_file(root: &Path, text: &str) {
    let path = root.join(FILE);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn file_text(root: &Path) -> String {
    std::fs::read_to_string(root.join(FILE)).unwrap()
}

fn overrides_file(action_lines: &str) -> String {
    format!("format: 1\nkind: input-bindings\nactions:\n{action_lines}")
}

fn builder(root: &Path, persist: bool, with_rebinder: bool) -> EngineBuilder {
    let mut builder = Engine::builder()
        .components(|reg| reg.register::<Scans>("Scans"))
        .system("count_scans", count_scans)
        .input_actions()
        .doc_text("input/actions.yaml", MAP)
        .project_root(root.join("content"))
        .save_root(root);
    if with_rebinder {
        builder = builder.system("rebinder", rebinder);
    }
    if persist {
        builder = builder.persist_input_bindings();
    }
    builder
}

fn booted(builder: EngineBuilder) -> Engine {
    let mut engine = builder.build().expect("boots");
    engine.load_inline_scene(SCENE).unwrap();
    engine
}

fn inject(engine: &mut Engine, frame: Option<u64>, event: Value) {
    engine
        .execute(Command::InputInject(InputInjectParams {
            frame: frame.map(ludion_core::time::FrameIndex::new),
            event,
        }))
        .unwrap();
}

fn tap(engine: &mut Engine, key: &str) {
    inject(engine, None, json!({ "kind": "key_down", "key": key }));
    engine.advance_live();
    inject(engine, None, json!({ "kind": "key_up", "key": key }));
    engine.advance_live();
}

fn scans(engine: &Engine) -> u32 {
    let world = engine.world();
    let hero = world
        .entities()
        .find(|&id| matches!(world.get::<Scans>(id), Ok(Some(_))))
        .expect("one hero");
    world.get::<Scans>(hero).unwrap().unwrap().count
}

fn codes(engine: &Engine) -> Vec<&str> {
    engine
        .boot_warnings()
        .iter()
        .map(|d| d.code.as_str())
        .collect()
}

fn backups(root: &Path) -> usize {
    std::fs::read_dir(root.join("save"))
        .map(|entries| {
            entries
                .flatten()
                .filter(|e| {
                    e.file_name()
                        .to_string_lossy()
                        .starts_with("input-bindings.yaml.bak.")
                })
                .count()
        })
        .unwrap_or(0)
}

#[test]
fn a_captured_rebind_saves_and_a_rebuilt_engine_loads_it() {
    let root = fresh_dir("round-trip");
    let mut engine = booted(builder(&root, true, true));
    for _ in 0..2 {
        engine.advance_live();
    }
    inject(&mut engine, None, json!({ "kind": "key_down", "key": "F" }));
    for _ in 0..3 {
        engine.advance_live();
    }
    inject(&mut engine, None, json!({ "kind": "key_up", "key": "F" }));
    for _ in 0..6 {
        engine.advance_live();
    }
    assert!(engine.input_bindings_save_error().is_none());
    let text = file_text(&root);
    assert!(
        without_line_one(&text).starts_with("format: 1\nkind: input-bindings\n"),
        "{text}"
    );
    assert!(text.contains("scan:"), "{text}");
    assert!(!text.contains("jump"), "only the overridden action: {text}");

    let mut rebuilt = booted(builder(&root, true, false));
    assert!(rebuilt.boot_warnings().is_empty());
    tap(&mut rebuilt, "M");
    assert_eq!(scans(&rebuilt), 0, "the old key no longer scans");
    tap(&mut rebuilt, "F");
    assert_eq!(scans(&rebuilt), 1, "the saved key scans");
}

#[test]
fn a_swapped_conflict_saves_both_actions_and_reloads_them() {
    let root = fresh_dir("swap");
    let mut engine = booted(builder(&root, true, false));
    engine
        .world_mut()
        .resource_mut::<Actions>()
        .unwrap()
        .capture("scan", CaptureSlot::Keyboard, CaptureOptions::default())
        .unwrap();
    // `Space` is `jump`'s key, so binding it to `scan` conflicts.
    inject(
        &mut engine,
        None,
        json!({ "kind": "key_down", "key": "Space" }),
    );
    engine.advance_live();
    let actions = engine.world_mut().resource_mut::<Actions>().unwrap();
    assert!(
        matches!(actions.capture_result(), CaptureResult::Conflict { .. }),
        "{:?}",
        actions.capture_result()
    );
    actions.resolve_conflict(Resolve::Swap).unwrap();
    actions.save();
    engine.advance_live();
    assert!(engine.input_bindings_save_error().is_none());

    let rebuilt = booted(builder(&root, true, false));
    assert!(rebuilt.boot_warnings().is_empty());
    let actions = rebuilt.world().resource::<Actions>().unwrap();
    assert_eq!(actions.bindings("scan").unwrap()[0].key, Some(Key::Space));
    assert_eq!(
        actions.bindings("jump").unwrap()[0].key,
        Some(Key::M),
        "the other action took the replaced key"
    );
}

#[test]
fn a_lenient_boot_keeps_what_it_can() {
    let root = fresh_dir("lenient");
    write_file(
        &root,
        &overrides_file(
            "  scan:\n    - key: F\n  ghost:\n    - key: G\n  jump:\n    - key: Space\n      mouse: left\n",
        ),
    );
    let mut engine = booted(builder(&root, true, false));
    let mut warned = codes(&engine);
    warned.sort_unstable();
    assert_eq!(warned, ["L4273", "L4274"]);
    tap(&mut engine, "F");
    assert_eq!(scans(&engine), 1, "the good override applied");
    let actions = engine.world().resource::<Actions>().unwrap();
    assert_eq!(
        actions.bindings("jump").unwrap()[0].key,
        Some(Key::Space),
        "the bad entry left its action at the default"
    );
}

#[test]
fn a_malformed_file_is_backed_up_and_the_engine_boots_with_defaults() {
    let root = fresh_dir("malformed");
    write_file(&root, "format: 1\nkind: input-bindings\n  actions: [\n");
    let mut engine = booted(builder(&root, true, false));
    assert_eq!(codes(&engine), ["L4277"]);
    assert_eq!(backups(&root), 1);
    assert!(!root.join(FILE).exists());
    tap(&mut engine, "M");
    assert_eq!(scans(&engine), 1, "the defaults apply");
}

#[test]
fn without_the_switch_the_file_is_neither_read_nor_written() {
    let root = fresh_dir("off");
    let text = overrides_file("  scan:\n    - key: F\n");
    write_file(&root, &text);
    let mut engine = booted(builder(&root, false, true));
    assert!(engine.boot_warnings().is_empty());
    for _ in 0..8 {
        engine.advance_live();
    }
    tap(&mut engine, "M");
    assert_eq!(
        scans(&engine),
        1,
        "the defaults apply: the file was not read"
    );
    engine.world_mut().resource_mut::<Actions>().unwrap().save();
    engine.advance_live();
    assert_eq!(file_text(&root), text, "the file was not written");
    assert_eq!(backups(&root), 0);
}

fn record(engine: &mut Engine, path: &Path) {
    engine
        .set_recording(std::fs::File::create(path).unwrap())
        .unwrap();
    for _ in 0..3 {
        engine.advance_live();
    }
    for key in ["F", "M", "F"] {
        tap(engine, key);
    }
    engine.stop_recording().unwrap();
}

fn trace_of(engine: &mut Engine, ticks: usize) -> Vec<u64> {
    (0..ticks)
        .map(|_| {
            engine.advance_live();
            engine.world_hash().unwrap().as_u64()
        })
        .collect()
}

#[test]
fn the_header_wins_over_the_replaying_machines_file() {
    let a = fresh_dir("header-a");
    let b = fresh_dir("header-b");
    write_file(&a, &overrides_file("  scan:\n    - key: F\n"));
    let b_text = "format: 1\nkind: input-bindings\n  actions: [\n";
    write_file(&b, b_text);
    let path = a.join("session.lrp");

    let mut engine = booted(builder(&a, true, false));
    record(&mut engine, &path);
    let live_scans = scans(&engine);
    assert_eq!(live_scans, 2, "two F taps scan, the M tap does not");
    let bytes = std::fs::read(&path).unwrap();
    let header = ReplayReader::new(&bytes).unwrap().header().clone();
    let carried = header.save_docs.get("input-bindings").expect("carried");
    assert!(carried.contains("key: F"), "{carried}");

    let replayed = ludion_engine::replay_with(
        builder(&b, true, false),
        &bytes,
        b.join("content"),
        |_, _| Ok(std::ops::ControlFlow::Continue(())),
    )
    .unwrap();
    assert_eq!(scans(&replayed), live_scans, "the replay used the header");
    assert_eq!(file_text(&b), b_text, "root B's file bytes are unchanged");
    assert_eq!(backups(&b), 0, "a replay never backs the file up either");

    let live = replay_hashes_with(builder(&a, true, false), &bytes, a.join("content")).unwrap();
    let elsewhere =
        replay_hashes_with(builder(&b, true, false), &bytes, b.join("content")).unwrap();
    assert_eq!(live, elsewhere, "the hash trace is identical");
    let empty = fresh_dir("header-c");
    let bare =
        replay_hashes_with(builder(&empty, true, false), &bytes, empty.join("content")).unwrap();
    assert_eq!(live, bare, "no file at all reproduces too");
    assert!(!empty.join(FILE).exists(), "and none is created");
}

#[test]
fn a_recording_without_overrides_has_no_save_docs() {
    let root = fresh_dir("no-overrides");
    let path = root.join("session.lrp");
    let mut engine = booted(builder(&root, true, false));
    record(&mut engine, &path);
    let bytes = std::fs::read(&path).unwrap();
    let header = ReplayReader::new(&bytes).unwrap().header().clone();
    assert!(header.save_docs.is_empty());
    assert!(
        !serde_json::to_string(&header)
            .unwrap()
            .contains("save_docs")
    );
}

fn scan_key(engine: &Engine) -> Option<Key> {
    engine
        .world()
        .resource::<Actions>()
        .unwrap()
        .bindings("scan")
        .unwrap()[0]
        .key
}

fn snapshot_of(engine: &mut Engine) -> Value {
    match engine.execute(Command::EngineSnapshot).unwrap().body {
        ResponseBody::Snapshot { snapshot } => snapshot,
        other => panic!("expected a snapshot, got {other:?}"),
    }
}

#[test]
fn a_restore_keeps_the_mid_session_overrides() {
    let root = fresh_dir("restore");
    write_file(&root, &overrides_file("  scan:\n    - key: F\n"));
    let mut engine = booted(builder(&root, true, false));
    engine.advance_live();
    assert!(
        snapshot_of(&mut engine).get("input_bindings").is_none(),
        "the at-start overrides are not carried"
    );
    engine
        .world_mut()
        .resource_mut::<Actions>()
        .unwrap()
        .reset("scan")
        .unwrap();
    tap(&mut engine, "M");
    assert_eq!(scans(&engine), 1, "mid-session the player is back on M");

    let snapshot = snapshot_of(&mut engine);
    assert!(snapshot.get("input_bindings").is_some());
    engine
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .unwrap();
    assert_eq!(scan_key(&engine), Some(Key::M), "the rebind survives");
    tap(&mut engine, "M");
    assert_eq!(scans(&engine), 2, "and M still scans");
}

#[test]
fn a_restore_of_an_older_snapshot_returns_to_the_at_start_overrides() {
    let root = fresh_dir("restore-at-start");
    write_file(&root, &overrides_file("  scan:\n    - key: F\n"));
    let mut engine = booted(builder(&root, true, false));
    engine.advance_live();
    let snapshot = snapshot_of(&mut engine);
    engine
        .world_mut()
        .resource_mut::<Actions>()
        .unwrap()
        .reset("scan")
        .unwrap();
    assert_eq!(scan_key(&engine), Some(Key::M));
    engine
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .unwrap();
    assert_eq!(
        scan_key(&engine),
        Some(Key::F),
        "the snapshot had no override text"
    );
    let _ = trace_of(&mut engine, 1);
}

#[derive(Serialize, Deserialize, JsonSchema, Default, Clone, Debug, PartialEq)]
struct Save {
    runs: u32,
}

#[test]
fn a_run_save_resume_keeps_the_machines_overrides() {
    let root = fresh_dir("resume");
    write_file(&root, &overrides_file("  scan:\n    - key: F\n"));
    let game = |root: &Path| {
        builder(root, true, false)
            .profile::<Save>()
            .persist_profile()
            .run_save()
    };
    let mut a = booted(game(&root));
    a.advance_live();
    a.world_mut()
        .resource_mut::<Actions>()
        .unwrap()
        .reset("scan")
        .unwrap();
    a.world_mut().resource_mut::<RunSave>().unwrap().suspend();
    a.advance_live();
    assert!(
        root.join("save/suspend.json").exists(),
        "the run was suspended"
    );

    // The machine's own file says F; the suspended run was on M.
    let mut b = booted(game(&root));
    for _ in 0..2 {
        b.advance_live();
    }
    b.world_mut().resource_mut::<RunSave>().unwrap().resume();
    b.advance_live();
    assert_eq!(
        b.world()
            .resource::<RunSave>()
            .unwrap()
            .last_resume()
            .cloned(),
        Some(ResumeOutcome::Resumed {
            frame: ludion_core::time::FrameIndex::new(2)
        })
    );
    assert_eq!(scan_key(&b), Some(Key::F), "the machine's overrides stay");
}

#[test]
fn a_run_save_resume_keeps_the_machines_device_facts() {
    let root = fresh_dir("resume-devices");
    let game = |root: &Path| {
        builder(root, false, false)
            .profile::<Save>()
            .persist_profile()
            .run_save()
    };
    let mut a = booted(game(&root));
    inject(
        &mut a,
        None,
        json!({ "kind": "gamepad_connected", "family": "nintendo" }),
    );
    inject(&mut a, None, json!({ "kind": "focus", "gained": false }));
    a.advance_live();
    a.world_mut().resource_mut::<RunSave>().unwrap().suspend();
    a.advance_live();

    let mut b = booted(game(&root));
    inject(
        &mut b,
        None,
        json!({ "kind": "gamepad_connected", "family": "xbox" }),
    );
    tap(&mut b, "Space");
    b.world_mut().resource_mut::<RunSave>().unwrap().resume();
    b.advance_live();
    assert!(matches!(
        b.world().resource::<RunSave>().unwrap().last_resume(),
        Some(ResumeOutcome::Resumed { .. })
    ));
    let input = b.world().resource::<InputState>().unwrap();
    assert_eq!(
        input.devices(),
        DeviceFacts {
            pad: Some(GamepadFamily::Xbox),
            last_device: Device::KeyboardMouse,
            focused: true,
            cursor_inside: true,
        }
    );
    assert!(!input.device_changed() && !input.focus_changed());
}

#[test]
fn a_recording_armed_after_a_rebind_carries_the_effective_overrides() {
    let a = fresh_dir("armed-a");
    let b = fresh_dir("armed-b");
    let path = a.join("session.lrp");
    let mut engine = booted(builder(&a, true, false));
    // No file at boot: the player rebinds `scan` to F before the recording is armed (arming is
    // only possible at frame 0), and nothing is saved.
    engine
        .world_mut()
        .resource_mut::<Actions>()
        .unwrap()
        .rebind(
            "scan",
            0,
            ludion_sim::actions::BindingDoc {
                key: Some(Key::F),
                ..Default::default()
            },
        )
        .unwrap();
    assert!(!a.join(FILE).exists());
    record(&mut engine, &path);
    let live_scans = scans(&engine);
    let bytes = std::fs::read(&path).unwrap();
    let header = ReplayReader::new(&bytes).unwrap().header().clone();
    let carried = header.save_docs.get("input-bindings").expect("carried");
    assert!(carried.contains("key: F"), "{carried}");

    let replayed = ludion_engine::replay_with(
        builder(&b, true, false),
        &bytes,
        b.join("content"),
        |_, _| Ok(std::ops::ControlFlow::Continue(())),
    )
    .unwrap();
    assert_eq!(scans(&replayed), live_scans, "the replay used the header");
    assert!(!b.join(FILE).exists(), "a replay never writes the file");
}

// --- A refused file is backed up before anything replaces it ----------------------------------

/// Bytes no text loader can read, on any platform.
const UNREADABLE: &[u8] = b"format: 1\n\xff\xfe";

/// Writes an unreadable bindings file under `root`, returning its path and its backup's.
fn write_unreadable(root: &Path) -> (PathBuf, PathBuf) {
    let path = root.join(FILE);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, UNREADABLE).unwrap();
    let hash = ludion_assets::content_hash(UNREADABLE);
    let backup = path.with_file_name(format!("input-bindings.yaml.bak.{hash:016x}"));
    (path, backup)
}

fn save_now(engine: &mut Engine) {
    engine.world_mut().resource_mut::<Actions>().unwrap().save();
    engine.advance_live();
}

#[test]
fn an_unreadable_bindings_file_is_backed_up_before_a_save_replaces_it() {
    let root = fresh_dir("unreadable");
    let (path, backup) = write_unreadable(&root);
    let mut engine = booted(builder(&root, true, false));
    assert_eq!(codes(&engine), ["L4277"]);

    save_now(&mut engine);
    assert_eq!(std::fs::read(&backup).unwrap(), UNREADABLE);
    assert!(file_text(&root).contains("kind: input-bindings"));
    assert!(path.exists());
}

#[test]
fn a_save_over_a_refused_bindings_file_waits_for_its_backup() {
    let root = fresh_dir("blocked");
    let (path, backup) = write_unreadable(&root);
    std::fs::create_dir(&backup).unwrap();
    let mut engine = booted(builder(&root, true, false));

    save_now(&mut engine);
    assert_eq!(
        std::fs::read(&path).unwrap(),
        UNREADABLE,
        "no backup, no write"
    );
    let error = engine
        .input_bindings_save_error()
        .expect("the refusal to write");
    assert_eq!(error.code.as_str(), "L4278");

    std::fs::remove_dir(&backup).unwrap();
    save_now(&mut engine);
    assert_eq!(std::fs::read(&backup).unwrap(), UNREADABLE);
    assert!(file_text(&root).contains("kind: input-bindings"));
    assert!(engine.input_bindings_save_error().is_none());
}

#[test]
fn a_playback_neither_writes_nor_backs_up_a_refused_bindings_file() {
    let root = fresh_dir("refused-playback");
    std::fs::write(root.join("content/hub.yaml"), SCENE).unwrap();
    let saving_game = || {
        builder(&root, true, false)
            .persist_profile()
            .run_recordings(RunRecordingConfig::default())
            .replay_playback(ReplayPlaybackConfig::default())
            .system("save_on_tick", |world: &mut World, ctx: &SystemCtx| {
                if ctx.frame.as_u64() == 2
                    && let Some(actions) = world.resource_mut::<Actions>()
                {
                    actions.save();
                }
            })
    };
    let mut engine = booted(saving_game());
    engine
        .world_mut()
        .resource_mut::<RunRecording>()
        .unwrap()
        .start("p");
    for _ in 0..6 {
        engine.advance_live();
    }
    engine
        .world_mut()
        .resource_mut::<RunRecording>()
        .unwrap()
        .stop();
    engine.advance_live();
    drop(engine);

    let (path, backup) = write_unreadable(&root);
    std::fs::create_dir(&backup).unwrap();
    let mut engine = booted(saving_game());
    std::fs::remove_dir(&backup).unwrap();

    engine
        .world_mut()
        .resource_mut::<ReplayPlayback>()
        .unwrap()
        .play("p", "hub.yaml");
    engine.advance_live();
    assert_eq!(engine.playing(), Some("p"));
    while engine.playing().is_some() {
        engine.advance_live();
    }
    assert_eq!(std::fs::read(&path).unwrap(), UNREADABLE);
    assert!(!backup.exists());

    save_now(&mut engine);
    assert_eq!(std::fs::read(&backup).unwrap(), UNREADABLE);
}

// --- A save that would drop saved entries copies the file first -------------------------------

/// `ghost` names no action, so a boot drops it (`L4273`).
const WITH_DROPPED: &str = "  scan:\n    - key: F\n  ghost:\n    - key: G\n";

fn copy_backup(root: &Path, text: &str) -> PathBuf {
    let hash = ludion_assets::content_hash(text.as_bytes());
    root.join(FILE)
        .with_file_name(format!("input-bindings.yaml.bak.{hash:016x}"))
}

#[test]
fn a_save_that_drops_saved_entries_copies_the_file_first() {
    let root = fresh_dir("dropped");
    let text = overrides_file(WITH_DROPPED);
    write_file(&root, &text);
    let mut engine = booted(builder(&root, true, false));
    assert_eq!(codes(&engine), ["L4273"]);
    assert_eq!(backups(&root), 0, "nothing is copied before a save");

    save_now(&mut engine);
    assert_eq!(
        std::fs::read_to_string(copy_backup(&root, &text)).unwrap(),
        text
    );
    assert!(
        !file_text(&root).contains("ghost"),
        "the new file is written"
    );

    save_now(&mut engine);
    assert_eq!(backups(&root), 1, "one backup");
}

#[test]
fn a_save_that_drops_saved_entries_waits_for_its_backup() {
    let root = fresh_dir("dropped-blocked");
    let text = overrides_file(WITH_DROPPED);
    write_file(&root, &text);
    std::fs::create_dir(copy_backup(&root, &text)).unwrap();
    let mut engine = booted(builder(&root, true, false));

    save_now(&mut engine);
    assert_eq!(file_text(&root), text, "no backup, no write");
    let error = engine
        .input_bindings_save_error()
        .expect("the refusal to write");
    assert_eq!(error.code.as_str(), "L4278");
    assert!(!error.message.contains("unreadable"), "{}", error.message);
}

#[test]
fn a_save_after_a_clean_boot_makes_no_backup() {
    let root = fresh_dir("nothing-dropped");
    write_file(&root, &overrides_file("  scan:\n    - key: F\n"));
    let mut engine = booted(builder(&root, true, false));
    assert!(engine.boot_warnings().is_empty());
    save_now(&mut engine);
    assert_eq!(backups(&root), 0);
}

#[test]
fn a_playback_that_drops_recorded_entries_backs_nothing_up() {
    let root = fresh_dir("dropped-playback");
    std::fs::write(root.join("content/hub.yaml"), SCENE).unwrap();
    let game = || {
        builder(&root, true, false)
            .persist_profile()
            .run_recordings(RunRecordingConfig::default())
            .replay_playback(ReplayPlaybackConfig::default())
    };
    write_file(&root, &overrides_file("  scan:\n    - key: F\n"));
    let mut engine = booted(game());
    engine
        .world_mut()
        .resource_mut::<RunRecording>()
        .unwrap()
        .start("p");
    for _ in 0..4 {
        engine.advance_live();
    }
    engine
        .world_mut()
        .resource_mut::<RunRecording>()
        .unwrap()
        .stop();
    engine.advance_live();
    drop(engine);

    // The recorded overrides now name an action this map lacks.
    let recording = root.join("save/replays/p.lrp");
    let bytes = std::fs::read(&recording).unwrap();
    let reader = ReplayReader::new(&bytes).unwrap();
    let mut header = reader.header().clone();
    let recorded = header.save_docs.get_mut("input-bindings").expect("carried");
    *recorded = recorded.replace("scan:", "gone:");
    let mut writer = ReplayWriter::new(Vec::new(), &header).unwrap();
    for record in reader.records().unwrap() {
        writer.write_record(&record).unwrap();
    }
    std::fs::write(&recording, writer.into_inner().unwrap()).unwrap();

    let text = overrides_file("  scan:\n    - key: G\n");
    write_file(&root, &text);
    let mut engine = booted(game());
    engine
        .world_mut()
        .resource_mut::<ReplayPlayback>()
        .unwrap()
        .play("p", "hub.yaml");
    engine.advance_live();
    assert_eq!(engine.playing(), Some("p"));
    assert!(codes(&engine).contains(&"L4273"), "{:?}", codes(&engine));
    save_now(&mut engine);
    assert_eq!(file_text(&root), text, "no write during playback");
    while engine.playing().is_some() {
        engine.advance_live();
    }
    assert_eq!(file_text(&root), text);
    save_now(&mut engine);
    assert_eq!(
        backups(&root),
        0,
        "the recording's entries are not the file's"
    );
}

#[cfg(unix)]
#[test]
fn a_bindings_file_that_cannot_be_read_is_moved_aside_and_saving_goes_on() {
    use super::player_profile::{assert_backed_up, write_locked};
    let root = fresh_dir("locked");
    let path = root.join(FILE);
    let old = overrides_file("");
    write_locked(&path, old.as_bytes());
    let mut engine = booted(builder(&root, true, false));
    assert_eq!(codes(&engine), ["L4277"]);

    save_now(&mut engine);
    assert!(engine.input_bindings_save_error().is_none());
    assert_backed_up(&path, old.as_bytes());
    assert!(file_text(&root).contains("kind: input-bindings"));
}

#[cfg(unix)]
#[test]
fn a_bindings_file_that_cannot_be_read_stays_where_it_is_at_boot() {
    use super::player_profile::{backups_of, unlock, write_locked};
    let root = fresh_dir("locked-load");
    let path = root.join(FILE);
    write_locked(&path, overrides_file("  scan:\n    - key: F\n").as_bytes());
    if std::fs::read(&path).is_ok() {
        return; // root reads it all the same
    }
    let engine = booted(builder(&root, true, false));
    assert_eq!(codes(&engine), ["L4277"]);
    assert!(path.exists(), "nothing moves at load");
    assert_eq!(backups_of(&path), Vec::<String>::new());
    let text = engine.boot_warnings()[0].to_string();
    assert!(text.contains("left in place"), "{text}");
    assert!(!text.contains("move `"), "{text}");
    drop(engine);

    unlock(&path);
    let mut engine = booted(builder(&root, true, false));
    tap(&mut engine, "F");
    assert_eq!(scans(&engine), 1, "the saved binding is back");
    assert_eq!(backups_of(&path), Vec::<String>::new());
}

// --- A rebind made in the session outlives a load and a playback ------------------------------

fn rebind(engine: &mut Engine, action: &str, key: Key) {
    engine
        .world_mut()
        .resource_mut::<Actions>()
        .unwrap()
        .rebind(
            action,
            0,
            ludion_sim::actions::BindingDoc {
                key: Some(key),
                ..Default::default()
            },
        )
        .unwrap();
}

fn key_of(engine: &Engine, action: &str) -> Option<Key> {
    engine
        .world()
        .resource::<Actions>()
        .unwrap()
        .bindings(action)
        .unwrap()[0]
        .key
}

fn playback_game(root: &Path) -> EngineBuilder {
    builder(root, true, false)
        .persist_profile()
        .run_recordings(RunRecordingConfig::default())
        .replay_playback(ReplayPlaybackConfig::default())
}

/// Records six ticks of the game under `root` as the replay `p`, with `bound` on `scan`.
fn record_run(root: &Path, bound: Option<Key>) {
    std::fs::write(root.join("content/hub.yaml"), SCENE).unwrap();
    let mut engine = booted(playback_game(root));
    if let Some(key) = bound {
        rebind(&mut engine, "scan", key);
    }
    engine
        .world_mut()
        .resource_mut::<RunRecording>()
        .unwrap()
        .start("p");
    engine.advance_live();
    for _ in 0..2 {
        tap(&mut engine, "F");
    }
    engine
        .world_mut()
        .resource_mut::<RunRecording>()
        .unwrap()
        .stop();
    engine.advance_live();
}

fn play(engine: &mut Engine, return_to: &str) {
    engine
        .world_mut()
        .resource_mut::<ReplayPlayback>()
        .unwrap()
        .play("p", return_to);
    engine.advance_live();
    assert_eq!(engine.playing(), Some("p"));
}

fn play_out(engine: &mut Engine) {
    while engine.playing().is_some() {
        engine.advance_live();
    }
}

fn assert_file_holds(root: &Path, keys: &[&str]) {
    let text = file_text(root);
    for key in keys {
        assert!(text.contains(&format!("key: {key}")), "{key}: {text}");
    }
}

fn saved_rebinds_around_a_playback(root: &Path, return_to: &str) {
    record_run(root, None);
    let mut engine = booted(playback_game(root));
    rebind(&mut engine, "jump", Key::J);
    save_now(&mut engine);
    play(&mut engine, return_to);
    play_out(&mut engine);
    rebind(&mut engine, "scan", Key::G);
    save_now(&mut engine);
    assert_file_holds(root, &["J", "G"]);
}

#[test]
fn a_saved_rebind_survives_a_playback() {
    saved_rebinds_around_a_playback(&fresh_dir("keep-playback"), "hub.yaml");
}

#[test]
fn a_saved_rebind_survives_a_playback_whose_return_scene_fails() {
    let root = fresh_dir("keep-fallback");
    std::fs::write(root.join("content/broken.yaml"), "format: 1\nentities: [\n").unwrap();
    saved_rebinds_around_a_playback(&root, "broken.yaml");
}

#[test]
fn a_saved_rebind_survives_a_scene_load() {
    let root = fresh_dir("keep-load");
    let mut engine = booted(builder(&root, true, false));
    rebind(&mut engine, "jump", Key::J);
    save_now(&mut engine);
    engine.load_inline_scene(SCENE).unwrap();
    rebind(&mut engine, "scan", Key::G);
    save_now(&mut engine);
    assert_file_holds(&root, &["J", "G"]);
}

#[test]
fn an_unsaved_rebind_survives_a_scene_load() {
    let root = fresh_dir("keep-unsaved");
    let mut engine = booted(builder(&root, true, false));
    rebind(&mut engine, "jump", Key::J);
    engine.load_inline_scene(SCENE).unwrap();
    assert_eq!(key_of(&engine, "jump"), Some(Key::J));
}

/// The replay's bindings stay in the replay and the player's stay out of it: the playback hashes as
/// `--replay-verify` does, and the return has the player's unsaved rebind.
#[test]
fn a_playback_keeps_the_players_and_the_recordings_bindings_apart() {
    let root = fresh_dir("apart");
    record_run(&root, Some(Key::F));
    let bytes = std::fs::read(root.join("save/replays/p.lrp")).unwrap();
    let verified = replay_hashes_with(playback_game(&root), &bytes, root.join("content")).unwrap();

    let mut engine = booted(playback_game(&root));
    rebind(&mut engine, "scan", Key::G);
    play(&mut engine, "hub.yaml");
    let mut compared = 0;
    while engine.playing().is_some() {
        assert_eq!(key_of(&engine, "scan"), Some(Key::F));
        let now = (engine.frame(), engine.world_hash().unwrap());
        assert!(verified.contains(&now), "frame {:?} diverged", now.0);
        compared += 1;
        engine.advance_live();
    }
    assert!(compared > 2);
    assert_eq!(key_of(&engine, "scan"), Some(Key::G));
}

/// `R` rebinds `scan` to F and saves, the way a controls screen driven by input would.
fn rebind_on_r(world: &mut World, _ctx: &SystemCtx) {
    let pressed = world
        .resource::<InputState>()
        .is_some_and(|input| input.was_pressed(Key::R));
    if pressed && let Some(actions) = world.resource_mut::<Actions>() {
        let binding = ludion_sim::actions::BindingDoc {
            key: Some(Key::F),
            ..Default::default()
        };
        actions.rebind("scan", 0, binding).unwrap();
        actions.save();
    }
}

#[test]
fn a_recorded_load_after_a_rebind_replays_and_seeks_to_the_live_hashes() {
    let root = fresh_dir("recorded-load");
    std::fs::write(root.join("content/hub.yaml"), SCENE).unwrap();
    let game = || builder(&root, true, false).system("rebind_on_r", rebind_on_r);
    let path = root.join("session.lrp");
    let mut engine = booted(game());
    engine
        .set_recording(std::fs::File::create(&path).unwrap())
        .unwrap();
    let mut live = vec![(engine.frame(), engine.world_hash().unwrap())];
    tap(&mut engine, "R");
    live.push((engine.frame(), engine.world_hash().unwrap()));
    engine
        .execute(Command::SceneLoad(SceneLoadParams {
            path: "hub.yaml".into(),
        }))
        .unwrap();
    for tick in 0..320 {
        if tick == 310 {
            inject(&mut engine, None, json!({ "kind": "key_down", "key": "F" }));
        }
        engine.advance_live();
        live.push((engine.frame(), engine.world_hash().unwrap()));
    }
    engine.stop_recording().unwrap();
    assert_eq!(
        scans(&engine),
        1,
        "the rebound key still scans after the load"
    );

    let bytes = std::fs::read(&path).unwrap();
    let replayed = replay_hashes_with(game(), &bytes, root.join("content")).unwrap();
    for sample in &live {
        assert!(replayed.contains(sample), "frame {:?} diverged", sample.0);
    }

    let mut records: Vec<_> = ReplayReader::new(&bytes)
        .unwrap()
        .records()
        .unwrap()
        .into_iter()
        .collect();
    let keyframe = records
        .iter()
        .position(|r| matches!(r, ReplayRecord::Keyframe { frame, .. } if frame.as_u64() == 300))
        .expect("a keyframe past the save and the load");
    let rest = records.split_off(keyframe + 1);
    let Some(ReplayRecord::Keyframe { snapshot, .. }) = records.pop() else {
        unreachable!("the last record is the keyframe");
    };
    let mut sought = booted(game());
    sought
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .unwrap();
    for record in rest {
        match record {
            ReplayRecord::Input { frame, event } => {
                inject(&mut sought, Some(frame.as_u64()), event);
            }
            ReplayRecord::Command { command, .. } => {
                sought.execute(command).unwrap();
            }
            _ => {}
        }
    }
    assert_eq!(scans(&sought), 1);
    assert!(live.contains(&(sought.frame(), sought.world_hash().unwrap())));
}

#[test]
fn a_load_whose_map_lost_an_action_warns_and_the_next_save_backs_the_file_up() {
    let root = fresh_dir("lost-action");
    let map = root.join("content/input/actions.yaml");
    std::fs::create_dir_all(map.parent().unwrap()).unwrap();
    std::fs::write(&map, MAP).unwrap();
    let mut engine = booted(
        Engine::builder()
            .components(|reg| reg.register::<Scans>("Scans"))
            .input_actions()
            .persist_input_bindings()
            .project_root(root.join("content"))
            .save_root(root.path()),
    );
    rebind(&mut engine, "jump", Key::J);
    save_now(&mut engine);
    let saved = file_text(&root);

    std::fs::write(&map, MAP.split("  jump:").next().unwrap()).unwrap();
    engine.load_inline_scene(SCENE).unwrap();
    let diagnostics = engine.world().resource::<Diagnostics>().unwrap();
    assert!(
        diagnostics
            .reported(code::INPUT_OVERRIDE_UNKNOWN)
            .next()
            .is_some()
    );

    save_now(&mut engine);
    assert_eq!(
        std::fs::read_to_string(copy_backup(&root, &saved)).unwrap(),
        saved
    );
}

// --- An override the map refuses waits for a map that takes it ----------------------------------

fn disk_map_game(root: &Path) -> EngineBuilder {
    Engine::builder()
        .components(|reg| reg.register::<Scans>("Scans"))
        .input_actions()
        .persist_input_bindings()
        .project_root(root.join("content"))
        .save_root(root)
}

/// The map on disk, with or without `jump`.
fn write_map(root: &Path, jump: bool) {
    let map = root.join("content/input/actions.yaml");
    std::fs::create_dir_all(map.parent().unwrap()).unwrap();
    let text = if jump {
        MAP
    } else {
        MAP.split("  jump:").next().unwrap()
    };
    std::fs::write(map, text).unwrap();
}

fn reported(engine: &Engine) -> usize {
    engine
        .world()
        .resource::<Diagnostics>()
        .map_or(0, |d| d.reported(code::INPUT_OVERRIDE_UNKNOWN).count())
}

fn a_refused_rebind_returns_with_the_map(name: &str, saved: bool) {
    let root = fresh_dir(name);
    write_map(&root, true);
    let mut engine = booted(disk_map_game(&root));
    rebind(&mut engine, "jump", Key::J);
    if saved {
        save_now(&mut engine);
    }
    write_map(&root, false);
    engine.load_inline_scene(SCENE).unwrap();
    assert_eq!(reported(&engine), 1);
    save_now(&mut engine);
    engine.load_inline_scene(SCENE).unwrap();
    assert_eq!(reported(&engine), 0, "reported once");
    write_map(&root, true);
    engine.load_inline_scene(SCENE).unwrap();
    assert_eq!(key_of(&engine, "jump"), Some(Key::J));
    save_now(&mut engine);
    assert_file_holds(&root, &["J"]);
}

#[test]
fn a_saved_rebind_the_map_lost_returns_when_the_map_does() {
    a_refused_rebind_returns_with_the_map("refused-saved", true);
}

#[test]
fn an_unsaved_rebind_the_map_lost_returns_when_the_map_does() {
    a_refused_rebind_returns_with_the_map("refused-unsaved", false);
}

fn boot_refused(name: &str) -> (PathBuf, Scratched<Engine>) {
    let root = fresh_dir(name);
    write_map(&root, false);
    write_file(&root, &overrides_file("  jump:\n    - key: J\n"));
    let engine = booted(disk_map_game(&root));
    assert_eq!(codes(&engine), ["L4273"]);
    assert_eq!(reported(&engine), 0, "boot reported it");
    (root.path().to_path_buf(), root.holding(engine))
}

#[test]
fn an_entry_refused_at_boot_applies_when_a_load_brings_its_action() {
    let (root, mut engine) = boot_refused("refused-boot");
    write_map(&root, true);
    engine.load_inline_scene(SCENE).unwrap();
    assert_eq!(key_of(&engine, "jump"), Some(Key::J));
}

/// Guard: a returning entry never costs a rebind that is in force.
#[test]
fn a_returning_entry_gives_way_to_a_rebind_in_force() {
    let (root, mut engine) = boot_refused("refused-clash");
    rebind(&mut engine, "scan", Key::J);
    write_map(&root, true);
    engine.load_inline_scene(SCENE).unwrap();
    assert_eq!(key_of(&engine, "scan"), Some(Key::J));
    assert_eq!(key_of(&engine, "jump"), Some(Key::Space));
    assert_eq!(
        engine
            .world()
            .resource::<Diagnostics>()
            .unwrap()
            .reported(code::INPUT_OVERRIDE_INVALID)
            .count(),
        1
    );
}

#[test]
fn a_refused_entry_outlives_a_playback() {
    let root = fresh_dir("refused-playback");
    write_map(&root, false);
    write_file(&root, &overrides_file("  jump:\n    - key: J\n"));
    std::fs::write(root.join("content/hub.yaml"), SCENE).unwrap();
    let game = || {
        disk_map_game(&root)
            .persist_profile()
            .run_recordings(RunRecordingConfig::default())
            .replay_playback(ReplayPlaybackConfig::default())
    };
    let mut engine = booted(game());
    engine
        .world_mut()
        .resource_mut::<RunRecording>()
        .unwrap()
        .start("p");
    engine.advance_live();
    engine.advance_live();
    engine
        .world_mut()
        .resource_mut::<RunRecording>()
        .unwrap()
        .stop();
    engine.advance_live();
    play(&mut engine, "hub.yaml");
    play_out(&mut engine);
    write_map(&root, true);
    engine.load_inline_scene(SCENE).unwrap();
    assert_eq!(key_of(&engine, "jump"), Some(Key::J));
}

/// `jump` on `M` clashes with `scan`'s default: dropped, not set aside, so a later change to
/// `scan` does not bring it back.
#[test]
fn a_clash_refused_entry_does_not_return_after_a_reset() {
    let root = fresh_dir("refused-reset");
    write_map(&root, true);
    write_file(&root, &overrides_file("  jump:\n    - key: M\n"));
    let mut engine = booted(disk_map_game(&root));
    assert_eq!(codes(&engine), ["L4274"]);
    rebind(&mut engine, "scan", Key::G);
    engine
        .world_mut()
        .resource_mut::<Actions>()
        .unwrap()
        .reset("jump")
        .unwrap();
    engine.load_inline_scene(SCENE).unwrap();
    assert_eq!(key_of(&engine, "jump"), Some(Key::Space));
}

#[test]
fn a_set_aside_entry_survives_a_run_save_resume() {
    let root = fresh_dir("refused-resume");
    write_map(&root, false);
    write_file(&root, &overrides_file("  jump:\n    - key: J\n"));
    let mut engine = booted(
        disk_map_game(&root)
            .profile::<Save>()
            .persist_profile()
            .run_save(),
    );
    engine
        .world_mut()
        .resource_mut::<RunSave>()
        .unwrap()
        .suspend();
    engine.advance_live();
    engine
        .world_mut()
        .resource_mut::<RunSave>()
        .unwrap()
        .resume();
    engine.advance_live();
    let resumed = engine
        .world()
        .resource::<RunSave>()
        .unwrap()
        .last_resume()
        .cloned();
    assert!(
        matches!(resumed, Some(ResumeOutcome::Resumed { .. })),
        "{resumed:?}"
    );
    write_map(&root, true);
    engine.load_inline_scene(SCENE).unwrap();
    assert_eq!(key_of(&engine, "jump"), Some(Key::J));
}

fn run_save_game(root: &Path) -> EngineBuilder {
    disk_map_game(root)
        .profile::<Save>()
        .persist_profile()
        .run_save()
}

fn resume_run(engine: &mut Engine) {
    engine
        .world_mut()
        .resource_mut::<RunSave>()
        .unwrap()
        .resume();
    engine.advance_live();
    let resumed = engine
        .world()
        .resource::<RunSave>()
        .unwrap()
        .last_resume()
        .cloned();
    assert!(
        matches!(resumed, Some(ResumeOutcome::Resumed { .. })),
        "{resumed:?}"
    );
}

/// A resume under a map that lost a rebound action keeps the rebind aside, as a load does.
#[test]
fn a_rebind_the_resumed_map_lacks_returns_with_the_map() {
    let root = fresh_dir("resume-aside");
    write_map(&root, true);
    let mut engine = booted(run_save_game(&root));
    rebind(&mut engine, "jump", Key::J);
    save_now(&mut engine);
    let saved = file_text(&root);
    engine
        .world_mut()
        .resource_mut::<RunSave>()
        .unwrap()
        .suspend();
    engine.advance_live();

    write_map(&root, false);
    resume_run(&mut engine);
    assert_eq!(reported(&engine), 1);
    save_now(&mut engine);
    assert_eq!(
        std::fs::read_to_string(copy_backup(&root, &saved)).unwrap(),
        saved
    );

    write_map(&root, true);
    engine.load_inline_scene(SCENE).unwrap();
    assert_eq!(key_of(&engine, "jump"), Some(Key::J));
}

// --- "Reset all" forgets the rebinds set aside too --------------------------------------------

/// `jump` rebound to J, then set aside by a load whose map lacks it.
fn jump_set_aside(root: &Path, builder: EngineBuilder) -> Engine {
    write_map(root, true);
    let mut engine = booted(builder);
    rebind(&mut engine, "jump", Key::J);
    write_map(root, false);
    engine.load_inline_scene(SCENE).unwrap();
    engine
}

fn reset_all(engine: &mut Engine) {
    engine
        .world_mut()
        .resource_mut::<Actions>()
        .unwrap()
        .reset_all();
}

fn map_returns(root: &Path, engine: &mut Engine) {
    write_map(root, true);
    engine.load_inline_scene(SCENE).unwrap();
}

#[test]
fn a_reset_of_everything_forgets_a_rebind_set_aside() {
    let root = fresh_dir("reset-aside");
    let game = Engine::builder()
        .components(|reg| reg.register::<Scans>("Scans"))
        .input_actions()
        .project_root(root.join("content"))
        .save_root(root.path());
    let mut engine = jump_set_aside(&root, game);
    reset_all(&mut engine);
    engine.advance_live();
    map_returns(&root, &mut engine);
    assert_eq!(key_of(&engine, "jump"), Some(Key::Space));
}

#[test]
fn a_reset_and_a_load_on_one_frame_boundary_forget_it_too() {
    let root = fresh_dir("reset-boundary");
    let mut engine = jump_set_aside(&root, disk_map_game(&root));
    reset_all(&mut engine);
    map_returns(&root, &mut engine);
    assert_eq!(key_of(&engine, "jump"), Some(Key::Space));
}

#[test]
fn a_rebind_after_the_reset_stays_and_the_set_aside_one_does_not() {
    let root = fresh_dir("reset-then-rebind");
    let mut engine = jump_set_aside(&root, disk_map_game(&root));
    reset_all(&mut engine);
    rebind(&mut engine, "scan", Key::G);
    engine.advance_live();
    map_returns(&root, &mut engine);
    assert_eq!(key_of(&engine, "jump"), Some(Key::Space));
    assert_eq!(key_of(&engine, "scan"), Some(Key::G));
    // The request is spent: the next set-aside rebind returns as any does.
    rebind(&mut engine, "jump", Key::K);
    write_map(&root, false);
    engine.load_inline_scene(SCENE).unwrap();
    engine.advance_live();
    map_returns(&root, &mut engine);
    assert_eq!(key_of(&engine, "jump"), Some(Key::K));
}

fn reset_on_r(world: &mut World, _ctx: &SystemCtx) {
    let pressed = world
        .resource::<InputState>()
        .is_some_and(|input| input.was_pressed(Key::R));
    if pressed && let Some(actions) = world.resource_mut::<Actions>() {
        actions.reset_all();
    }
}

/// A replayed run's reset is the recording's, not the player's.
#[test]
fn a_replayed_reset_of_everything_leaves_the_players_set_aside_rebind() {
    let root = fresh_dir("reset-playback");
    write_map(&root, false);
    std::fs::write(root.join("content/hub.yaml"), SCENE).unwrap();
    let game = || {
        disk_map_game(&root)
            .system("reset_on_r", reset_on_r)
            .persist_profile()
            .run_recordings(RunRecordingConfig::default())
            .replay_playback(ReplayPlaybackConfig::default())
    };
    let mut recorder = booted(game());
    recorder
        .world_mut()
        .resource_mut::<RunRecording>()
        .unwrap()
        .start("p");
    recorder.advance_live();
    tap(&mut recorder, "R");
    recorder
        .world_mut()
        .resource_mut::<RunRecording>()
        .unwrap()
        .stop();
    recorder.advance_live();

    write_file(&root, &overrides_file("  jump:\n    - key: J\n"));
    let mut player = booted(game());
    play(&mut player, "hub.yaml");
    play_out(&mut player);
    map_returns(&root, &mut player);
    assert_eq!(key_of(&player, "jump"), Some(Key::J));
}

// --- A file that appears after the start -------------------------------------------------------

const LATE: &str = "  scan:\n    - key: F\n";

#[test]
fn bindings_that_appear_after_the_start_are_backed_up_before_the_first_save() {
    let root = fresh_dir("late");
    let mut engine = booted(builder(&root, true, false));
    write_file(&root, &overrides_file(LATE));

    save_now(&mut engine);
    assert_eq!(
        backup_contents(&root.join(FILE)),
        [overrides_file(LATE).into_bytes()]
    );
    assert!(!file_text(&root).contains("key: F"));
}

#[test]
fn bindings_that_appear_after_a_bad_file_was_moved_aside_are_backed_up() {
    let root = fresh_dir("late-after-reset");
    let (path, _) = write_unreadable(&root);
    let mut engine = booted(builder(&root, true, false));
    assert!(!path.exists(), "moved aside");
    write_file(&root, &overrides_file(LATE));

    save_now(&mut engine);
    let mut both = [UNREADABLE.to_vec(), overrides_file(LATE).into_bytes()];
    both.sort();
    assert_eq!(backup_contents(&path), both);
}

#[test]
fn bindings_that_appear_after_a_failed_first_save_are_backed_up() {
    let root = fresh_dir("late-after-failure");
    let path = root.join(FILE);
    let mut engine = booted(builder(&root, true, false));
    block_temps(&path);
    save_now(&mut engine);
    unblock_temps(&path);
    write_file(&root, &overrides_file(LATE));

    save_now(&mut engine);
    assert_eq!(backup_contents(&path), [overrides_file(LATE).into_bytes()]);
}

#[test]
fn a_first_start_makes_no_backup_of_its_own_bindings() {
    let root = fresh_dir("late-own");
    let mut engine = booted(builder(&root, true, false));
    save_now(&mut engine);
    engine.load_inline_scene(SCENE).unwrap();
    save_now(&mut engine);
    assert_eq!(backups(&root), 0);
}

#[test]
fn two_engines_on_one_empty_folder_move_the_bindings_a_bounded_number_of_times() {
    let root = fresh_dir("late-two");
    let mut a = booted(builder(&root, true, false));
    let mut b = booted(builder(&root, true, false));
    let save = |engine: &mut Engine, key: Key| {
        rebind(engine, "jump", key);
        save_now(engine);
    };
    for (ours, theirs) in [(Key::G, Key::H), (Key::J, Key::K), (Key::L, Key::U)] {
        save(&mut a, ours);
        save(&mut b, theirs);
    }
    // One for the file that arrived under `b`, then one replaced file for each.
    assert_eq!(backups(&root), 3);
    let left = file_text(&root);
    assert!(left.contains("key: U"), "the last writer stands: {left}");
}

#[test]
fn bindings_replaced_after_the_load_or_our_save_are_kept_once() {
    for saved_first in [false, true] {
        let root = fresh_dir(&format!("replaced-{saved_first}"));
        if !saved_first {
            write_file(&root, &overrides_file("  jump:\n  - key: J\n"));
        }
        let mut engine = booted(builder(&root, true, false));
        if saved_first {
            save_now(&mut engine);
            save_now(&mut engine);
            assert!(backup_contents(&root.join(FILE)).is_empty());
        }
        keeps_one_replaced_file(&root.join(FILE), &mut || save_now(&mut engine));
    }
}

// ───────────────────────────── a key capture across a restore ─────────────────────────────

fn start_capture(engine: &mut Engine) {
    engine
        .world_mut()
        .resource_mut::<Actions>()
        .unwrap()
        .capture("scan", CaptureSlot::Keyboard, CaptureOptions::default())
        .unwrap();
}

fn capture_result(engine: &Engine) -> CaptureResult {
    engine
        .world()
        .resource::<Actions>()
        .unwrap()
        .capture_result()
        .clone()
}

fn restore_snapshot(engine: &mut Engine, snapshot: Value) {
    engine
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .unwrap();
}

/// Presses `F` to feed the capture, then again to scan with it: the hashes of every tick.
fn press_f_twice(engine: &mut Engine) -> Vec<u64> {
    let mut hashes = Vec::new();
    for kind in ["key_down", "key_up", "key_down", "key_up"] {
        inject(engine, None, json!({ "kind": kind, "key": "F" }));
        engine.advance_live();
        hashes.push(engine.world_hash().unwrap().as_u64());
    }
    hashes
}

#[test]
fn a_restore_continues_an_open_capture() {
    let root = fresh_dir("capture-open");
    let started = || {
        let mut engine = booted(builder(&root, false, false));
        start_capture(&mut engine);
        engine.advance_live();
        engine
    };
    let mut uninterrupted = started();
    let expected = press_f_twice(&mut uninterrupted);
    assert_eq!(scan_key(&uninterrupted), Some(Key::F));
    assert_eq!(scans(&uninterrupted), 1);
    let overrides = |engine: &Engine| {
        engine
            .world()
            .resource::<Actions>()
            .unwrap()
            .overrides()
            .clone()
    };

    let mut same = started();
    let snapshot = snapshot_of(&mut same);
    same.world_mut()
        .resource_mut::<Actions>()
        .unwrap()
        .cancel_capture();
    restore_snapshot(&mut same, snapshot.clone());
    let mut fresh = booted(builder(&root, false, false));
    restore_snapshot(&mut fresh, snapshot);

    for mut engine in [same, fresh] {
        assert_eq!(capture_result(&engine), CaptureResult::Pending);
        assert_eq!(press_f_twice(&mut engine), expected);
        assert_eq!(overrides(&engine), overrides(&uninterrupted));
        assert_eq!(capture_result(&engine), CaptureResult::Bound);
    }
}

#[test]
fn a_replay_seek_continues_an_open_capture() {
    let root = fresh_dir("capture-seek");
    let path = root.join("session.lrp");
    let mut engine = booted(builder(&root, false, false));
    start_capture(&mut engine);
    engine
        .set_recording(std::fs::File::create(&path).unwrap())
        .unwrap();
    let mut live = std::collections::BTreeMap::new();
    for _ in 0..360 {
        let event = match engine.frame().as_u64() {
            320 | 330 => Some("key_down"),
            322 => Some("key_up"),
            _ => None,
        };
        if let Some(kind) = event {
            inject(&mut engine, None, json!({ "kind": kind, "key": "F" }));
        }
        engine.advance_live();
        live.insert(engine.frame().as_u64(), engine.world_hash().unwrap());
    }
    assert_eq!(scans(&engine), 1);
    engine.stop_recording().unwrap();

    let bytes = std::fs::read(&path).unwrap();
    let seek = ReplayReader::new(&bytes)
        .unwrap()
        .seek(ludion_core::time::FrameIndex::new(350))
        .unwrap();
    let (keyframe, snapshot) = seek.keyframe.expect("a keyframe");
    assert_eq!(keyframe.as_u64(), 300);
    let mut recon = booted(builder(&root, false, false));
    restore_snapshot(&mut recon, snapshot);
    for record in seek.deltas {
        let left = 350 - recon.frame().as_u64();
        if left == 0 {
            break;
        }
        match record {
            ReplayRecord::Input { frame, event } => {
                inject(&mut recon, Some(frame.as_u64()), event);
            }
            ReplayRecord::Command { mut command, .. } => {
                if let Command::SimStep(step) = &mut command {
                    step.ticks = step.ticks.min(left);
                }
                recon.execute(command).unwrap();
            }
            _ => {}
        }
    }
    assert_eq!(recon.frame().as_u64(), 350);
    assert_eq!(scan_key(&recon), Some(Key::F), "the sought capture bound");
    assert_eq!(recon.world_hash().unwrap(), live[&350]);
}

/// An engine whose capture of `scan` waits on the conflict with `jump`'s `Space`.
fn conflicted(root: &Path) -> Engine {
    let mut engine = booted(builder(root, false, false));
    start_capture(&mut engine);
    tap(&mut engine, "Space");
    assert!(matches!(
        capture_result(&engine),
        CaptureResult::Conflict { .. }
    ));
    engine
}

#[test]
fn a_restore_continues_a_waiting_conflict() {
    let root = fresh_dir("capture-conflict");
    let snapshot = snapshot_of(&mut conflicted(&root));
    let mut fresh = booted(builder(&root, false, false));
    restore_snapshot(&mut fresh, snapshot);
    assert_eq!(
        capture_result(&fresh),
        CaptureResult::Conflict {
            with: "jump".into()
        }
    );
    let actions = fresh.world_mut().resource_mut::<Actions>().unwrap();
    actions.resolve_conflict(Resolve::Swap).unwrap();
    assert_eq!(actions.bindings("scan").unwrap()[0].key, Some(Key::Space));
    assert_eq!(actions.bindings("jump").unwrap()[0].key, Some(Key::M));
}

#[test]
fn a_restore_keeps_a_finished_capture_result() {
    let root = fresh_dir("capture-bound");
    let mut engine = booted(builder(&root, false, false));
    start_capture(&mut engine);
    tap(&mut engine, "F");
    assert_eq!(capture_result(&engine), CaptureResult::Bound);
    let snapshot = snapshot_of(&mut engine);
    let mut fresh = booted(builder(&root, false, false));
    restore_snapshot(&mut fresh, snapshot);
    assert_eq!(capture_result(&fresh), CaptureResult::Bound);
}

#[test]
fn an_untouched_capture_is_not_snapshotted_and_restores_none() {
    let root = fresh_dir("capture-none");
    let mut engine = booted(builder(&root, false, false));
    engine.advance_live();
    let snapshot = snapshot_of(&mut engine);
    assert!(snapshot.get("input_capture").is_none());

    start_capture(&mut engine);
    restore_snapshot(&mut engine, snapshot);
    assert_eq!(capture_result(&engine), CaptureResult::Idle);
    tap(&mut engine, "F");
    assert_eq!(scan_key(&engine), Some(Key::M));
}

fn run_save_capture_game(root: &Path) -> EngineBuilder {
    builder(root, false, false)
        .profile::<Save>()
        .persist_profile()
        .run_save()
}

/// Suspends `engine` and resumes its run in a new one.
fn suspend_and_resume(root: &Path, mut engine: Engine) -> Engine {
    engine
        .world_mut()
        .resource_mut::<RunSave>()
        .unwrap()
        .suspend();
    engine.advance_live();
    drop(engine);
    let mut fresh = booted(run_save_capture_game(root));
    resume_run(&mut fresh);
    fresh
}

#[test]
fn a_run_save_resume_ends_an_open_capture_as_cancelled() {
    for conflict in [false, true] {
        let root = fresh_dir("capture-resume");
        let mut a = booted(run_save_capture_game(&root));
        start_capture(&mut a);
        if conflict {
            tap(&mut a, "Space");
            assert!(matches!(capture_result(&a), CaptureResult::Conflict { .. }));
        }
        let mut b = suspend_and_resume(&root, a);
        assert_eq!(capture_result(&b), CaptureResult::Cancelled, "{conflict}");
        let diagnostics = b.world().resource::<Diagnostics>().unwrap();
        assert_eq!(diagnostics.reported(code::INPUT_STATE_INVALID).count(), 0);
        tap(&mut b, "F");
        assert_eq!(scan_key(&b), Some(Key::M), "nothing is bound");
    }
}

#[test]
fn a_run_save_resume_brings_no_finished_capture_back() {
    let root = fresh_dir("capture-resume-bound");
    let mut a = booted(run_save_capture_game(&root));
    start_capture(&mut a);
    tap(&mut a, "F");
    assert_eq!(capture_result(&a), CaptureResult::Bound);
    let b = suspend_and_resume(&root, a);
    assert_eq!(capture_result(&b), CaptureResult::Idle);
}

#[test]
fn a_capture_that_does_not_fit_the_map_is_cancelled_with_one_warning() {
    let root = fresh_dir("capture-misfit");
    let open = {
        let mut engine = booted(builder(&root, false, false));
        start_capture(&mut engine);
        snapshot_of(&mut engine)
    };
    let waiting = snapshot_of(&mut conflicted(&root));
    let edited = |snapshot: &Value, pointer: &str, value: Value| {
        let mut snapshot = snapshot.clone();
        *snapshot.pointer_mut(pointer).expect(pointer) = value;
        snapshot
    };
    let cases = [
        edited(&open, "/input_capture", json!(5)),
        edited(&open, "/input_capture/pending/name", json!("gone")),
        edited(&open, "/input_capture/pending/slot", json!({ "index": 9 })),
        edited(&open, "/input_capture/result", json!("bound")),
        edited(&waiting, "/input_capture/pending/conflict/target", json!(9)),
        edited(
            &waiting,
            "/input_capture/pending/conflict/other",
            json!("gone"),
        ),
        edited(
            &waiting,
            "/input_capture/pending/conflict/other_binding",
            json!({ "key": "Z" }),
        ),
    ];
    for (case, snapshot) in cases.into_iter().enumerate() {
        let expected = format!("restore@{} /input_capture L4271", snapshot["frame"]);
        let mut engine = booted(builder(&root, false, false));
        restore_snapshot(&mut engine, snapshot);
        assert_eq!(capture_result(&engine), CaptureResult::Cancelled, "{case}");
        let diagnostics = engine.world().resource::<Diagnostics>().unwrap();
        let keys: Vec<&str> = diagnostics.reported(code::INPUT_STATE_INVALID).collect();
        assert_eq!(keys, [expected.as_str()], "{case}");
        tap(&mut engine, "F");
        assert_eq!(scan_key(&engine), Some(Key::M), "{case}");
    }
}

#[test]
fn a_twice_restored_latch_yields_to_a_new_press_as_a_once_restored_one_does() {
    let root = fresh_dir("latch-twice");
    let mut engine = booted(builder(&root, false, false));
    start_capture(&mut engine);
    // Bound while still held: the new binding has no gesture state yet.
    inject(&mut engine, None, json!({ "kind": "key_down", "key": "F" }));
    engine.advance_live();
    assert_eq!(capture_result(&engine), CaptureResult::Bound);

    let mut once = booted(builder(&root, false, false));
    restore_snapshot(&mut once, snapshot_of(&mut engine));
    let mut twice = booted(builder(&root, false, false));
    restore_snapshot(&mut twice, snapshot_of(&mut once));

    for engine in [&mut once, &mut twice] {
        inject(engine, None, json!({ "kind": "key_up", "key": "F" }));
        inject(engine, None, json!({ "kind": "key_down", "key": "F" }));
        engine.advance_live();
    }
    assert_eq!(scans(&once), 1);
    assert_eq!(scans(&twice), 1);
    assert_eq!(twice.world_hash().unwrap(), once.world_hash().unwrap());
}

const CHARGE_MAP: &str = "\
format: 1
kind: input-actions
actions:
  scan:
    kind: button
    bindings:
      - key: M
  charge:
    kind: button
    bindings:
      - key: H
        gesture: hold
";

/// What a game reads of both actions, and the `WorldHash`, for a tick.
fn step_reads(engine: &mut Engine) -> (u64, Vec<(bool, bool, u32)>) {
    engine.advance_live();
    let actions = engine.world().resource::<Actions>().unwrap();
    let reads = [SCAN, ActionName::new("charge")]
        .map(|a| (actions.pressed(a), actions.held(a), actions.held_ticks(a)))
        .to_vec();
    (engine.world_hash().unwrap().as_u64(), reads)
}

#[test]
fn a_new_binding_still_held_stays_latched_across_a_restore() {
    let root = fresh_dir("latch-new");
    let game = || builder(&root, false, false).doc_text("input/actions.yaml", CHARGE_MAP);
    let held = json!({ "kind": "key_down", "key": "F" });
    let pulled = json!({
        "kind": "gamepad_axis", "axis": "right_trigger", "value_bits": 1.0f32.to_bits()
    });
    let rebind = |engine: &mut Engine, binding: Value| {
        engine
            .world_mut()
            .resource_mut::<Actions>()
            .unwrap()
            .rebind("scan", 0, serde_json::from_value(binding).unwrap())
            .unwrap();
    };
    for case in ["capture", "rebind", "trigger"] {
        let mut live = booted(game());
        // A hold in flight keeps the gesture state, so the restore does not start fresh.
        inject(&mut live, None, json!({ "kind": "key_down", "key": "H" }));
        live.advance_live();
        match case {
            "capture" => {
                start_capture(&mut live);
                inject(&mut live, None, held.clone());
                live.advance_live();
                assert_eq!(capture_result(&live), CaptureResult::Bound);
            }
            "rebind" => {
                inject(&mut live, None, held.clone());
                live.advance_live();
                rebind(&mut live, json!({ "key": "F" }));
            }
            _ => {
                inject(&mut live, None, pulled.clone());
                live.advance_live();
                rebind(&mut live, json!({ "trigger": "right" }));
            }
        }
        let mut restored = booted(game());
        restore_snapshot(&mut restored, snapshot_of(&mut live));
        for tick in 0..30 {
            let expected = step_reads(&mut live);
            assert!(!expected.1[0].0 && !expected.1[0].1, "{case}: latched live");
            assert_eq!(step_reads(&mut restored), expected, "{case}, tick {tick}");
        }
    }
}

// --- The checksum line -------------------------------------------------------------------------

const TWO_OVERRIDES: &str =
    "  scan:\n    - key: K\n    - pad: left_shoulder\n  jump:\n    - key: J\n";

/// Writes a sample through the engine and returns the file's text.
fn written_sample(root: &Path) -> String {
    write_file(root, &overrides_file(TWO_OVERRIDES));
    let mut engine = booted(builder(root, true, false));
    save_now(&mut engine);
    file_text(root)
}

fn warned(engine: &Engine) -> usize {
    let warnings = engine.boot_warnings().iter();
    warnings.filter(|w| w.message.contains("checksum")).count()
}

#[test]
fn no_cut_of_the_bindings_is_silent() {
    let root = fresh_dir("cuts");
    let full = written_sample(&root);
    assert_no_silent_cut(&root.join(FILE), full.as_bytes(), || {
        let mut engine = booted(builder(&root, true, false));
        let reported = !engine.boot_warnings().is_empty() || !codes(&engine).is_empty();
        save_now(&mut engine);
        reported
    });
}

#[test]
fn bindings_without_a_good_checksum_line_are_never_refused() {
    let root = fresh_dir("sum-lines");
    let full = written_sample(&root);
    let body = without_line_one(&full);
    for (text, want) in [
        (full.clone(), 0),
        (full.replace('\n', "\r\n"), 0),
        (body.to_string(), 0),
        (format!("# a note\n{body}"), 0),
        (format!("# checksum: nonsense\n{body}"), 1),
    ] {
        write_file(&root, &text);
        let engine = booted(builder(&root, true, false));
        assert_eq!(scan_key(&engine), Some(Key::K), "{text}");
        assert_eq!(warned(&engine), want, "{text}");
        assert_eq!(engine.boot_warnings().len(), want, "{text}");
    }
}

#[test]
fn hand_edited_bindings_are_reported_once_load_and_are_copied_at_the_save() {
    let root = fresh_dir("sum-edit");
    let edited = written_sample(&root).replace("key: K", "key: L");
    write_file(&root, &edited);
    let path = root.join(FILE);

    let mut engine = booted(builder(&root, true, false));
    assert_eq!(warned(&engine), 1);
    assert_eq!(scan_key(&engine), Some(Key::L));
    assert!(backup_contents(&path).is_empty(), "nothing moves at load");
    save_now(&mut engine);
    save_now(&mut engine);
    assert_eq!(backup_contents(&path), [edited.into_bytes()]);
    assert_eq!(warned(&booted(builder(&root, true, false))), 0);
}

#[test]
fn a_recording_holds_the_bindings_text_without_the_line() {
    let root = fresh_dir("sum-embedded");
    written_sample(&root);
    let mut engine = booted(builder(&root, true, false));
    let replay = root.join("run.lrp");
    record(&mut engine, &replay);
    let bytes = std::fs::read(&replay).unwrap();
    let header = ReplayReader::new(&bytes).unwrap().header().clone();
    let carried = header.save_docs.get("input-bindings").expect("carried");
    assert!(carried.starts_with("format: 1\n"), "{carried}");
}

#[test]
fn the_previous_reader_takes_bindings_with_the_line() {
    let root = fresh_dir("sum-reader");
    let full = written_sample(&root);
    let read = |text: &str| {
        ludion_scene::open_input_bindings(text)
            .expect("parses")
            .fields
    };
    assert_eq!(read(&full), read(without_line_one(&full)));
}

// ───────────────────────────── a key capture across a world replacement ─────────────────────────

fn replacing_game(root: &Path) -> Engine {
    let next = format!("{SCENE}  - name: start\n    components:\n      Transform: {{}}\n");
    std::fs::write(root.join("content/next.yaml"), next).unwrap();
    booted(builder(root, false, false).checkpoints(CheckpointConfig { max_slots: 1 }))
}

#[derive(Clone, Copy, Debug)]
enum Replace {
    Checkpoint,
    Switch,
    Restart,
}

fn replace(engine: &mut Engine, how: Replace) {
    let world = engine.world_mut();
    match how {
        Replace::Checkpoint => world.resource_mut::<Checkpoints>().unwrap().restore("a"),
        Replace::Switch => {
            let switch = world.resource_mut::<SceneSwitch>().unwrap();
            switch.request("next.yaml", "start", Vec::new());
        }
        Replace::Restart => {
            let switch = world.resource_mut::<SceneSwitch>().unwrap();
            switch.restart(Vec::new());
        }
    }
    engine.advance_live();
    engine.advance_live();
}

fn capture_slot(engine: &mut Engine) {
    engine
        .world_mut()
        .resource_mut::<Checkpoints>()
        .unwrap()
        .capture("a");
    engine.advance_live();
}

const REPLACEMENTS: [Replace; 3] = [Replace::Checkpoint, Replace::Switch, Replace::Restart];

#[test]
fn a_replaced_world_ends_an_open_capture_as_cancelled() {
    for how in REPLACEMENTS {
        for conflict in [false, true] {
            let root = fresh_dir("capture-replaced");
            let mut engine = replacing_game(&root);
            capture_slot(&mut engine);
            start_capture(&mut engine);
            if conflict {
                tap(&mut engine, "Space");
                assert!(matches!(
                    capture_result(&engine),
                    CaptureResult::Conflict { .. }
                ));
            }
            replace(&mut engine, how);
            assert_eq!(engine.last_transition_error(), None, "{how:?}");
            assert_eq!(
                capture_result(&engine),
                CaptureResult::Cancelled,
                "{how:?} {conflict}"
            );
            tap(&mut engine, "F");
            assert_eq!(scan_key(&engine), Some(Key::M), "{how:?}: nothing is bound");
        }
    }
}

#[test]
fn a_finished_capture_survives_a_replaced_world() {
    for how in REPLACEMENTS {
        let root = fresh_dir("capture-kept");
        let mut engine = replacing_game(&root);
        capture_slot(&mut engine);
        start_capture(&mut engine);
        tap(&mut engine, "F");
        replace(&mut engine, how);
        assert_eq!(capture_result(&engine), CaptureResult::Bound, "{how:?}");
        assert_eq!(scan_key(&engine), Some(Key::F), "{how:?}");
    }
}

#[test]
fn a_refused_switch_leaves_a_capture_open() {
    let root = fresh_dir("capture-refused");
    let mut engine = replacing_game(&root);
    start_capture(&mut engine);
    let switch = engine.world_mut().resource_mut::<SceneSwitch>().unwrap();
    switch.request("gone.yaml", "start", Vec::new());
    engine.advance_live();
    assert!(engine.last_transition_error().is_some());
    assert_eq!(capture_result(&engine), CaptureResult::Pending);
}
