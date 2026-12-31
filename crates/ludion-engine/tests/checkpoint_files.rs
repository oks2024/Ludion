//! Named checkpoint files (`save/checkpoints/<name>.json`): several whole worlds on disk, written
//! from the live world or a held slot, listed at boot and loaded by name. The scene and the request
//! script are [`super::checkpoints`]'s.

use super::checkpoints::{
    Act, SharedSink, ask, boot, change_a_digit, checkpoints, edit_file, edit_slot, foreign_build,
    fresh_dir, full_hash, game, newer_format, not_json, persisting, refused_kind, reported, script,
    snapshot_of, trace, unknown_newer_format,
};
use super::checkpoints::{BROKEN_CONTENT, floor_game};
use super::physics_snapshot::{damage_a_table_row, entity};
use super::player_profile::{
    age, backup_contents, block_backup, block_temps, keeps_one_replaced_file, temp_files,
    unblock_temps,
};
use super::run_save::write_needed;
use ludion_core::codes::code;
use ludion_core::time::{FrameIndex, GameClock};
use ludion_ecs::{SystemCtx, World};
use ludion_engine::{
    CheckpointConfig, CheckpointFileInfo, Checkpoints, DiskDrift, Engine, EngineBuilder,
    RefusalKind, ReplayPlayback, ReplayPlaybackConfig, RestoreOutcome, RunRecording,
    RunRecordingConfig, SceneSwitch, replay_with,
};
use ludion_protocol::Command;
use ludion_protocol::command::{EngineRestoreParams, SceneLoadParams, SceneSaveParams};
use ludion_sim::WorldHash;
use ludion_testkit::ScratchDir;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};

fn file_path(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("save/checkpoints/{name}.json"))
}

/// The file names under `save/checkpoints`, sorted; empty without the directory.
fn listing(dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir.join("save/checkpoints")) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .collect();
    names.sort();
    names
}

fn names(engine: &Engine) -> Vec<&str> {
    checkpoints(engine)
        .files()
        .iter()
        .map(|info| info.name.as_str())
        .collect()
}

fn row<'a>(engine: &'a Engine, name: &str) -> &'a CheckpointFileInfo {
    checkpoints(engine).file(name).expect("listed")
}

fn slot_names(engine: &Engine) -> Vec<&str> {
    checkpoints(engine)
        .slots()
        .iter()
        .map(|info| info.name.as_str())
        .collect()
}

/// Writes the live world to file `one` at frame 10 and quits.
fn write_one(dir: &Path) {
    let mut engine = boot(persisting(dir, script(&[(10, Act::PersistFile("one"))])));
    trace(&mut engine, 12);
    assert!(file_path(dir, "one").exists());
}

#[test]
fn a_live_file_round_trips_without_touching_the_store() {
    let dir = fresh_dir("file-round");
    let mut engine = boot(persisting(
        &dir,
        script(&[
            (5, Act::Capture("held")),
            (10, Act::PersistFile("one")),
            (30, Act::Churn),
            (60, Act::LoadFile("one")),
        ]),
    ));
    let all = trace(&mut engine, 30);
    let captured = all[10];
    let store = checkpoints(&engine).slots().to_vec();
    let moved = trace(&mut engine, 30);
    assert_ne!(moved[29], captured, "the world moved on");
    let after = trace(&mut engine, 1);
    assert_eq!(after[0], captured, "the world is the file's");
    assert_eq!(engine.frame().as_u64(), 61, "the frame never moves back");
    assert_eq!(
        checkpoints(&engine).slots(),
        store,
        "the store is unchanged"
    );
    assert_eq!(
        checkpoints(&engine).last_restore(),
        Some(&RestoreOutcome::Restored {
            name: "one".to_string(),
            frame: FrameIndex::new(11),
        })
    );
    let info = row(&engine, "one");
    assert_eq!(info.refusal, None);
    let header = info.header.as_ref().unwrap();
    assert_eq!((header.frame.as_u64(), header.slot.as_deref()), (11, None));
    assert_eq!(header.summary, "one");
    assert_eq!(header.build.components, None);
    assert!(file_path(&dir, "one").exists(), "a load keeps the file");
}

#[test]
fn a_slot_file_survives_a_relaunch_and_files_its_slot() {
    let dir = fresh_dir("file-relaunch");
    let acts = script(&[
        (10, Act::Capture("a")),
        (12, Act::PersistSlotFile("keep", "a")),
    ]);
    let mut first = boot(persisting(&dir, acts));
    let captured = trace(&mut first, 14)[10];
    let written = row(&first, "keep").clone();
    drop(first);

    let acts = script(&[(3, Act::LoadFile("keep")), (40, Act::Restore("a"))]);
    let mut engine = boot(persisting(&dir, acts));
    assert_eq!(row(&engine, "keep"), &written, "read at boot as written");
    let header = written.header.as_ref().unwrap();
    assert_eq!(header.slot.as_deref(), Some("a"));
    assert_eq!(header.summary, "keep");
    assert_eq!(header.frame.as_u64(), 11);
    assert_eq!(header.scene.as_deref(), Some("hub"));
    assert!(checkpoints(&engine).slots().is_empty());

    let loaded = trace(&mut engine, 4);
    assert_eq!(loaded[3], captured);
    assert_eq!(engine.frame().as_u64(), 11, "the frame jumped forward");
    let clock = *engine.world().resource::<GameClock>().unwrap();
    assert_eq!(clock.game_frame(engine.frame()), header.game_frame);
    assert_eq!(slot_names(&engine), ["a"]);

    let after = trace(&mut engine, 30);
    assert_eq!(after[29], captured, "`restore(\"a\")` works after the load");
}

#[test]
fn several_files_sit_side_by_side_outside_the_slot_limit() {
    let dir = fresh_dir("file-several");
    let mut engine = boot(
        game(
            &dir,
            1,
            script(&[
                (4, Act::Capture("held")),
                (8, Act::PersistFile("b")),
                (12, Act::PersistFile("a")),
                (14, Act::PersistSlotFile("c", "held")),
            ]),
        )
        .persist_profile(),
    );
    trace(&mut engine, 16);
    assert_eq!(names(&engine), ["a", "b", "c"], "sorted by name");
    assert_eq!(listing(&dir), ["a.json", "b.json", "c.json"]);
    assert_eq!(slot_names(&engine), ["held"]);
    assert_eq!(reported(&engine, code::CHECKPOINT_SLOTS_FULL), 0);
    assert_eq!(row(&engine, "b").header.as_ref().unwrap().frame.as_u64(), 9);
}

#[test]
fn a_live_write_takes_the_world_before_a_same_frame_restore() {
    let dir = fresh_dir("file-order");
    let mut engine = boot(persisting(
        &dir,
        script(&[
            (5, Act::Capture("a")),
            (20, Act::PersistFile("now")),
            (20, Act::Restore("a")),
            (40, Act::LoadFile("now")),
        ]),
    ));
    let control_dir = fresh_dir("file-order-control");
    let mut control = boot(game(&control_dir, 4, script(&[])));
    let expected = trace(&mut control, 21)[20];
    let all = trace(&mut engine, 41);
    assert_eq!(all[20], all[5], "the restore ran");
    assert_eq!(all[40], expected, "the file holds the world before it");
}

