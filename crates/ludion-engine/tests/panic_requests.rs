//! A tick that panics (`L4007`) leaves a half-run world, so what it asked to write or delete is
//! dropped and said once (`L4211`); restores, switches and recording stops stay queued.

use super::checkpoints::SharedSink;
use ludion_core::time::FrameIndex;
use ludion_ecs::{SystemCtx, World};
use ludion_engine::{
    CheckpointConfig, Checkpoints, Engine, EngineBuilder, Name, ReplayPlayback,
    ReplayPlaybackConfig, RestoreOutcome, ResumeOutcome, RunRecording, RunRecordingConfig, RunSave,
    SceneSwitch, replay_with, verify_replay_keyframes,
};
use ludion_protocol::Command;
use ludion_protocol::command::SimStepParams;
use ludion_sim::InputState;
use ludion_testkit::ScratchDir;
use std::ops::ControlFlow;
use std::path::Path;

/// The frame whose tick panics.
const DOOM: u64 = 4;

/// A slot captured by frame 1's tick is stamped with the frame after it.
const OLDER_SLOT: u64 = 2;

const HUB: &str = "format: 1\nname: hub\nseed: 5\nentities:\n  - name: a\n    components:\n      Transform:\n        translation:\n          - 1.0\n          - 2.0\n          - 3.0\n";

const NEXT: &str = "format: 1\nname: arrival\nentities:\n  - name: gate\n    components:\n      Transform:\n        translation:\n          - 4.0\n          - 0.0\n          - 0.0\n";

/// What a game asks on one frame.
type Asks = &'static [(u64, fn(&mut World))];

fn director(asks: Asks) -> impl Fn(&mut World, &SystemCtx) + Send + Sync + 'static {
    move |world, ctx| {
        for (frame, ask) in asks {
            if *frame == ctx.frame.as_u64() {
                ask(world);
            }
        }
    }
}

/// Registered after the director, so what it asked on the frame is already queued.
fn doom(_: &mut World, ctx: &SystemCtx) {
    assert!(ctx.frame.as_u64() != DOOM, "doomed");
}

fn run_save(world: &mut World) -> &mut RunSave {
    world.resource_mut::<RunSave>().unwrap()
}

fn checkpoints(world: &mut World) -> &mut Checkpoints {
    world.resource_mut::<Checkpoints>().unwrap()
}

fn game(dir: &Path, persist: bool, asks: Asks) -> EngineBuilder {
    let builder = Engine::builder()
        .project_root(dir)
        .run_save()
        .checkpoints(CheckpointConfig::default())
        .run_recordings(RunRecordingConfig::default())
        .replay_playback(ReplayPlaybackConfig::default())
        .system("director", director(asks))
        .system("doom", doom);
    match persist {
        true => builder.persist_profile(),
        false => builder,
    }
}

fn boot(dir: &Path, asks: Asks) -> Engine {
    let mut engine = game(dir, true, asks).build().expect("boots");
    engine.load_inline_scene(HUB).unwrap();
    engine
}

fn fresh_dir(name: &str) -> ScratchDir {
    ScratchDir::new(&format!("panic-requests-{name}"))
}

fn run(engine: &mut Engine, ticks: u64) {
    for _ in 0..ticks {
        engine.advance_live();
        assert_eq!(engine.take_system_panic(), None);
    }
}

fn run_to_panic(engine: &mut Engine) {
    let left = DOOM - engine.frame().as_u64();
    run(engine, left);
    engine.advance_live();
    assert!(engine.take_system_panic().is_some(), "frame {DOOM} panics");
}

fn resume_sim(engine: &mut Engine) {
    engine.execute(Command::SimResume).expect("resumes");
    run(engine, 3);
}

/// The messages of every reported `code`.
fn reported(engine: &Engine, code: &str) -> Vec<String> {
    engine
        .reported_diagnostics()
        .entries()
        .iter()
        .filter(|entry| entry.diagnostic.code.as_str() == code)
        .map(|entry| entry.diagnostic.message.clone())
        .collect()
}

fn read(dir: &Path, rel: &str) -> Vec<u8> {
    std::fs::read(dir.join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
}

const SAVES: [&str; 3] = [
    "save/suspend.json",
    "save/checkpoint.json",
    "save/checkpoints/f.json",
];

fn write_all(world: &mut World) {
    run_save(world).suspend();
    let checkpoints = checkpoints(world);
    checkpoints.capture("a");
    checkpoints.persist("a");
    checkpoints.persist_file("f", "as of then");
}

fn delete_all(world: &mut World) {
    run_save(world).discard();
    let checkpoints = checkpoints(world);
    checkpoints.discard("a");
    checkpoints.discard_disk();
    checkpoints.discard_file("f");
    world
        .resource_mut::<ReplayPlayback>()
        .unwrap()
        .delete("old");
}

fn slot_frame(engine: &Engine) -> FrameIndex {
    let checkpoints = engine.world().resource::<Checkpoints>().unwrap();
    checkpoints.slot("a").expect("slot `a` is held").frame
}

#[test]
fn a_panicked_tick_writes_over_no_older_save() {
    let dir = fresh_dir("writes");
    let mut engine = boot(&dir, &[(1, write_all), (DOOM, write_all)]);
    run(&mut engine, 2);
    let older = SAVES.map(|rel| read(&dir, rel));

    run_to_panic(&mut engine);
    resume_sim(&mut engine);

    assert_eq!(SAVES.map(|rel| read(&dir, rel)), older);
    assert_eq!(slot_frame(&engine), FrameIndex::new(OLDER_SLOT));
    let warnings = reported(&engine, "L4211");
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    for named in ["suspend", "`a`", "the disk slot", "`f`"] {
        assert!(warnings[0].contains(named), "{named}: {}", warnings[0]);
    }
}

#[test]
fn a_panicked_tick_deletes_nothing() {
    let dir = fresh_dir("deletes");
    let mut engine = boot(&dir, &[(1, write_all), (DOOM, delete_all)]);
    let replay = engine.run_recording_path("old");
    std::fs::create_dir_all(replay.parent().unwrap()).unwrap();
    std::fs::write(&replay, "kept").unwrap();
    run(&mut engine, 2);
    let older = SAVES.map(|rel| read(&dir, rel));

    run_to_panic(&mut engine);
    resume_sim(&mut engine);

    assert_eq!(SAVES.map(|rel| read(&dir, rel)), older);
    assert_eq!(std::fs::read(&replay).unwrap(), b"kept");
    assert_eq!(slot_frame(&engine), FrameIndex::new(OLDER_SLOT));
    let warnings = reported(&engine, "L4211");
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    for named in ["suspended run", "`a`", "the disk slot", "`f`", "`old`"] {
        assert!(warnings[0].contains(named), "{named}: {}", warnings[0]);
    }
}

fn capture_a(world: &mut World) {
    checkpoints(world).capture("a");
}

fn capture_and_restore_a(world: &mut World) {
    checkpoints(world).capture("a");
    checkpoints(world).restore("a");
}

#[test]
fn a_restore_beside_a_dropped_capture_gets_the_older_slot_and_is_told() {
    let dir = fresh_dir("restore");
    let mut engine = boot(&dir, &[(1, capture_a), (DOOM, capture_and_restore_a)]);

    run_to_panic(&mut engine);
    resume_sim(&mut engine);

    let checkpoints = engine.world().resource::<Checkpoints>().unwrap();
    assert!(
        matches!(
            checkpoints.last_restore(),
            Some(RestoreOutcome::Restored { frame, .. }) if *frame == FrameIndex::new(OLDER_SLOT)
        ),
        "{:?}",
        checkpoints.last_restore()
    );
    let warnings = reported(&engine, "L4211");
    assert!(warnings[0].contains("restore of slot `a`"), "{warnings:?}");
}

fn switch(world: &mut World) {
    let switch = world.resource_mut::<SceneSwitch>().unwrap();
    switch.request("next.yaml".to_string(), "gate".to_string(), Vec::new());
}

#[test]
fn a_switch_asked_on_the_panicked_tick_still_happens() {
    let dir = fresh_dir("switch");
    std::fs::write(dir.join("next.yaml"), NEXT).unwrap();
    let mut engine = boot(&dir, &[(DOOM, switch)]);

    run_to_panic(&mut engine);
    assert_eq!(entity_names(&mut engine), ["a"]);
    resume_sim(&mut engine);

    assert_eq!(entity_names(&mut engine), ["gate"]);
    assert_eq!(reported(&engine, "L4211"), Vec::<String>::new());
}

fn entity_names(engine: &mut Engine) -> Vec<String> {
    let world = engine.world_mut();
    let mut names = world.query::<(&Name,)>();
    names.by_ref().map(|(name,)| name.0.clone()).collect()
}

fn suspend(world: &mut World) {
    run_save(world).suspend();
}

#[test]
fn a_panic_without_requests_says_nothing() {
    let dir = fresh_dir("quiet");
    let mut engine = boot(&dir, &[]);

    run_to_panic(&mut engine);
    resume_sim(&mut engine);

    assert_eq!(reported(&engine, "L4211"), Vec::<String>::new());
}

#[test]
fn a_game_that_asks_again_after_the_resume_is_obeyed() {
    let dir = fresh_dir("again");
    let mut engine = boot(&dir, &[(DOOM, suspend), (DOOM + 2, suspend)]);

    run_to_panic(&mut engine);
    assert!(!dir.join("save/suspend.json").exists());
    resume_sim(&mut engine);

    let pending = engine.world().resource::<RunSave>().unwrap().pending();
    assert_eq!(
        pending.map(|run| run.frame),
        Some(FrameIndex::new(DOOM + 2))
    );
    assert!(dir.join("save/suspend.json").is_file());
    assert_eq!(reported(&engine, "L4211").len(), 1);
}

fn restore_a(world: &mut World) {
    checkpoints(world).restore("a");
}

/// What an earlier good tick asked was served at its own boundary, so the panic takes nothing of it
/// and changes no answer it gave.
#[test]
fn a_panic_leaves_earlier_answers_as_they_were() {
    let dir = fresh_dir("answers");
    let mut engine = boot(&dir, &[(1, write_all), (2, restore_a)]);
    run(&mut engine, DOOM);
    let saves = SAVES.map(|rel| read(&dir, rel));
    let answers = |engine: &Engine| {
        let world = engine.world();
        (
            world
                .resource::<Checkpoints>()
                .unwrap()
                .last_restore()
                .cloned(),
            world.resource::<RunSave>().unwrap().last_resume().cloned(),
        )
    };
    let before = answers(&engine);
    assert!(before.0.is_some(), "frame 2 restored");

    run_to_panic(&mut engine);

    assert_eq!(answers(&engine), before);
    assert_eq!(SAVES.map(|rel| read(&dir, rel)), saves);
}

fn suspend_and_resume(world: &mut World) {
    run_save(world).suspend();
    run_save(world).resume();
}

fn discard_and_resume(world: &mut World) {
    run_save(world).discard();
    run_save(world).resume();
}

#[test]
fn a_resume_beside_a_dropped_request_is_refused_and_the_older_run_stays() {
    let cases: [(&str, Asks, &str); 2] = [
        (
            "beside-suspend",
            &[(1, suspend), (DOOM, suspend_and_resume)],
            "the suspend asked with it",
        ),
        (
            "beside-discard",
            &[(1, suspend), (DOOM, discard_and_resume)],
            "the deletion asked with it",
        ),
    ];
    for (name, asks, why) in cases {
        let dir = fresh_dir(name);
        let mut engine = boot(&dir, asks);
        run(&mut engine, 2);
        let older = read(&dir, "save/suspend.json");

        run_to_panic(&mut engine);
        resume_sim(&mut engine);

        assert_eq!(engine.frame(), FrameIndex::new(DOOM + 4), "{name}");
        assert_eq!(read(&dir, "save/suspend.json"), older, "{name}");
        let run = engine.world().resource::<RunSave>().unwrap();
        assert!(
            matches!(
                run.last_resume(),
                Some(ResumeOutcome::Refused { reason, .. }) if reason.contains(why)
            ),
            "{name}: {:?}",
            run.last_resume()
        );
        assert_eq!(reported(&engine, "L1401").len(), 1, "{name}");
    }
}

/// The suspended run and its backups, by file name.
fn run_files(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let entries = std::fs::read_dir(dir.join("save")).unwrap();
    let mut files: Vec<_> = entries
        .map(|entry| entry.unwrap())
        .map(|entry| {
            (
                entry.file_name().to_string_lossy().into_owned(),
                entry.path(),
            )
        })
        .filter(|(name, _)| name.starts_with("suspend.json"))
        .map(|(name, path)| (name, std::fs::read(path).unwrap()))
        .collect();
    files.sort();
    files
}

fn discard(world: &mut World) {
    run_save(world).discard();
}

#[test]
fn a_discard_asked_again_after_the_refusal_deletes_and_keeps_a_backup() {
    let dir = fresh_dir("discard-again");
    let asks: Asks = &[
        (1, suspend),
        (DOOM, discard_and_resume),
        (DOOM + 2, discard),
    ];
    let mut engine = boot(&dir, asks);
    run(&mut engine, 2);
    let older = read(&dir, "save/suspend.json");

    run_to_panic(&mut engine);
    resume_sim(&mut engine);

    assert!(!dir.join("save/suspend.json").exists());
    assert_eq!(backups(&dir, "save/suspend.json"), [older]);
}

#[test]
fn a_suspend_asked_again_after_the_refusal_backs_the_older_run_up() {
    let dir = fresh_dir("suspend-again");
    let asks: Asks = &[
        (1, suspend),
        (DOOM, suspend_and_resume),
        (DOOM + 2, suspend),
    ];
    let mut engine = boot(&dir, asks);
    run(&mut engine, 2);
    let older = read(&dir, "save/suspend.json");

    run_to_panic(&mut engine);
    resume_sim(&mut engine);

    let files = run_files(&dir);
    let [(newer, now), (backup, kept)] = files.as_slice() else {
        panic!(
            "the run and one backup: {:?}",
            files.iter().map(|f| &f.0).collect::<Vec<_>>()
        );
    };
    assert_eq!(newer, "suspend.json");
    assert_ne!(*now, older);
    assert!(backup.starts_with("suspend.json.bak."), "{backup}");
    assert_eq!(*kept, older);
}

fn persist_and_load_disk(world: &mut World) {
    let checkpoints = checkpoints(world);
    checkpoints.capture("a");
    checkpoints.persist("a");
    checkpoints.load_disk();
}

fn persist_and_load_file(world: &mut World) {
    checkpoints(world).persist_file("f", "newer");
    checkpoints(world).load_file("f");
}

#[test]
fn a_load_beside_a_dropped_write_gets_the_older_file_and_is_told() {
    let cases: [(&str, Asks, &str, &str, &str); 2] = [
        (
            "load-disk",
            &[(1, write_all), (DOOM, persist_and_load_disk)],
            "a",
            "save/checkpoint.json",
            "restore of the disk slot",
        ),
        (
            "load-file",
            &[(1, write_all), (DOOM, persist_and_load_file)],
            "f",
            "save/checkpoints/f.json",
            "restore of checkpoint file `f`",
        ),
    ];
    for (name, asks, loaded, rel, told) in cases {
        let dir = fresh_dir(name);
        let mut engine = boot(&dir, asks);
        run(&mut engine, 2);
        let older = read(&dir, rel);

        run_to_panic(&mut engine);
        resume_sim(&mut engine);

        assert_eq!(read(&dir, rel), older, "{name}");
        let checkpoints = engine.world().resource::<Checkpoints>().unwrap();
        assert!(
            matches!(
                checkpoints.last_restore(),
                Some(RestoreOutcome::Restored { name, frame })
                    if name == loaded && *frame == FrameIndex::new(OLDER_SLOT)
            ),
            "{name}: {:?}",
            checkpoints.last_restore()
        );
        let warnings = reported(&engine, "L4211");
        assert!(warnings[0].contains(told), "{name}: {warnings:?}");
    }
}

fn suspend_and_remove_input(world: &mut World) {
    run_save(world).suspend();
    world.remove_resource::<InputState>();
}

#[test]
fn a_tick_that_removed_the_input_state_drops_its_requests_too() {
    let dir = fresh_dir("input-state");
    let mut engine = boot(&dir, &[(2, suspend_and_remove_input)]);
    run(&mut engine, 2);

    engine.advance_live();
    let fault = engine.take_system_panic().expect("L4007");
    assert_eq!(fault.code.as_str(), "L4007");
    engine.execute(Command::SimResume).expect("resumes");
    // One tick, short of the frame `doom` panics on.
    run(&mut engine, 1);

    assert!(!dir.join("save/suspend.json").exists());
    let warnings = reported(&engine, "L4211");
    assert!(warnings[0].contains("ended in L4007"), "{warnings:?}");
}

/// The contents of every `.bak` of the save file `rel`.
fn backups(dir: &Path, rel: &str) -> Vec<Vec<u8>> {
    let path = dir.join(rel);
    let prefix = format!("{}.bak.", path.file_name().unwrap().to_string_lossy());
    std::fs::read_dir(path.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap())
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(&prefix))
        .map(|entry| std::fs::read(entry.path()).unwrap())
        .collect()
}