/// Writes file `one`, spoils it after the boot and asks for it.
fn refused_load(label: &str, kind: RefusalKind, spoil: impl Fn(&Path)) {
    let dir = fresh_dir(label);
    write_one(&dir);
    let mut engine = boot(persisting(&dir, script(&[(3, Act::LoadFile("one"))])));
    assert_eq!(names(&engine), ["one"], "{label}");
    spoil(&file_path(&dir, "one"));
    let control_dir = fresh_dir(&format!("{label}-control"));
    let mut control = boot(game(&control_dir, 4, script(&[])));
    assert_eq!(
        trace(&mut engine, 6),
        trace(&mut control, 6),
        "{label}: the world is untouched"
    );
    assert_eq!(refused_kind(&engine), kind, "{label}");
    assert!(
        matches!(
            checkpoints(&engine).last_restore(),
            Some(RestoreOutcome::Refused { name, .. }) if name == "one"
        ),
        "{label}: names the file"
    );
    assert_eq!(checkpoints(&engine).disk_refusal(), Some(kind), "{label}");
    assert!(names(&engine).is_empty(), "{label}: the row is gone");
    let left = listing(&dir);
    assert_eq!(left.len(), 1, "{label}: {left:?}");
    assert!(left[0].starts_with("one.json.bak."), "{label}: {left:?}");
}

#[test]
fn a_file_from_another_build_is_refused_and_backed_up() {
    refused_load("file-build", RefusalKind::OtherBuild, foreign_build);
}

#[test]
fn a_garbled_checkpoint_file_is_refused_and_backed_up() {
    refused_load("file-garbled", RefusalKind::Unreadable, not_json);
}

#[test]
fn a_newer_format_checkpoint_file_stays_until_it_is_written_over() {
    a_newer_file_stays("file-newer", newer_format);
}

#[test]
fn a_reshaped_newer_checkpoint_file_stays_until_it_is_written_over() {
    a_newer_file_stays("file-reshaped", unknown_newer_format);
}

fn a_newer_file_stays(label: &str, spoil: fn(&Path)) {
    let dir = fresh_dir(label);
    write_one(&dir);
    let path = file_path(&dir, "one");
    spoil(&path);
    let newer = std::fs::read(&path).unwrap();
    let mut engine = boot(persisting(&dir, script(&[])));
    ask(&mut engine, |c| c.load_file("one"));
    assert_eq!(refused_kind(&engine), RefusalKind::OtherBuild, "{label}");
    assert_eq!(std::fs::read(&path).unwrap(), newer, "{label}");
    assert_eq!(listing(&dir), ["one.json"], "{label}");
    let row = row(&engine, "one");
    assert_eq!(row.refusal, Some(RefusalKind::OtherBuild), "{label}");

    ask(&mut engine, |c| c.persist_file("one", "one"));
    assert_eq!(backup_contents(&path), [newer], "{label}");
    assert_eq!(listing(&dir).len(), 2, "{label}");
}

#[test]
fn a_live_file_that_no_longer_restores_is_refused_and_backed_up() {
    refused_load("file-unrestorable", RefusalKind::Unreadable, |path| {
        edit_slot(path, |slot| slot["format"] = 99.into());
    });
}

#[test]
fn a_slot_file_that_no_longer_restores_leaves_the_store_alone() {
    let dir = fresh_dir("file-slot-unrestorable");
    let acts = script(&[
        (5, Act::Capture("a")),
        (6, Act::PersistSlotFile("one", "a")),
    ]);
    trace(&mut boot(persisting(&dir, acts)), 8);
    let mut engine = boot(persisting(&dir, script(&[(3, Act::LoadFile("one"))])));
    edit_slot(&file_path(&dir, "one"), |slot| {
        slot["format"] = 99.into();
    });
    trace(&mut engine, 6);
    assert_eq!(refused_kind(&engine), RefusalKind::Unreadable);
    assert!(checkpoints(&engine).slots().is_empty());
    assert!(names(&engine).is_empty());
}

#[test]
fn a_load_of_a_file_while_recording_is_refused_and_keeps_it() {
    let dir = fresh_dir("file-recording");
    write_one(&dir);
    let mut engine = boot(persisting(&dir, script(&[(3, Act::LoadFile("one"))])));
    engine.set_recording(SharedSink::default()).unwrap();
    trace(&mut engine, 6);
    assert_eq!(refused_kind(&engine), RefusalKind::Recording);
    assert_eq!(names(&engine), ["one"]);
    assert_eq!(listing(&dir), ["one.json"]);
}

#[test]
fn a_host_that_keeps_no_saves_lists_the_write_and_refuses_the_load() {
    let dir = fresh_dir("file-ephemeral");
    let acts = script(&[(2, Act::PersistFile("one")), (6, Act::LoadFile("one"))]);
    let mut engine = boot(game(&dir, 4, acts));
    trace(&mut engine, 5);
    assert_eq!(names(&engine), ["one"]);
    assert!(listing(&dir).is_empty());
    trace(&mut engine, 3);
    assert_eq!(refused_kind(&engine), RefusalKind::NoHost);
}

#[test]
fn bad_requests_report_their_codes_and_write_nothing() {
    let dir = fresh_dir("file-bad");
    let mut engine = boot(persisting(
        &dir,
        script(&[
            (2, Act::PersistFile("no/such")),
            (3, Act::LoadFile("..\\up")),
            (4, Act::DiscardFile("")),
            (5, Act::PersistSlotFile("one", "nothing")),
            (6, Act::LoadFile("absent")),
        ]),
    ));
    trace(&mut engine, 8);
    assert_eq!(reported(&engine, code::CHECKPOINT_NAME_INVALID), 3);
    assert_eq!(reported(&engine, code::CHECKPOINT_NO_SLOT), 1);
    assert_eq!(refused_kind(&engine), RefusalKind::Unreadable);
    assert!(listing(&dir).is_empty());
    assert!(names(&engine).is_empty());
}

#[test]
fn a_slot_file_with_a_full_store_is_refused_and_kept() {
    let dir = fresh_dir("file-full");
    let acts = script(&[
        (5, Act::Capture("a")),
        (6, Act::PersistSlotFile("one", "a")),
    ]);
    trace(&mut boot(persisting(&dir, acts)), 8);
    let acts = script(&[(2, Act::Capture("b")), (3, Act::LoadFile("one"))]);
    let mut engine = boot(game(&dir, 1, acts).persist_profile());
    trace(&mut engine, 6);
    assert_eq!(reported(&engine, code::CHECKPOINT_SLOTS_FULL), 1);
    assert_eq!(refused_kind(&engine), RefusalKind::Other);
    assert_eq!(slot_names(&engine), ["b"]);
    assert_eq!(names(&engine), ["one"]);
    assert_eq!(listing(&dir), ["one.json"]);
}

#[test]
fn a_failed_write_leaves_the_previous_file() {
    let dir = fresh_dir("file-atomic");
    write_one(&dir);
    let before = std::fs::read(file_path(&dir, "one")).unwrap();
    let mut engine = boot(persisting(
        &dir,
        script(&[(2, Act::Poison), (4, Act::PersistFile("one"))]),
    ));
    let written = row(&engine, "one").clone();
    for _ in 0..6 {
        engine.advance_live();
    }
    let error = checkpoints(&engine).disk_error().expect("the write failed");
    assert_eq!(error.code, code::CHECKPOINT_DISK_WRITE_FAILED);
    assert!(error.message.contains("`one`"), "{}", error.message);
    assert_eq!(std::fs::read(file_path(&dir, "one")).unwrap(), before);
    assert_eq!(listing(&dir), ["one.json"]);
    assert_eq!(row(&engine, "one"), &written);
}

#[test]
fn discard_file_removes_the_file_and_an_unknown_name_is_quiet() {
    let dir = fresh_dir("file-discard");
    write_one(&dir);
    let mut engine = boot(persisting(
        &dir,
        script(&[(2, Act::DiscardFile("one")), (3, Act::DiscardFile("never"))]),
    ));
    assert_eq!(names(&engine), ["one"]);
    trace(&mut engine, 5);
    assert!(listing(&dir).is_empty());
    assert!(names(&engine).is_empty());
    assert!(checkpoints(&engine).disk_error().is_none());
}

#[test]
fn the_boot_scan_lists_refused_files_and_keeps_them() {
    let dir = fresh_dir("file-scan");
    let mut first = boot(persisting(
        &dir,
        script(&[
            (2, Act::PersistFile("good")),
            (3, Act::PersistFile("old")),
            (4, Act::PersistFile("broken")),
        ]),
    ));
    trace(&mut first, 6);
    drop(first);
    foreign_build(&file_path(&dir, "old"));
    not_json(&file_path(&dir, "broken"));
    let others = [
        "good.json.bak.0123456789abcdef",
        ".good.json.1.2.tmp",
        ".gone.json.1.2.tmp",
        "bad name.json",
    ];
    for other in others {
        let path = dir.join("save/checkpoints").join(other);
        std::fs::write(&path, "{}").unwrap();
        if other.ends_with(".tmp") {
            age(&path);
        }
    }

    let engine = boot(persisting(&dir, script(&[])));
    assert_eq!(names(&engine), ["broken", "good", "old"]);
    assert_eq!(row(&engine, "good").refusal, None);
    assert!(row(&engine, "good").header.is_some());
    let old = row(&engine, "old");
    assert_eq!(old.refusal, Some(RefusalKind::OtherBuild));
    let header = old.header.as_ref().expect("the envelope parsed");
    assert_eq!(header.summary, "old");
    assert_eq!(header.build.engine_version, "0.0.0-old");
    let broken = row(&engine, "broken");
    assert_eq!(broken.refusal, Some(RefusalKind::Unreadable));
    assert_eq!(broken.header, None);
    let left = listing(&dir);
    assert!(
        !left.iter().any(|name| name.ends_with(".tmp")),
        "foreign temps are swept, with or without their file: {left:?}"
    );
    assert!(
        ["broken.json", "good.json", "old.json"]
            .iter()
            .all(|file| left.iter().any(|name| name == file)),
        "{left:?}"
    );
    assert_eq!(
        left.iter().filter(|name| name.contains(".bak.")).count(),
        1,
        "no backup is made at boot: {left:?}"
    );
    assert!(checkpoints(&engine).disk_error().is_none());
    assert!(checkpoints(&engine).disk_refusal().is_none());
}

#[test]
fn a_recording_with_checkpoint_files_replays_without_them() {
    let dir = fresh_dir("file-record");
    let acts = || {
        script(&[
            (10, Act::PersistFile("one")),
            (20, Act::LoadFile("one")),
            (30, Act::DiscardFile("one")),
            (40, Act::PersistFile("two")),
        ])
    };
    let sink = SharedSink::default();
    let mut engine = boot(persisting(&dir, acts()));
    engine.set_recording(sink.clone()).unwrap();
    let mut live: Vec<(FrameIndex, WorldHash)> = vec![(engine.frame(), full_hash(&mut engine))];
    for _ in 0..60 {
        engine.advance_live();
        live.push((engine.frame(), full_hash(&mut engine)));
    }
    engine.stop_recording().unwrap();
    assert_eq!(names(&engine), ["two"]);

    let replay_dir = fresh_dir("file-replay");
    let bytes = sink.0.lock().unwrap().clone();
    let mut replayed = Vec::new();
    replay_with(
        persisting(&replay_dir, acts()),
        &bytes,
        &replay_dir,
        |engine, frame| {
            assert!(names(engine).is_empty(), "a replay sees no files");
            replayed.push((frame, engine.world_hash().unwrap()));
            Ok(ControlFlow::Continue(()))
        },
    )
    .unwrap();
    assert_eq!(replayed, live);
    assert!(!replay_dir.join("save/checkpoints").exists());
}