/// Runs `asks` through the panic and on to frame `DOOM + 6`, and returns the three saves as they
/// were before the panic.
fn saves_across_a_panic(dir: &Path, asks: Asks) -> (Engine, [Vec<u8>; 3]) {
    let mut engine = boot(dir, asks);
    run(&mut engine, 2);
    let older = SAVES.map(|rel| read(dir, rel));
    run_to_panic(&mut engine);
    resume_sim(&mut engine);
    run(&mut engine, 3);
    (engine, older)
}

#[test]
fn the_first_write_after_a_panic_keeps_each_older_save_once() {
    let dir = fresh_dir("backup-write");
    let asks: Asks = &[(1, write_all), (DOOM + 1, write_all), (DOOM + 2, write_all)];
    let (_engine, older) = saves_across_a_panic(&dir, asks);

    for (rel, older) in SAVES.into_iter().zip(older) {
        assert_ne!(read(&dir, rel), older, "{rel}");
        assert_eq!(backups(&dir, rel), [older], "{rel}");
    }
}

#[test]
fn the_first_delete_after_a_panic_keeps_each_older_save_once() {
    let dir = fresh_dir("backup-delete");
    let asks: Asks = &[
        (1, write_all),
        (DOOM + 1, delete_all),
        (DOOM + 2, write_all),
        (DOOM + 3, delete_all),
    ];
    let (_engine, older) = saves_across_a_panic(&dir, asks);

    for (rel, older) in SAVES.into_iter().zip(older) {
        assert!(!dir.join(rel).exists(), "{rel}");
        assert_eq!(backups(&dir, rel), [older], "{rel}");
    }
}

#[test]
fn a_replaced_world_writes_without_a_backup() {
    let cases: [(&str, Asks); 2] = [
        (
            "after-restore",
            &[(1, write_all), (DOOM + 1, restore_a), (DOOM + 3, write_all)],
        ),
        (
            "after-switch",
            &[(1, write_all), (DOOM + 1, switch), (DOOM + 3, write_all)],
        ),
    ];
    for (name, asks) in cases {
        let dir = fresh_dir(name);
        std::fs::write(dir.join("next.yaml"), NEXT).unwrap();
        let (_engine, older) = saves_across_a_panic(&dir, asks);

        for (rel, older) in SAVES.into_iter().zip(older) {
            assert_ne!(read(&dir, rel), older, "{name} {rel}");
            assert_eq!(backups(&dir, rel), Vec::<Vec<u8>>::new(), "{name} {rel}");
        }
    }
}

#[test]
fn a_run_without_a_panic_makes_no_backup() {
    let dir = fresh_dir("no-backup");
    let mut engine = boot(&dir, &[(1, write_all), (2, write_all), (3, delete_all)]);
    run(&mut engine, DOOM);

    for rel in SAVES {
        assert!(!dir.join(rel).exists(), "{rel}");
        assert_eq!(backups(&dir, rel), Vec::<Vec<u8>>::new(), "{rel}");
    }
}