#[test]
fn files_never_reach_the_hash_or_the_continue_slot() {
    let run = |label: &str, extra: bool| {
        let dir = fresh_dir(label);
        let mut acts = vec![
            (10, Act::Capture("a")),
            (12, Act::Persist("a")),
            (30, Act::LoadDisk),
        ];
        if extra {
            acts.push((12, Act::PersistFile("x")));
            acts.push((20, Act::PersistSlotFile("y", "a")));
        }
        let mut engine = boot(persisting(&dir, script(&acts)));
        let hashes: Vec<WorldHash> = (0..40)
            .map(|_| {
                engine.advance_live();
                full_hash(&mut engine)
            })
            .collect();
        let continue_bytes = std::fs::read(dir.join("save/checkpoint.json")).unwrap();
        let keys: Vec<String> = snapshot_of(&mut engine)["checkpoints"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        (hashes, continue_bytes, keys, listing(&dir).len())
    };
    let without = run("file-pin-without", false);
    let with = run("file-pin-with", true);
    assert_eq!(with.0, without.0, "the WorldHash trace");
    assert_eq!(with.1, without.1, "save/checkpoint.json");
    assert_eq!(with.2, without.2, "no new snapshot key");
    assert_eq!((without.3, with.3), (0, 2));
}

#[test]
fn a_write_over_a_refused_file_backs_it_up_first() {
    let dir = fresh_dir("file-overwrite");
    write_one(&dir);
    foreign_build(&file_path(&dir, "one"));
    let old = std::fs::read(file_path(&dir, "one")).unwrap();
    let mut engine = boot(persisting(
        &dir,
        script(&[(2, Act::PersistFile("one")), (6, Act::LoadFile("one"))]),
    ));
    assert_eq!(row(&engine, "one").refusal, Some(RefusalKind::OtherBuild));
    trace(&mut engine, 9);
    let left = listing(&dir);
    assert_eq!(left.len(), 2, "{left:?}");
    assert!(left[1].starts_with("one.json.bak."), "{left:?}");
    let backup = dir.join("save/checkpoints").join(&left[1]);
    assert_eq!(std::fs::read(backup).unwrap(), old);
    assert_eq!(row(&engine, "one").refusal, None);
    assert!(matches!(
        checkpoints(&engine).last_restore(),
        Some(RestoreOutcome::Restored { .. })
    ));
}

#[test]
fn a_summary_holds_at_most_256_bytes() {
    let dir = fresh_dir("file-summary");
    let fits: &str = "é".repeat(128).leak();
    let over: &str = "a".repeat(257).leak();
    let mut engine = boot(persisting(
        &dir,
        script(&[
            (2, Act::PersistSummary("fits", fits)),
            (3, Act::PersistSummary("over", over)),
        ]),
    ));
    trace(&mut engine, 5);
    assert_eq!(listing(&dir), ["fits.json"]);
    assert_eq!(names(&engine), ["fits"]);
    assert_eq!(reported(&engine, code::CHECKPOINT_NAME_INVALID), 1);
}

#[test]
fn a_windows_device_name_is_not_a_file_name() {
    let dir = fresh_dir("file-device");
    let mut engine = boot(persisting(
        &dir,
        script(&[
            (2, Act::PersistFile("nul")),
            (3, Act::PersistFile("LPT1.a")),
        ]),
    ));
    trace(&mut engine, 5);
    assert_eq!(reported(&engine, code::CHECKPOINT_NAME_INVALID), 2);
    assert!(listing(&dir).is_empty());
    assert!(names(&engine).is_empty());
}

#[test]
fn names_differing_only_by_case_are_one_file() {
    let dir = fresh_dir("file-case");
    let mut engine = boot(persisting(
        &dir,
        script(&[
            (2, Act::PersistFile("Save")),
            (3, Act::PersistFile("save")),
            (4, Act::PersistFile("Save")),
        ]),
    ));
    trace(&mut engine, 6);
    assert_eq!(
        checkpoints(&engine).disk_error().map(|error| error.code),
        None,
        "the later good write cleared it"
    );
    assert_eq!(reported(&engine, code::CHECKPOINT_NAME_INVALID), 0);
    assert_eq!(listing(&dir), ["Save.json"]);
    assert_eq!(names(&engine), ["Save"]);
    assert_eq!(
        row(&engine, "Save").header.as_ref().unwrap().frame.as_u64(),
        5
    );
}

#[test]
fn a_case_collision_is_a_host_outcome() {
    let dir = fresh_dir("file-case-host");
    let mut engine = boot(persisting(
        &dir,
        script(&[(2, Act::PersistFile("Save")), (3, Act::PersistFile("save"))]),
    ));
    trace(&mut engine, 5);
    let error = checkpoints(&engine).disk_error().expect("refused");
    assert_eq!(error.code, code::CHECKPOINT_NAME_INVALID);
    assert_eq!(reported(&engine, code::CHECKPOINT_NAME_INVALID), 0);
    assert_eq!(listing(&dir), ["Save.json"]);
}

#[test]
fn load_and_discard_resolve_a_name_in_any_case() {
    let dir = fresh_dir("file-resolve");
    let mut engine = boot(persisting(
        &dir,
        script(&[
            (2, Act::PersistFile("file-1")),
            (5, Act::LoadFile("File-1")),
            (10, Act::DiscardFile("FILE-1")),
        ]),
    ));
    trace(&mut engine, 8);
    assert!(matches!(
        checkpoints(&engine).last_restore(),
        Some(RestoreOutcome::Restored { name, .. }) if name == "file-1"
    ));
    assert_eq!(names(&engine), ["file-1"]);
    trace(&mut engine, 8);
    assert!(listing(&dir).is_empty());
    assert!(names(&engine).is_empty());
}

#[test]
fn a_recording_refusal_names_the_requested_spelling_as_its_replay_does() {
    let dir = fresh_dir("file-spelling");
    let mut first = boot(persisting(
        &dir,
        script(&[(10, Act::PersistFile("file-1"))]),
    ));
    trace(&mut first, 12);
    drop(first);

    let acts = || script(&[(3, Act::LoadFile("File-1"))]);
    let sink = SharedSink::default();
    let mut engine = boot(persisting(&dir, acts()));
    engine.set_recording(sink.clone()).unwrap();
    let refusals = |engine: &Engine| match checkpoints(engine).last_restore() {
        Some(RestoreOutcome::Refused { name, kind, .. }) => Some((name.clone(), *kind)),
        _ => None,
    };
    let mut live = vec![(engine.frame(), None)];
    for _ in 0..6 {
        engine.advance_live();
        live.push((engine.frame(), refusals(&engine).map(|(name, _)| name)));
    }
    engine.stop_recording().unwrap();
    assert_eq!(
        refusals(&engine),
        Some(("File-1".to_string(), RefusalKind::Recording))
    );

    let replay_dir = fresh_dir("file-spelling-replay");
    let bytes = sink.0.lock().unwrap().clone();
    let mut replayed = Vec::new();
    replay_with(
        persisting(&replay_dir, acts()),
        &bytes,
        &replay_dir,
        |engine, frame| {
            replayed.push((frame, refusals(engine).map(|(name, _)| name)));
            Ok(ControlFlow::Continue(()))
        },
    )
    .unwrap();
    assert_eq!(replayed, live, "the same names at the same frames");
}

#[test]
fn two_listed_names_differing_by_case_do_not_collide() {
    let dir = fresh_dir("file-case-twins");
    write_one(&dir);
    let bytes = std::fs::read(file_path(&dir, "one")).unwrap();
    std::fs::remove_file(file_path(&dir, "one")).unwrap();
    std::fs::write(file_path(&dir, "Save"), &bytes).unwrap();
    std::fs::write(file_path(&dir, "save"), &bytes).unwrap();
    // A case-insensitive disk keeps one file, and the two names cannot both be listed there.
    if listing(&dir).len() < 2 {
        return;
    }
    let mut engine = boot(persisting(&dir, script(&[(2, Act::PersistFile("save"))])));
    assert_eq!(names(&engine), ["Save", "save"]);
    trace(&mut engine, 5);
    assert!(checkpoints(&engine).disk_error().is_none());
    assert_eq!(
        row(&engine, "save").header.as_ref().unwrap().frame.as_u64(),
        3
    );
}

#[test]
fn a_write_over_a_file_refused_at_load_waits_for_its_backup() {
    let dir = fresh_dir("file-load-blocked");
    write_one(&dir);
    let mut engine = boot(persisting(
        &dir,
        script(&[
            (3, Act::LoadFile("one")),
            (6, Act::PersistFile("one")),
            (12, Act::PersistFile("one")),
        ]),
    ));
    let file = file_path(&dir, "one");
    not_json(&file);
    let old = std::fs::read(&file).unwrap();
    let backup = block_backup(&file);

    trace(&mut engine, 5);
    assert_eq!(
        checkpoints(&engine).disk_error().map(|d| d.code),
        Some(code::CHECKPOINT_DISK_LOAD_REFUSED)
    );
    assert_eq!(names(&engine), ["one"], "still on disk, so still listed");
    assert_eq!(row(&engine, "one").refusal, Some(RefusalKind::Unreadable));

    trace(&mut engine, 4);
    assert_eq!(std::fs::read(&file).unwrap(), old, "no backup, no write");
    assert_eq!(
        checkpoints(&engine).disk_error().map(|d| d.code),
        Some(code::CHECKPOINT_DISK_WRITE_FAILED)
    );

    std::fs::remove_dir(&backup).unwrap();
    trace(&mut engine, 8);
    assert_eq!(std::fs::read(&backup).unwrap(), old);
    assert_ne!(std::fs::read(&file).unwrap(), old, "the new save");
    assert_eq!(row(&engine, "one").refusal, None);
    assert!(checkpoints(&engine).disk_error().is_none());
}

#[test]
fn a_file_write_that_cannot_be_written_moves_nothing() {
    let dir = fresh_dir("file-unwritable");
    let mut engine = boot(persisting(
        &dir,
        script(&[(3, Act::PersistFile("one")), (12, Act::PersistFile("one"))]),
    ));
    let file = file_path(&dir, "one");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "someone else's").unwrap();
    block_temps(&file);

    trace(&mut engine, 8);
    assert_eq!(
        std::fs::read(&file).unwrap(),
        b"someone else's",
        "still in place"
    );
    let left = listing(&dir);
    assert!(!left.iter().any(|n| n.contains(".bak.")), "nothing moved");
    let error = checkpoints(&engine).disk_error().expect("the failed write");
    assert_eq!(error.code, code::CHECKPOINT_DISK_WRITE_FAILED);
    assert_eq!(temp_files(&file), Vec::<String>::new());

    unblock_temps(&file);
    trace(&mut engine, 8);
    assert!(checkpoints(&engine).disk_error().is_none());
    let hash = ludion_assets::content_hash(b"someone else's");
    let backup = file.with_file_name(format!("one.json.bak.{hash:016x}"));
    assert_eq!(std::fs::read(backup).unwrap(), b"someone else's");
}