fn stop_recording(world: &mut World) {
    world.resource_mut::<RunRecording>().unwrap().stop();
}

#[test]
fn a_recording_stop_asked_on_the_panicked_tick_is_served() {
    let dir = fresh_dir("recording");
    let asks: Asks = &[(DOOM, stop_recording)];
    let mut engine = boot(&dir, asks);
    let recording = engine.world_mut().resource_mut::<RunRecording>().unwrap();
    recording.start("run");
    run(&mut engine, 1);

    run_to_panic(&mut engine);
    resume_sim(&mut engine);

    let bytes = std::fs::read(engine.run_recording_path("run")).expect("the stop was served");
    let report = verify_replay_keyframes(game(&dir, false, asks), &bytes, &*dir).expect("drives");
    assert!(report.is_clean(), "{report}");
    assert_eq!(report.reproduced_panics.frames, [FrameIndex::new(DOOM)]);
}

/// A second tick that asked to write, then panicked.
fn capture_then_panic(world: &mut World) {
    capture_a(world);
    panic!("doomed again");
}

#[test]
fn a_restore_still_waiting_after_a_second_panic_is_called_pending() {
    let dir = fresh_dir("two-panics");
    let asks: Asks = &[
        (1, capture_a),
        (DOOM, restore_a),
        (DOOM + 1, capture_then_panic),
    ];
    let mut engine = boot(&dir, asks);

    run_to_panic(&mut engine);
    engine.execute(Command::SimResume).expect("resumes");
    engine.advance_live();
    assert!(engine.take_system_panic().is_some());

    let warnings = reported(&engine, "L4211");
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(
        warnings[0].contains("the pending restore of slot `a`"),
        "{warnings:?}"
    );
}

/// Makes the world unlike the one saved on frame 1.
fn rename(world: &mut World) {
    for (name,) in world.query::<(&mut Name,)>() {
        name.0 = "later".to_string();
    }
}

fn save_disk(world: &mut World) {
    let checkpoints = checkpoints(world);
    checkpoints.capture("a");
    checkpoints.persist("a");
}

fn save_file(world: &mut World) {
    checkpoints(world).persist_file("f", "as of then");
}

fn resume(world: &mut World) {
    run_save(world).resume();
}

fn load_disk(world: &mut World) {
    checkpoints(world).load_disk();
}

fn load_file(world: &mut World) {
    checkpoints(world).load_file("f");
}

/// `asks` saves on frame 1, changes the world on frame 2, asks for the save back on the tick that
/// panics, and writes over it on the next; `rel` is the file that write would replace.
fn assert_kept_request_reads_the_good_save(name: &str, asks: Asks, rel: Option<&str>) -> Engine {
    let dir = fresh_dir(name);
    let mut engine = boot(&dir, asks);
    run(&mut engine, 2);
    let older = rel.map(|rel| read(&dir, rel));
    run(&mut engine, 1);
    assert_eq!(entity_names(&mut engine), ["later"]);

    run_to_panic(&mut engine);
    engine.execute(Command::SimResume).expect("resumes");
    run(&mut engine, 1);

    assert_eq!(entity_names(&mut engine), ["a"], "the good world");
    assert_eq!(rel.map(|rel| read(&dir, rel)), older);
    assert_eq!(reported(&engine, "L1401"), Vec::<String>::new());
    engine
}

fn assert_named_kept(engine: &Engine) {
    let warnings = reported(engine, "L4211");
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("kept from"), "{warnings:?}");
}

#[test]
fn a_kept_resume_reads_the_good_run_and_its_tick_writes_nothing() {
    const ASKS: Asks = &[
        (1, suspend),
        (2, rename),
        (DOOM, resume),
        (DOOM + 1, suspend),
    ];
    assert_kept_request_reads_the_good_save("kept-resume", ASKS, None);
}

#[test]
fn a_kept_load_disk_reads_the_good_slot_and_its_tick_writes_nothing() {
    const ASKS: Asks = &[
        (1, save_disk),
        (2, rename),
        (DOOM, load_disk),
        (DOOM + 1, save_disk),
    ];
    let engine =
        assert_kept_request_reads_the_good_save("kept-disk", ASKS, Some("save/checkpoint.json"));
    assert_named_kept(&engine);
}

#[test]
fn a_kept_load_file_reads_the_good_file_and_its_tick_writes_nothing() {
    const ASKS: Asks = &[
        (1, save_file),
        (2, rename),
        (DOOM, load_file),
        (DOOM + 1, save_file),
    ];
    let engine =
        assert_kept_request_reads_the_good_save("kept-file", ASKS, Some("save/checkpoints/f.json"));
    assert_named_kept(&engine);
}

#[test]
fn a_kept_restore_reads_the_good_slot_and_its_tick_writes_nothing() {
    const ASKS: Asks = &[
        (1, capture_a),
        (2, rename),
        (DOOM, restore_a),
        (DOOM + 1, capture_a),
    ];
    let engine = assert_kept_request_reads_the_good_save("kept-restore", ASKS, None);
    assert_named_kept(&engine);
}

#[test]
fn the_tick_after_a_served_restore_writes_again() {
    let dir = fresh_dir("after-served");
    let asks: Asks = &[
        (1, capture_a),
        (DOOM, restore_a),
        (DOOM + 1, capture_a),
        (DOOM + 2, capture_a),
    ];
    let mut engine = boot(&dir, asks);

    run_to_panic(&mut engine);
    resume_sim(&mut engine);

    assert_eq!(slot_frame(&engine), FrameIndex::new(DOOM + 3));
}