#[test]
fn a_fresh_foreign_temp_survives_the_boot_scan() {
    let dir = fresh_dir("file-fresh-temp");
    write_one(&dir);
    let temp = dir.join("save/checkpoints/.one.json.1.2.tmp");
    std::fs::write(&temp, "another process, mid-save").unwrap();

    boot(persisting(&dir, script(&[])));

    assert!(temp.exists());
}

#[test]
fn a_write_over_an_unlisted_file_backs_it_up_once() {
    let source = fresh_dir("file-unlisted-source");
    write_one(&source);
    let old = std::fs::read(file_path(&source, "one")).unwrap();

    let dir = fresh_dir("file-unlisted");
    let mut engine = boot(persisting(
        &dir,
        script(&[(3, Act::PersistFile("one")), (8, Act::PersistFile("one"))]),
    ));
    let file = file_path(&dir, "one");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, &old).unwrap();
    let hash = ludion_assets::content_hash(&old);
    let backup = format!("one.json.bak.{hash:016x}");

    trace(&mut engine, 6);
    assert_eq!(listing(&dir), ["one.json".to_string(), backup.clone()]);
    assert_eq!(std::fs::read(file.with_file_name(&backup)).unwrap(), old);
    trace(&mut engine, 5);
    assert_eq!(listing(&dir), ["one.json".to_string(), backup]);
}

#[cfg(unix)]
#[test]
fn a_named_file_that_cannot_be_read_stays_where_it_is_until_it_can() {
    use super::player_profile::{unlock, write_locked};
    let dir = fresh_dir("file-locked-load");
    write_one(&dir);
    let file = file_path(&dir, "one");
    let old = std::fs::read(&file).unwrap();
    write_locked(&file, &old);
    if std::fs::read(&file).is_ok() {
        return; // root reads it all the same
    }

    let mut engine = boot(persisting(
        &dir,
        script(&[(3, Act::LoadFile("one")), (8, Act::LoadFile("one"))]),
    ));
    trace(&mut engine, 5);
    assert_eq!(listing(&dir), ["one.json"], "nothing moves at load");
    assert_eq!(refused_kind(&engine), RefusalKind::Unreadable);
    assert_eq!(names(&engine), ["one"], "still listed");
    assert_eq!(row(&engine, "one").refusal, Some(RefusalKind::Unreadable));

    unlock(&file);
    trace(&mut engine, 5);
    assert!(
        matches!(
            checkpoints(&engine).last_restore(),
            Some(RestoreOutcome::Restored { .. })
        ),
        "{:?}",
        checkpoints(&engine).last_restore()
    );
    assert_eq!(
        row(&engine, "one").refusal,
        None,
        "a loaded file is not refused"
    );
    assert_eq!(std::fs::read(&file).unwrap(), old);
    assert_eq!(listing(&dir), ["one.json"]);
}

#[test]
fn a_damaged_checkpoint_file_is_refused_and_backed_up() {
    refused_load("file-damaged", RefusalKind::Unreadable, change_a_digit);
}

#[test]
fn the_boot_scan_lists_a_damaged_file_as_unreadable() {
    let dir = fresh_dir("file-damaged-scan");
    write_one(&dir);
    change_a_digit(&file_path(&dir, "one"));
    let engine = boot(persisting(&dir, script(&[])));
    assert_eq!(row(&engine, "one").refusal, Some(RefusalKind::Unreadable));
    assert_eq!(listing(&dir), ["one.json"]);
}

#[test]
fn a_checkpoint_file_without_a_body_hash_still_loads() {
    let dir = fresh_dir("file-no-hash");
    write_one(&dir);
    edit_file(&file_path(&dir, "one"), |file| {
        assert!(file.as_object_mut().unwrap().remove("body_hash").is_some());
    });
    let mut engine = boot(persisting(&dir, script(&[(3, Act::LoadFile("one"))])));
    trace(&mut engine, 6);
    assert!(matches!(
        checkpoints(&engine).last_restore(),
        Some(RestoreOutcome::Restored { .. })
    ));
}

#[test]
fn a_listed_file_header_carries_no_component_hashes() {
    let dir = fresh_dir("file-header-build");
    let mut engine = boot(persisting(&dir, script(&[(10, Act::PersistFile("one"))])));
    trace(&mut engine, 12);
    let written = row(&engine, "one").header.as_ref().expect("listed");
    assert_eq!(written.build.components, None);
    let booted = boot(persisting(&dir, script(&[])));
    let read = row(&booted, "one").header.as_ref().expect("listed");
    assert_eq!(read.build.components, None);
    let text = std::fs::read_to_string(file_path(&dir, "one")).unwrap();
    assert!(text.contains("\"components\":{"), "the file keeps them");
}

// --- A playback leaves the live Continue slot as it found it -----------------------------------

fn playback_host(dir: &Path, acts: &[(u64, Act)]) -> EngineBuilder {
    persisting(dir, script(acts))
        .run_recordings(RunRecordingConfig::default())
        .replay_playback(ReplayPlaybackConfig::default())
}

/// Records twelve ticks running `acts` as the replay `p`.
fn record_p(dir: &Path, acts: &[(u64, Act)]) {
    let mut engine = boot(playback_host(dir, acts));
    engine
        .world_mut()
        .resource_mut::<RunRecording>()
        .unwrap()
        .start("p");
    trace(&mut engine, 12);
    engine
        .world_mut()
        .resource_mut::<RunRecording>()
        .unwrap()
        .stop();
    trace(&mut engine, 1);
}

/// Plays `p` under `acts`, which the live world is too young to reach, and checks that the
/// Continue slot, its error and its file come back untouched.
fn playback_keeps_the_disk_slot(dir: &Path, mut engine: Engine) {
    let file = dir.join("save/checkpoint.json");
    let disk = checkpoints(&engine).disk().cloned();
    let error = checkpoints(&engine).disk_error().cloned();
    let bytes = std::fs::read(&file).ok();

    engine
        .world_mut()
        .resource_mut::<ReplayPlayback>()
        .unwrap()
        .play("p", "next.yaml");
    trace(&mut engine, 1);
    assert_eq!(engine.playing(), Some("p"));
    while engine.playing().is_some() {
        engine.advance_live();
    }

    assert_eq!(checkpoints(&engine).disk().cloned(), disk);
    assert_eq!(checkpoints(&engine).disk_error().cloned(), error);
    assert_eq!(std::fs::read(&file).ok(), bytes);
}