#[test]
fn a_restore_asked_again_stays_kept_and_its_tick_writes_nothing() {
    let dir = fresh_dir("asked-again");
    let asks: Asks = &[
        (1, capture_a),
        (DOOM, restore_a),
        (DOOM + 1, capture_and_restore_a),
    ];
    let mut engine = boot(&dir, asks);

    run_to_panic(&mut engine);
    resume_sim(&mut engine);

    assert_eq!(slot_frame(&engine), FrameIndex::new(OLDER_SLOT));
    assert_eq!(reported(&engine, "L4211").len(), 1);
}

fn resume_and_suspend(world: &mut World) {
    resume(world);
    suspend(world);
}

#[test]
fn a_resume_asked_again_reads_the_good_run() {
    const ASKS: Asks = &[
        (1, suspend),
        (2, rename),
        (DOOM, resume),
        (DOOM + 1, resume_and_suspend),
    ];
    let dir = fresh_dir("resume-again");
    let mut engine = boot(&dir, ASKS);
    run(&mut engine, 3);

    run_to_panic(&mut engine);
    engine.execute(Command::SimResume).expect("resumes");
    run(&mut engine, 1);

    assert_eq!(entity_names(&mut engine), ["a"]);
}

/// Without persistence a resume loads nothing, so the list of the loaded world keeps the warning.
#[test]
fn a_kept_resume_is_named_in_the_warning() {
    let dir = fresh_dir("resume-warning");
    let asks: Asks = &[(DOOM, resume), (DOOM + 1, suspend)];
    let mut engine = game(&dir, false, asks).build().expect("boots");
    engine.load_inline_scene(HUB).unwrap();

    run_to_panic(&mut engine);
    resume_sim(&mut engine);

    let warnings = reported(&engine, "L4211");
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("kept from"), "{warnings:?}");
}

#[test]
fn a_kept_switch_lets_the_next_suspend_through() {
    let dir = fresh_dir("switch-suspend");
    std::fs::write(dir.join("next.yaml"), NEXT).unwrap();
    let mut engine = boot(&dir, &[(DOOM, switch), (DOOM + 1, suspend)]);

    run_to_panic(&mut engine);
    resume_sim(&mut engine);

    assert!(dir.join("save/suspend.json").is_file());
    assert_eq!(reported(&engine, "L4211"), Vec::<String>::new());
}

/// Records `asks` through its panic and replays it, comparing the hash of every frame.
fn assert_replay_matches(name: &str, asks: Asks) {
    let dir = fresh_dir(name);
    let replay_dir = fresh_dir(&format!("{name}-copy"));
    let sink = SharedSink::default();
    let mut engine = boot(&dir, asks);
    engine.set_recording(sink.clone()).expect("recording arms");
    let mut live = vec![(engine.frame(), engine.world_hash().unwrap())];
    for _ in 0..DOOM + 4 {
        let step = SimStepParams {
            ticks: 1,
            hash: false,
        };
        let _ = engine.execute(Command::SimStep(step));
        live.push((engine.frame(), engine.world_hash().unwrap()));
    }
    engine.stop_recording().expect("the recording closes");
    assert_eq!(reported(&engine, "L4211").len(), 1);
    let bytes = sink.0.lock().unwrap().clone();

    let mut replayed = Vec::new();
    replay_with(
        game(&replay_dir, false, asks),
        &bytes,
        &*replay_dir,
        |engine, frame| {
            replayed.push((frame, engine.world_hash().unwrap()));
            Ok(ControlFlow::Continue(()))
        },
    )
    .unwrap();
    assert_eq!(replayed, live);
}

#[test]
fn a_replay_of_dropped_requests_matches_the_live_run() {
    fn ask_everything(world: &mut World) {
        capture_a(world);
        checkpoints(world).capture("b");
        suspend_and_resume(world);
    }
    assert_replay_matches("replay-dropped", &[(1, capture_a), (DOOM, ask_everything)]);
}

#[test]
fn a_replay_of_a_kept_restore_matches_the_live_run() {
    fn capture_both(world: &mut World) {
        capture_a(world);
        checkpoints(world).capture("b");
    }
    let asks: Asks = &[(1, capture_a), (DOOM, restore_a), (DOOM + 1, capture_both)];
    assert_replay_matches("replay-kept", asks);
}