const PERSISTS: &[(u64, Act)] = &[(3, Act::Capture("b")), (5, Act::Persist("b"))];
const DISCARDS: &[(u64, Act)] = &[(5, Act::DiscardDisk)];

/// A live Continue slot `a`, written by an earlier session.
fn write_live_slot(dir: &Path) {
    let acts = [(2, Act::Capture("a")), (4, Act::Persist("a"))];
    trace(&mut boot(playback_host(dir, &acts)), 6);
}

fn live_slot_outlives(name: &str, acts: &[(u64, Act)]) {
    let dir = fresh_dir(name);
    record_p(&dir, acts);
    write_live_slot(&dir);
    let engine = boot(playback_host(&dir, acts));
    assert_eq!(checkpoints(&engine).disk().unwrap().name, "a");
    playback_keeps_the_disk_slot(&dir, engine);
}

#[test]
fn a_playback_that_persists_leaves_the_live_continue_slot() {
    live_slot_outlives("playback-persists", PERSISTS);
}

#[test]
fn a_playback_that_discards_leaves_the_live_continue_slot() {
    live_slot_outlives("playback-discards", DISCARDS);
}

fn live_disk_error_outlives(name: &str, acts: &[(u64, Act)]) {
    let dir = fresh_dir(name);
    record_p(&dir, acts);
    not_json(&dir.join("save/checkpoint.json"));
    let engine = boot(playback_host(&dir, acts));
    assert_eq!(
        checkpoints(&engine).disk_error().unwrap().code,
        code::CHECKPOINT_DISK_LOAD_REFUSED
    );
    playback_keeps_the_disk_slot(&dir, engine);
}

#[test]
fn a_playback_that_persists_leaves_the_live_disk_error() {
    live_disk_error_outlives("playback-persists-error", PERSISTS);
}

#[test]
fn a_playback_that_discards_leaves_the_live_disk_error() {
    live_disk_error_outlives("playback-discards-error", DISCARDS);
}

/// The replayed load's path claims nothing of the real file: a save is refused during playback,
/// and the player's own scene saves as before after the return.
#[test]
fn a_playback_past_a_load_leaves_the_scene_files_alone() {
    let dir = fresh_dir("playback-load");
    let next = std::fs::read_to_string(dir.join("next.yaml")).unwrap();
    std::fs::write(dir.join("mine.yaml"), &next).unwrap();
    let load = |engine: &mut Engine, path: &str| {
        engine
            .execute(Command::SceneLoad(SceneLoadParams { path: path.into() }))
            .unwrap();
    };
    let save = |engine: &mut Engine, path: &str| {
        engine
            .execute(Command::SceneSave(SceneSaveParams {
                path: path.into(),
                force: false,
            }))
            .map(|_| ())
            .map_err(|error| error.code.to_string())
    };

    let mut engine = boot(playback_host(&dir, &[]));
    engine
        .world_mut()
        .resource_mut::<RunRecording>()
        .unwrap()
        .start("p");
    trace(&mut engine, 2);
    load(&mut engine, "next.yaml");
    trace(&mut engine, 6);
    engine
        .world_mut()
        .resource_mut::<RunRecording>()
        .unwrap()
        .stop();
    trace(&mut engine, 1);
    drop(engine);

    let mut engine = boot(playback_host(&dir, &[]));
    load(&mut engine, "mine.yaml");
    engine
        .world_mut()
        .resource_mut::<ReplayPlayback>()
        .unwrap()
        .play("p", "mine.yaml");
    trace(&mut engine, 6);
    assert_eq!(engine.playing(), Some("p"), "past the recorded load");
    assert_eq!(save(&mut engine, "next.yaml"), Err("L1405".to_string()));
    assert_eq!(
        std::fs::read_to_string(dir.join("next.yaml")).unwrap(),
        next
    );
    while engine.playing().is_some() {
        engine.advance_live();
    }
    assert_eq!(save(&mut engine, "mine.yaml"), Ok(()));
}

#[test]
fn a_named_file_replaced_after_the_scan_or_our_write_is_kept_once() {
    for saved_first in [false, true] {
        let dir = fresh_dir(&format!("file-replaced-{saved_first}"));
        if !saved_first {
            write_one(&dir);
        }
        let mut engine = boot(persisting(&dir, script(&[])));
        let mut save = || ask(&mut engine, |c| c.persist_file("one", "one"));
        if saved_first {
            save();
            save();
            assert!(backup_contents(&file_path(&dir, "one")).is_empty());
        }
        keeps_one_replaced_file(&file_path(&dir, "one"), &mut save);
    }
}

#[test]
fn discarding_a_replaced_named_file_keeps_it_once() {
    let dir = fresh_dir("file-replaced-discard");
    write_one(&dir);
    let path = file_path(&dir, "one");
    let mut engine = boot(persisting(&dir, script(&[])));
    std::fs::write(&path, b"synced in").unwrap();
    ask(&mut engine, |c| c.discard_file("one"));
    assert!(!path.exists());
    assert_eq!(backup_contents(&path), [b"synced in".to_vec()]);

    ask(&mut engine, |c| c.persist_file("one", "one"));
    std::fs::write(&path, b"synced in again").unwrap();
    ask(&mut engine, |c| c.discard_file("one"));
    assert!(!path.exists());
    assert_eq!(backup_contents(&path), [b"synced in".to_vec()]);
}

/// A new game in an empty slot discards before it writes: what arrived since the start is kept.
#[test]
fn discarding_a_named_file_that_arrived_after_the_start_keeps_it() {
    let dir = fresh_dir("file-late-discard");
    let path = file_path(&dir, "one");
    let mut engine = boot(persisting(&dir, script(&[])));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, b"synced in").unwrap();

    ask(&mut engine, |c| c.discard_file("one"));

    assert!(!path.exists());
    assert_eq!(backup_contents(&path), [b"synced in".to_vec()]);
}

#[test]
fn discarding_a_refused_named_file_keeps_no_copy() {
    let dir = fresh_dir("file-refused-discard");
    write_one(&dir);
    let path = file_path(&dir, "one");
    not_json(&path);
    let mut engine = boot(persisting(&dir, script(&[])));

    ask(&mut engine, |c| c.discard_file("one"));

    assert!(listing(&dir).is_empty());
}

#[test]
fn a_named_file_missing_a_texture_is_refused_and_kept_until_it_is_back() {
    let dir = fresh_dir("file-missing");
    write_hero(&dir);
    let mut first = boot_hero(&dir);
    ask(&mut first, |c| c.persist_file("one", "one"));
    drop(first);

    std::fs::remove_file(dir.join(HERO)).unwrap();
    let path = file_path(&dir, "one");
    let old = std::fs::read(&path).unwrap();
    let mut engine = boot_hero(&dir);
    ask(&mut engine, |c| c.capture("held"));
    let slots = checkpoints(&engine).slots().to_vec();
    let before = snapshot_of(&mut engine)["entities"].clone();
    ask(&mut engine, |c| c.load_file("one"));
    assert_eq!(refused_kind(&engine), RefusalKind::MissingFiles);
    assert_eq!(snapshot_of(&mut engine)["entities"], before);
    assert_eq!(checkpoints(&engine).slots(), slots);
    assert_eq!(std::fs::read(&path).unwrap(), old);
    assert_eq!(listing(&dir), ["one.json"]);
    assert_eq!(row(&engine, "one").refusal, Some(RefusalKind::MissingFiles));
    assert_eq!(
        snapshot_of(&mut engine)["checkpoints"]["last_restore"]["kind"],
        "other"
    );

    write_hero(&dir);
    ask(&mut engine, |c| c.load_file("one"));
    assert!(matches!(
        checkpoints(&engine).last_restore(),
        Some(RestoreOutcome::Restored { .. })
    ));
    assert_eq!(row(&engine, "one").refusal, None);
    assert_eq!(listing(&dir), ["one.json"]);
}

#[test]
fn a_write_over_a_file_refused_for_a_missing_texture_backs_it_up_first() {
    let dir = fresh_dir("file-missing-write");
    write_hero(&dir);
    let mut engine = boot_hero(&dir);
    ask(&mut engine, |c| c.persist_file("one", "one"));
    let path = file_path(&dir, "one");
    let old = std::fs::read(&path).unwrap();
    std::fs::remove_file(dir.join(HERO)).unwrap();
    ask(&mut engine, |c| c.load_file("one"));
    assert_eq!(refused_kind(&engine), RefusalKind::MissingFiles);
    ask(&mut engine, |c| c.persist_file("one", "one"));
    assert_eq!(backup_contents(&path), [old]);
}

/// Restoring from memory asks for no file.
#[test]
fn a_held_slot_restores_without_its_files() {
    let dir = fresh_dir("file-missing-held");
    write_hero(&dir);
    let mut engine = boot_hero(&dir);
    ask(&mut engine, |c| c.capture("held"));
    std::fs::remove_file(dir.join(HERO)).unwrap();
    let snapshot = snapshot_of(&mut engine);
    ask(&mut engine, |c| c.restore("held"));
    assert!(matches!(
        checkpoints(&engine).last_restore(),
        Some(RestoreOutcome::Restored { .. })
    ));
    engine
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .unwrap();
}

const HERO: &str = "art/hero.png";

fn write_hero(dir: &Path) {
    std::fs::create_dir_all(dir.join("art")).unwrap();
    std::fs::write(dir.join(HERO), "stands in").unwrap();
}

/// A persisting boot of a world that draws [`HERO`].
fn boot_hero(dir: &Path) -> Engine {
    let mut engine = persisting(dir, script(&[])).build().expect("boots");
    engine
        .load_inline_scene(
            "format: 1\nname: hub\nseed: 5\nentities:\n  - name: hero\n    components:\n      \
             Transform: {}\n      Sprite:\n        texture: art/hero.png\n",
        )
        .unwrap();
    engine
}

/// Writes file `one` with [`HERO`] there, then boots without loading it, the texture gone at the
/// boot and, with `restored`, back before `act`. Returns the file as it was and the folder.
fn unloaded(
    label: &str,
    gone: bool,
    restored: bool,
    act: impl FnOnce(&mut Checkpoints),
) -> (Vec<u8>, ScratchDir) {
    let dir = fresh_dir(label);
    write_hero(&dir);
    let mut first = boot_hero(&dir);
    ask(&mut first, |c| c.persist_file("one", "one"));
    drop(first);
    let old = std::fs::read(file_path(&dir, "one")).unwrap();
    if gone {
        std::fs::remove_file(dir.join(HERO)).unwrap();
    }
    let mut engine = boot_hero(&dir);
    if restored {
        write_hero(&dir);
    }
    ask(&mut engine, act);
    assert!(checkpoints(&engine).disk_error().is_none(), "{label}");
    (old, dir)
}

#[test]
fn a_named_file_nobody_loaded_that_lacks_a_texture_is_backed_up_before_a_write() {
    let (old, dir) = unloaded("file-unloaded", true, false, |c| {
        c.persist_file("one", "one");
    });
    assert_eq!(backup_contents(&file_path(&dir, "one")), [old]);
}

#[test]
fn a_named_file_nobody_loaded_that_lacks_nothing_is_written_over_without_a_backup() {
    for (label, gone, restored) in [("whole", false, false), ("restored", true, true)] {
        let (_, dir) = unloaded(&format!("file-unloaded-{label}"), gone, restored, |c| {
            c.persist_file("one", "one");
        });
        assert_eq!(listing(&dir), ["one.json"], "{label}");
    }
}

#[test]
fn discarding_a_named_file_nobody_loaded_keeps_no_copy() {
    let (_, dir) = unloaded("file-unloaded-discard", true, false, |c| {
        c.discard_file("one");
    });
    assert!(listing(&dir).is_empty(), "{:?}", listing(&dir));
}

/// The file at `path` as an older build wrote it: no `missing_files` or `head_hash`.
fn make_old_form(path: &Path) {
    let mut text = std::fs::read_to_string(path).unwrap();
    let held = r#""missing_files":[],"#;
    assert!(text.contains(held), "{text}");
    text = text.replacen(held, "", 1);
    let start = text.find(r#""head_hash":""#).expect("a head hash");
    let end = start + text[start..].find(r#"","#).unwrap() + 2;
    text.replace_range(start..end, "");
    std::fs::write(path, text).unwrap();
}

#[test]
fn a_named_file_with_no_list_loads_without_its_texture() {
    let dir = fresh_dir("file-no-list");
    write_hero(&dir);
    let mut first = boot_hero(&dir);
    ask(&mut first, |c| c.persist_file("one", "one"));
    drop(first);
    let path = file_path(&dir, "one");
    make_old_form(&path);
    let old = std::fs::read(&path).unwrap();
    std::fs::remove_file(dir.join(HERO)).unwrap();

    let mut engine = boot_hero(&dir);
    ask(&mut engine, |c| c.load_file("one"));
    assert!(matches!(
        checkpoints(&engine).last_restore(),
        Some(RestoreOutcome::Restored { .. })
    ));

    std::fs::write(&path, old).unwrap();
    let mut engine = boot_hero(&dir);
    ask(&mut engine, |c| c.persist_file("one", "one"));
    assert_eq!(
        listing(&dir),
        ["one.json"],
        "the first write counts no file"
    );
}

#[test]
fn a_named_file_with_no_list_still_needs_its_sequence() {
    let dir = fresh_dir("file-no-list-required");
    let intro = dir.join("intro.yaml");
    let sequence = "format: 1\nkind: sequence\nlength_ticks: 1000\ntracks: {}\n";
    std::fs::write(&intro, sequence).unwrap();
    let boot_cut = || {
        let mut engine = persisting(&dir, script(&[]))
            .sequences()
            .build()
            .expect("boots");
        engine
            .load_inline_scene(
                "format: 1\nname: hub\nseed: 5\nentities:\n  - name: cut\n    components:\n      \
                 SequencePlayer:\n        sequence: intro.yaml\n",
            )
            .unwrap();
        engine
    };
    let mut first = boot_cut();
    ask(&mut first, |c| c.persist_file("one", "one"));
    drop(first);
    let path = file_path(&dir, "one");
    make_old_form(&path);
    let old = std::fs::read(&path).unwrap();
    std::fs::remove_file(&intro).unwrap();

    let mut engine = boot_cut();
    ask(&mut engine, |c| c.load_file("one"));
    assert_eq!(refused_kind(&engine), RefusalKind::MissingFiles);
    assert_eq!(std::fs::read(&path).unwrap(), old);
    assert_eq!(listing(&dir), ["one.json"]);
}

// A restart after a load rebuilds the level as its file is now.

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
struct OldGear {
    hp: u32,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
struct NewGear {
    power: u32,
}

fn drop_gears(world: &mut World, _: &SystemCtx) {
    let geared: Vec<_> = world.query_ids::<(&OldGear,)>().map(|(id, _)| id).collect();
    for id in geared {
        world.despawn(id).unwrap();
    }
}

/// A level of one plain entity and one that the run despawns, whose `Gear` field an update renames.
fn gear_level(field: &str, extra: &str) -> String {
    format!(
        "format: 1\nname: hub\nseed: 5\nentities:\n  - name: a\n    components:\n      \
         Transform: {{}}\n  - name: b\n    components:\n      Gear:\n        {field}: 3\n{extra}"
    )
}

fn geared(dir: &Path, updated: bool) -> Engine {
    let builder = Engine::builder()
        .project_root(dir)
        .persist_profile()
        .checkpoints(CheckpointConfig { max_slots: 2 })
        .checkpoint_disk_drift(DiskDrift::Migrate);
    let builder = if updated {
        builder.components(|registry| registry.register::<NewGear>("Gear").map(drop))
    } else {
        builder
            .components(|registry| registry.register::<OldGear>("Gear").map(drop))
            .system("drop_gears", drop_gears)
    };
    let mut engine = builder.build().expect("boots");
    engine
        .load_inline_scene("format: 1\nname: title\nentities: []\n")
        .unwrap();
    engine
}

#[test]
fn a_restart_after_a_disk_load_rebuilds_the_level_as_its_file_is_now() {
    for (label, continued) in [("restart-continue", true), ("restart-named", false)] {
        let dir = fresh_dir(label);
        std::fs::write(dir.join("hub.yaml"), gear_level("hp", "")).unwrap();
        let mut engine = geared(&dir, false);
        engine
            .execute(Command::SceneLoad(SceneLoadParams {
                path: "hub.yaml".into(),
            }))
            .unwrap();
        engine.advance_live();
        ask(&mut engine, |c| c.capture("a"));
        ask(&mut engine, |c| c.persist("a"));
        ask(&mut engine, |c| c.persist_file("one", "one"));
        drop(engine);

        let third = "  - name: c\n    components:\n      Transform: {}\n";
        std::fs::write(dir.join("hub.yaml"), gear_level("power", third)).unwrap();
        let mut engine = geared(&dir, true);
        if continued {
            ask(&mut engine, |c| c.load_disk());
        } else {
            ask(&mut engine, |c| c.load_file("one"));
        }
        assert_eq!(engine.world().entities().count(), 1, "{label}");
        engine
            .world_mut()
            .resource_mut::<SceneSwitch>()
            .unwrap()
            .restart(Vec::new());
        engine.advance_live();
        assert!(engine.last_transition_error().is_none(), "{label}");
        assert_eq!(engine.world().entities().count(), 3, "{label}");
    }
}

#[test]
fn a_named_file_beside_broken_content_is_refused_and_kept_until_it_is_repaired() {
    for (file, broken, says) in BROKEN_CONTENT {
        let dir = fresh_dir(&format!("file-broken-{}", broken.len()));
        let mut engine = floor_game(&dir);
        ask(&mut engine, |c| c.persist_file("one", "one"));
        let path = file_path(&dir, "one");
        let old = std::fs::read(&path).unwrap();

        std::fs::write(dir.join(file), broken).unwrap();
        ask(&mut engine, |c| c.load_file("one"));
        assert_eq!(refused_kind(&engine), RefusalKind::MissingFiles);
        let Some(RestoreOutcome::Refused { reason, .. }) = checkpoints(&engine).last_restore()
        else {
            panic!("refused");
        };
        assert!(reason.contains(file) && reason.contains(says), "{reason}");
        assert_eq!(std::fs::read(&path).unwrap(), old);
        assert_eq!(listing(&dir), ["one.json"]);
        assert_eq!(row(&engine, "one").refusal, Some(RefusalKind::MissingFiles));

        write_needed(&dir, file);
        ask(&mut engine, |c| c.load_file("one"));
        assert!(matches!(
            checkpoints(&engine).last_restore(),
            Some(RestoreOutcome::Restored { .. })
        ));

        std::fs::write(dir.join(file), broken).unwrap();
        ask(&mut engine, |c| c.load_file("one"));
        ask(&mut engine, |c| c.persist_file("one", "one"));
        assert_eq!(backup_contents(&path), [old]);
    }
}

/// A player's checkpoint whose solver state is damaged: the load is refused and the file's bytes
/// stay beside the others, also after the name is written again.
#[test]
fn a_checkpoint_with_damaged_physics_is_refused_and_kept() {
    let dir = fresh_dir("file-damaged-physics");
    let physical = format!(
        "format: 1\nname: hub\nseed: 5\nphysics:\n  space: free\nentities:\n{}{}",
        entity(
            "floor",
            [0.0, -0.5, 0.0],
            [0.0; 3],
            [10.0, 0.5, 10.0],
            false
        ),
        entity("box", [0.0, 2.0, 0.0], [0.0; 3], [0.5; 3], true),
    );
    let physical_game = |acts| {
        let mut engine = persisting(&dir, script(acts)).build().expect("boots");
        engine.load_inline_scene(&physical).unwrap();
        engine
    };
    trace(&mut physical_game(&[(10, Act::PersistFile("one"))]), 12);
    let file = file_path(&dir, "one");
    edit_file(&file, |value| {
        damage_a_table_row(&mut value["slot"], 2);
        value.as_object_mut().unwrap().remove("body_hash");
    });
    let bytes = std::fs::read(&file).unwrap();

    let mut engine = physical_game(&[(3, Act::LoadFile("one")), (6, Act::PersistFile("one"))]);
    let mut control = physical_game(&[]);
    assert_eq!(trace(&mut engine, 5), trace(&mut control, 5));
    let Some(RestoreOutcome::Refused { reason, .. }) = checkpoints(&engine).last_restore() else {
        panic!("{:?}", checkpoints(&engine).last_restore());
    };
    assert!(reason.contains("damaged"), "{reason}");
    println!("{reason}");
    let kept = |dir: &Path| {
        let name = listing(dir)
            .into_iter()
            .find(|name| name.starts_with("one.json.bak."))
            .expect("the damaged file is kept");
        std::fs::read(dir.join("save/checkpoints").join(name)).unwrap()
    };
    assert!(!file.exists());
    assert_eq!(kept(&dir), bytes);

    trace(&mut engine, 3);
    assert!(file.exists(), "the name is written again");
    assert_eq!(kept(&dir), bytes);
}
