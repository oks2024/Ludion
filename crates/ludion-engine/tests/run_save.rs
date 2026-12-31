//! Run-save suspend tests: `EngineBuilder::run_save` installs a `RunSave` resource; a system's
//! `suspend()` is drained at the frame boundary into a frame-stamped log and — only in a persisting
//! host — written crash-durably to `save/suspend.json` as an envelope around the `engine.snapshot`
//! document, stamped with the build.

use super::checkpoints::SharedSink;
use super::physics_snapshot::{damage_a_table_row, entity};
use ludion_core::time::FrameIndex;
use ludion_ecs::{SystemCtx, World};
use ludion_engine::{
    CheckpointConfig, Checkpoints, DiskDrift, Engine, EngineBuilder, Profile, RunSave,
    RunSaveRequest, SceneSwitch, SuspendInfo, replay_with,
};
use ludion_protocol::{Command, ResponseBody};
use ludion_spatial::Collider;
use ludion_testkit::ScratchDir;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Serialize, Deserialize, JsonSchema, Default, Clone, Debug, PartialEq)]
struct Save {
    runs: u32,
}

/// A scene with a `name:` so the envelope's `scene` is checked.
const HUB: &str = "format: 1\nname: hub\nseed: 5\nentities:\n  - name: a\n    components:\n      Transform:\n        translation:\n          - 1.0\n          - 2.0\n          - 3.0\n";

/// The switch target, with the anchor a switch needs.
const NEXT: &str = "format: 1\nname: arrival\nentities:\n  - name: gate\n    components:\n      Transform:\n        translation:\n          - 4.0\n          - 0.0\n          - 0.0\n";

fn fresh_dir(name: &str) -> ScratchDir {
    ScratchDir::new(&format!("runsave-{name}"))
}

fn write(root: &Path, rel: &str, contents: &str) {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, contents).unwrap();
}

/// Suspends on frame 2 only.
fn suspend_on_two(world: &mut World, ctx: &SystemCtx) {
    if ctx.frame.as_u64() == 2
        && let Some(run) = world.resource_mut::<RunSave>()
    {
        run.suspend();
    }
}

fn suspend_every_frame(world: &mut World, _ctx: &SystemCtx) {
    if let Some(run) = world.resource_mut::<RunSave>() {
        run.suspend();
    }
}

fn discard_then_suspend(world: &mut World, ctx: &SystemCtx) {
    if ctx.frame.as_u64() == 1
        && let Some(run) = world.resource_mut::<RunSave>()
    {
        // Called suspend-first on purpose: the drain order is discard, then suspend.
        run.suspend();
        run.discard();
    }
}

fn save_suspend_and_switch(world: &mut World, ctx: &SystemCtx) {
    if ctx.frame.as_u64() != 1 {
        return;
    }
    if let Some(profile) = world.resource_mut::<Profile<Save>>() {
        profile.get_mut().runs += 1;
        profile.save();
    }
    if let Some(run) = world.resource_mut::<RunSave>() {
        run.suspend();
    }
    if let Some(switch) = world.resource_mut::<SceneSwitch>() {
        switch.request("next.yaml".to_string(), "gate".to_string(), Vec::new());
    }
}

fn game(dir: &Path, persist: bool) -> EngineBuilder {
    let mut builder = Engine::builder()
        .profile::<Save>()
        .run_save()
        .project_root(dir);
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

fn read_envelope(dir: &Path) -> Value {
    let text = std::fs::read_to_string(dir.join("save/suspend.json")).unwrap();
    serde_json::from_str(&text).unwrap()
}

fn pending(engine: &Engine) -> Option<SuspendInfo> {
    engine
        .world()
        .resource::<RunSave>()
        .unwrap()
        .pending()
        .cloned()
}

fn snapshot_of(engine: &mut Engine) -> Value {
    match engine.execute(Command::EngineSnapshot).unwrap().body {
        ResponseBody::Snapshot { snapshot } => snapshot,
        other => panic!("expected a snapshot, got {other:?}"),
    }
}

#[test]
fn a_suspend_request_is_logged_and_writes_nothing_without_persistence() {
    let dir = fresh_dir("no-persist");
    let mut engine = boot(game(&dir, false).system("suspend", suspend_on_two));
    for _ in 0..4 {
        engine.advance_live();
    }

    let log = engine.run_save_log();
    assert_eq!(log.len(), 1, "{log:?}");
    assert_eq!(log[0].frame, FrameIndex::new(2));
    assert_eq!(log[0].request, RunSaveRequest::Suspend);
    let info = pending(&engine).expect("pending reflects the request");
    assert_eq!(info.frame, FrameIndex::new(2));
    assert_eq!(info.scene.as_deref(), Some("hub"));
    assert!(!dir.join("save").exists(), "no IO without persistence");
    assert!(engine.run_save_error().is_none());
}

#[test]
fn a_persisting_suspend_writes_the_envelope() {
    let dir = fresh_dir("envelope");
    let mut engine = boot(game(&dir, true).system("suspend", suspend_on_two));
    for _ in 0..3 {
        engine.advance_live();
    }
    // Frame 2 has been drained; nothing has run since, so a direct snapshot sees the same world.
    let direct = snapshot_of(&mut engine);

    let file = read_envelope(&dir);
    assert_eq!(file["format"], 1);
    assert_eq!(file["scene"], "hub");
    // The envelope carries the request frame; the snapshot is taken after the counter advanced.
    assert_eq!(file["frame"], 2);
    assert_eq!(file["snapshot"]["frame"], direct["frame"]);
    assert_eq!(file["snapshot"]["scene_name"], "hub");
    assert_eq!(file["snapshot"]["entities"], direct["entities"]);
    assert_eq!(file["snapshot"]["seed"], direct["seed"]);
    assert!(
        file["snapshot"].get("build").is_none(),
        "the stamp stays in the envelope"
    );
    let info = pending(&engine).unwrap();
    assert_eq!(
        file["build"]["engine_version"],
        info.saved_at_build.engine_version
    );
    assert_eq!(
        file["build"]["game_schema"],
        serde_json::to_value(info.saved_at_build.game_schema).unwrap()
    );
    assert!(engine.run_save_error().is_none());
}

#[test]
fn pending_reads_the_file_at_boot_and_discard_deletes_it() {
    let dir = fresh_dir("pending");
    {
        let mut a = boot(game(&dir, true).system("suspend", suspend_on_two));
        for _ in 0..3 {
            a.advance_live();
        }
    }
    let written = read_envelope(&dir);

    // A non-persisting boot sees nothing and leaves the file.
    let c = boot(game(&dir, false));
    assert!(pending(&c).is_none());
    assert!(dir.join("save/suspend.json").exists());

    let mut b = boot(
        game(&dir, true).system("discard", |world: &mut World, ctx: &SystemCtx| {
            if ctx.frame.as_u64() == 0
                && let Some(run) = world.resource_mut::<RunSave>()
            {
                run.discard();
            }
        }),
    );
    let info = pending(&b).expect("B reads A's file");
    assert_eq!(info.frame, FrameIndex::new(2));
    assert_eq!(info.scene.as_deref(), Some("hub"));
    assert_eq!(
        serde_json::to_value(info.saved_at_build.game_schema).unwrap(),
        written["build"]["game_schema"]
    );

    b.advance_live();
    assert!(!dir.join("save/suspend.json").exists());
    assert!(pending(&b).is_none());
    assert_eq!(b.run_save_log()[0].request, RunSaveRequest::Discard);
}

#[test]
fn a_suspend_io_failure_surfaces_l1400_and_keeps_the_previous_file() {
    let dir = fresh_dir("io-fail");
    let mut engine = boot(game(&dir, true).system("suspend", suspend_every_frame));
    engine.advance_live();
    assert!(engine.run_save_error().is_none());
    let before = std::fs::read(dir.join("save/suspend.json")).unwrap();

    // Make the temp-sibling creation fail: `save` becomes a file, so nothing can be staged beside
    // the target. Move the whole directory aside to keep the earlier bytes comparable.
    std::fs::rename(dir.join("save"), dir.join("save-old")).unwrap();
    std::fs::write(dir.join("save"), "not a directory").unwrap();

    assert!(engine.advance_live(), "the sim keeps ticking");
    let error = engine.run_save_error().expect("surfaced");
    assert_eq!(error.code.as_str(), "L1400");
    assert_eq!(
        engine.run_save_log().len(),
        2,
        "the request is still logged"
    );
    assert_eq!(
        std::fs::read(dir.join("save-old/suspend.json")).unwrap(),
        before
    );
    engine.advance_live();
    assert_eq!(engine.frame().as_u64(), 3);
}

fn other_pid() -> u32 {
    std::process::id() + 1
}

#[test]
fn a_persisting_boot_sweeps_foreign_suspend_temps_only() {
    let dir = fresh_dir("sweep-on");
    let foreign = format!("save/.suspend.json.{}.0.tmp", other_pid());
    let own = format!("save/.suspend.json.{}.0.tmp", std::process::id());
    write(&dir, &foreign, "debris");
    write(&dir, &own, "own");
    super::player_profile::age(&dir.join(&foreign));
    boot(game(&dir, true));
    assert!(!dir.join(&foreign).exists());
    assert!(dir.join(&own).exists());
}

#[test]
fn a_non_persisting_boot_leaves_suspend_temps_alone() {
    let dir = fresh_dir("sweep-off");
    let foreign = format!("save/.suspend.json.{}.0.tmp", other_pid());
    write(&dir, &foreign, "debris");
    boot(game(&dir, false));
    assert!(dir.join(&foreign).exists());
}

#[test]
fn save_suspend_and_switch_in_one_frame_all_land() {
    let dir = fresh_dir("switch");
    write(&dir, "next.yaml", NEXT);
    let mut engine = boot(game(&dir, true).system("all", save_suspend_and_switch));
    for _ in 0..4 {
        engine.advance_live();
    }

    assert!(engine.last_transition_error().is_none());
    assert_eq!(engine.profile_save_log().len(), 1);
    assert_eq!(engine.profile_save_log()[0].frame, FrameIndex::new(1));
    assert_eq!(engine.run_save_log().len(), 1);
    assert_eq!(engine.run_save_log()[0].frame, FrameIndex::new(1));

    let file = read_envelope(&dir);
    assert_eq!(
        file["snapshot"]["scene_name"], "hub",
        "the departing scene is what was written"
    );
    assert_eq!(snapshot_of(&mut engine)["scene_name"], "arrival");
    let info = pending(&engine).expect("the arriving world's RunSave reports the new pending");
    assert_eq!(info.scene.as_deref(), Some("hub"));
    assert_eq!(info.frame, FrameIndex::new(1));
}

#[test]
fn discard_then_suspend_in_one_frame_leaves_the_new_file() {
    let dir = fresh_dir("discard-suspend");
    write(
        &dir,
        "save/suspend.json",
        "{\"format\":1,\"build\":{\"engine_version\":\"x\",\"game_schema\":\"0000000000000000\"},\"frame\":99,\"snapshot\":{}}\n",
    );
    let mut engine = boot(game(&dir, true).system("both", discard_then_suspend));
    engine.advance_live();
    engine.advance_live();

    let log: Vec<_> = engine.run_save_log().iter().map(|e| e.request).collect();
    assert_eq!(log, [RunSaveRequest::Discard, RunSaveRequest::Suspend]);
    let file = read_envelope(&dir);
    assert_eq!(file["frame"], 1, "the new run's file, not the old one");
    assert_eq!(pending(&engine).unwrap().frame, FrameIndex::new(1));
}

#[test]
fn a_suspend_does_not_move_the_world_hash() {
    let trace = |suspending: bool| {
        let dir = fresh_dir(if suspending { "hash-on" } else { "hash-off" });
        let mut builder = game(&dir, suspending);
        if suspending {
            builder = builder.system("suspend", suspend_every_frame);
        }
        let mut engine = boot(builder);
        (0..40)
            .map(|_| {
                engine.advance_live();
                engine.world_hash().unwrap().as_u64()
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(trace(false), trace(true));
}

// --- resume -------------------------------------------------------------------------------------

use ludion_core::rng::DeterministicRng;
use ludion_engine::ResumeOutcome;
use ludion_protocol::command::{
    AssetReloadParams, CheckpointNameParams, InputInjectParams, SceneLoadParams,
};
use ludion_sim::{InputState, Key};
use serde_json::json;

/// A component whose value depends on the RNG and on input edges, so a wrong resume diverges.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
struct Tally {
    sum: u64,
    edges: u32,
    held: u32,
}

const TALLY_HUB: &str = "format: 1\nname: hub\nseed: 5\nentities:\n  - name: t\n    components:\n      Tally:\n        sum: 0\n        edges: 0\n        held: 0\n";

/// Frame at which the suspending run requests the save; the snapshot lands at the next frame.
const SUSPEND_FRAME: u64 = 5;

fn tally(world: &mut World, _ctx: &SystemCtx) {
    let roll = world
        .resource_mut::<DeterministicRng>()
        .map(DeterministicRng::next_u32)
        .unwrap_or(0);
    let (held, edge) = {
        let input = world.resource::<InputState>().unwrap();
        (input.is_held(Key::W), input.was_pressed(Key::W))
    };
    let ids: Vec<_> = world.entities().collect();
    for id in ids {
        if let Ok(Some(t)) = world.get_mut::<Tally>(id) {
            t.sum = t.sum.wrapping_add(u64::from(roll));
            t.edges += u32::from(edge);
            t.held += u32::from(held);
        }
    }
}

fn suspend_at_five(world: &mut World, ctx: &SystemCtx) {
    if ctx.frame.as_u64() == SUSPEND_FRAME
        && let Some(run) = world.resource_mut::<RunSave>()
    {
        run.suspend();
    }
}

fn tally_game(dir: &Path, persist: bool) -> EngineBuilder {
    game(dir, persist)
        .components(|registry| {
            registry.register::<Tally>("Tally")?;
            Ok(())
        })
        .system("tally", tally)
}

pub(super) fn boot_tally(builder: EngineBuilder) -> Engine {
    let mut engine = builder.build().expect("boots");
    engine.load_inline_scene(TALLY_HUB).unwrap();
    engine
}

fn inject(engine: &mut Engine, frame: Option<u64>, kind: &str) {
    engine
        .execute(Command::InputInject(InputInjectParams {
            frame: frame.map(FrameIndex::new),
            event: json!({ "kind": kind, "key": "W" }),
        }))
        .unwrap();
}

fn request_resume(engine: &mut Engine) {
    engine
        .world_mut()
        .resource_mut::<RunSave>()
        .unwrap()
        .resume();
}

fn last_resume(engine: &Engine) -> Option<ResumeOutcome> {
    engine
        .world()
        .resource::<RunSave>()
        .unwrap()
        .last_resume()
        .cloned()
}

fn backups(dir: &Path) -> usize {
    std::fs::read_dir(dir.join("save"))
        .unwrap()
        .filter(|entry| {
            entry
                .as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("suspend.json.bak.")
        })
        .count()
}

/// Runs the suspending game to the frame after `SUSPEND_FRAME`; `hold` leaves W down across it.
fn suspended_run(dir: &Path, hold: bool) -> Engine {
    let mut a = boot_tally(tally_game(dir, true).system("suspend", suspend_at_five));
    inject(&mut a, Some(1), "key_down");
    if !hold {
        inject(&mut a, Some(3), "key_up");
    }
    for _ in 0..=SUSPEND_FRAME {
        a.advance_live();
    }
    a
}

#[test]
fn a_resumed_run_continues_the_uninterrupted_trace() {
    let dir = fresh_dir("resume-trace");
    let mut a = suspended_run(&dir, false);

    let u_dir = fresh_dir("resume-trace-u");
    let mut u = boot_tally(tally_game(&u_dir, false));
    inject(&mut u, Some(1), "key_down");
    inject(&mut u, Some(3), "key_up");
    for _ in 0..=SUSPEND_FRAME {
        u.advance_live();
    }
    assert_eq!(a.world_hash().unwrap(), u.world_hash().unwrap());

    let mut b = boot_tally(tally_game(&dir, true));
    for _ in 0..3 {
        b.advance_live();
    }
    request_resume(&mut b);
    b.advance_live();
    let n1 = SUSPEND_FRAME + 1;
    assert_eq!(b.frame().as_u64(), n1);
    assert_eq!(b.world_hash().unwrap(), u.world_hash().unwrap());
    assert_eq!(
        last_resume(&b),
        Some(ResumeOutcome::Resumed {
            frame: FrameIndex::new(n1)
        })
    );
    assert_eq!(
        b.run_save_log().back().unwrap().request,
        RunSaveRequest::Resume
    );
    assert!(b.run_save_error().is_none());

    for engine in [&mut b, &mut u] {
        inject(engine, Some(10), "key_down");
        inject(engine, Some(200), "key_up");
    }
    for tick in 0..300 {
        b.advance_live();
        u.advance_live();
        assert_eq!(
            b.world_hash().unwrap(),
            u.world_hash().unwrap(),
            "diverged {tick} ticks after the resume"
        );
    }
}

#[test]
fn one_suspend_gives_one_resume() {
    let dir = fresh_dir("resume-once");
    suspended_run(&dir, false);

    let mut b = boot_tally(tally_game(&dir, true));
    assert!(pending(&b).is_some());
    request_resume(&mut b);
    b.advance_live();
    assert!(!dir.join("save/suspend.json").exists());
    assert!(pending(&b).is_none());

    let c = boot_tally(tally_game(&dir, true));
    assert!(pending(&c).is_none());

    request_resume(&mut b);
    b.advance_live();
    assert!(matches!(
        last_resume(&b),
        Some(ResumeOutcome::Refused {
            kind: ludion_engine::RefusalKind::Unreadable,
            ..
        })
    ));
    assert_eq!(b.run_save_error().unwrap().code.as_str(), "L1401");
    assert_eq!(backups(&dir), 0, "there was no file to back up");
}

#[test]
fn held_input_is_clear_after_resume() {
    let dir = fresh_dir("resume-input");
    let a = suspended_run(&dir, true);
    assert!(a.world().resource::<InputState>().unwrap().is_held(Key::W));

    let mut b = boot_tally(tally_game(&dir, true));
    request_resume(&mut b);
    b.advance_live();
    let idle = b.world().resource::<InputState>().unwrap();
    assert!(!idle.is_held(Key::W) && !idle.was_pressed(Key::W));

    inject(&mut b, None, "key_down");
    b.advance_live();
    let input = b.world().resource::<InputState>().unwrap();
    assert!(input.is_held(Key::W) && input.was_pressed(Key::W));
    let edges: u32 = b
        .world()
        .entities()
        .filter_map(|id| b.world().get::<Tally>(id).ok().flatten().map(|t| t.edges))
        .sum();
    assert_eq!(
        edges, 2,
        "A's own press, then the fresh one after the resume"
    );
}

/// Boots B with a refusal-causing file already in place and checks every refusal invariant against
/// a twin that never asked to resume.
fn assert_refused(dir: &Path, reason_has: &str, mut b: Engine) {
    let twin_dir = fresh_dir("resume-twin");
    let mut twin = boot_tally(tally_game(&twin_dir, false));
    for _ in 0..3 {
        b.advance_live();
        twin.advance_live();
    }
    request_resume(&mut b);
    b.advance_live();
    twin.advance_live();

    let Some(ResumeOutcome::Refused { reason, .. }) = last_resume(&b) else {
        panic!("expected a refusal, got {:?}", last_resume(&b));
    };
    assert!(reason.contains(reason_has), "{reason}");
    assert_eq!(b.run_save_error().unwrap().code.as_str(), "L1401");
    assert!(!dir.join("save/suspend.json").exists());
    assert_eq!(backups(dir), 1);
    assert!(pending(&b).is_none());
    assert_eq!(b.frame(), twin.frame());
    assert_eq!(b.world_hash().unwrap(), twin.world_hash().unwrap());
}

#[test]
fn a_changed_component_schema_refuses_with_l1401_and_keeps_the_file() {
    #[derive(Serialize, Deserialize, JsonSchema, Clone)]
    struct Gear {
        hp: u32,
    }
    #[derive(Serialize, Deserialize, JsonSchema, Clone)]
    struct WiderGear {
        hp: u32,
        mana: u32,
    }

    let dir = fresh_dir("resume-schema");
    let mut a = boot_tally(
        tally_game(&dir, true)
            .components(|registry| {
                registry.register::<Gear>("Gear")?;
                Ok(())
            })
            .system("suspend", suspend_at_five),
    );
    for _ in 0..=SUSPEND_FRAME {
        a.advance_live();
    }
    let kept = std::fs::read(dir.join("save/suspend.json")).unwrap();

    let wider = |drift: Option<DiskDrift>| {
        let mut builder = tally_game(&dir, true).components(|registry| {
            registry.register::<WiderGear>("Gear")?;
            Ok(())
        });
        if let Some(drift) = drift {
            builder = builder.checkpoint_disk_drift(drift);
        }
        boot_tally(builder)
    };
    let mut b = wider(Some(DiskDrift::Refuse));
    for _ in 0..3 {
        b.advance_live();
    }
    request_resume(&mut b);
    b.advance_live();

    let Some(ResumeOutcome::Refused { reason, .. }) = last_resume(&b) else {
        panic!("expected a refusal, got {:?}", last_resume(&b));
    };
    assert!(
        reason.contains("the game's `Gear` changed since"),
        "{reason}"
    );
    assert_eq!(b.run_save_error().unwrap().code.as_str(), "L1401");
    assert_eq!(std::fs::read(dir.join("save/suspend.json")).unwrap(), kept);
    assert_eq!(backups(&dir), 0);
    assert!(pending(&b).is_some());

    b.world_mut().resource_mut::<RunSave>().unwrap().suspend();
    b.advance_live();
    assert_eq!(
        backups(&dir),
        1,
        "the run no build loaded is moved aside first"
    );

    // The scene holds no `Gear`, so a game that says nothing loses nothing and resumes.
    drop(b);
    std::fs::write(dir.join("save/suspend.json"), &kept).unwrap();
    let mut c = wider(None);
    request_resume(&mut c);
    c.advance_live();
    assert!(
        matches!(last_resume(&c), Some(ResumeOutcome::Resumed { .. })),
        "{:?}",
        last_resume(&c)
    );
}

#[test]
fn a_suspend_file_without_component_hashes_resumes() {
    let dir = fresh_dir("resume-no-components");
    let mut a = boot_tally(tally_game(&dir, true).system("suspend", suspend_at_five));
    for _ in 0..=SUSPEND_FRAME {
        a.advance_live();
    }
    let mut envelope = read_envelope(&dir);
    let build = envelope["build"].as_object_mut().unwrap();
    assert!(build.remove("components").is_some());
    write(&dir, "save/suspend.json", &envelope.to_string());

    let mut b = boot_tally(tally_game(&dir, true));
    request_resume(&mut b);
    b.advance_live();
    assert!(
        matches!(last_resume(&b), Some(ResumeOutcome::Resumed { .. })),
        "{:?}",
        last_resume(&b)
    );
}

#[test]
fn a_garbled_file_is_refused_and_backed_up() {
    let dir = fresh_dir("resume-garbled");
    write(&dir, "save/suspend.json", "{ not json");
    let b = boot_tally(tally_game(&dir, true));
    assert_refused(&dir, "unreadable", b);
}

#[test]
fn a_non_persisting_resume_only_logs() {
    let dir = fresh_dir("resume-log");
    let mut b = boot_tally(tally_game(&dir, false));
    let twin_dir = fresh_dir("resume-log-twin");
    let mut twin = boot_tally(tally_game(&twin_dir, false));
    for _ in 0..3 {
        b.advance_live();
        twin.advance_live();
    }
    request_resume(&mut b);
    b.advance_live();
    twin.advance_live();
    assert_eq!(
        b.run_save_log().back().unwrap().request,
        RunSaveRequest::Resume
    );
    assert_eq!(b.world_hash().unwrap(), twin.world_hash().unwrap());
    assert_eq!(last_resume(&b), None);
    assert!(!dir.join("save").exists());
}

// --- the host's pacing and the consumed file ------------------------------------------------------

use ludion_protocol::command::SimStepParams;
use ludion_sim::RunState;

fn resume_on_two(world: &mut World, ctx: &SystemCtx) {
    if ctx.frame.as_u64() == 2
        && let Some(run) = world.resource_mut::<RunSave>()
    {
        run.resume();
    }
}

fn sim_step(engine: &mut Engine, ticks: u64) {
    engine
        .execute(Command::SimStep(SimStepParams { ticks, hash: false }))
        .unwrap();
}

#[test]
fn a_resume_inside_sim_step_keeps_the_host_paused() {
    let dir = fresh_dir("resume-paused");
    suspended_run(&dir, false);

    let mut b = boot_tally(tally_game(&dir, true).system("resume", resume_on_two));
    b.execute(Command::SimPause).unwrap();
    sim_step(&mut b, 5);

    // Ticks 0..=2 ran before the resume rewound to the suspended frame; the 2 left ran after it.
    assert_eq!(b.frame().as_u64(), SUSPEND_FRAME + 1 + 2);
    assert_eq!(b.run_state(), RunState::Paused);
    assert!(matches!(
        last_resume(&b),
        Some(ResumeOutcome::Resumed { .. })
    ));
}

#[test]
fn a_suspend_taken_mid_step_resumes_unstepped() {
    let dir = fresh_dir("resume-mid-step");
    let mut a = boot_tally(tally_game(&dir, true).system("suspend", suspend_on_two));
    a.execute(Command::SimPause).unwrap();
    sim_step(&mut a, 6);
    assert!(dir.join("save/suspend.json").exists());
    let stored = read_envelope(&dir);
    assert_eq!(stored["snapshot"]["run_state"]["state"], "stepping");

    let mut b = boot_tally(tally_game(&dir, true));
    b.advance_live();
    request_resume(&mut b);
    b.advance_live();
    assert!(matches!(
        last_resume(&b),
        Some(ResumeOutcome::Resumed { .. })
    ));
    assert_eq!(b.run_state(), RunState::Running);
    let frame = b.frame();
    b.advance_live();
    assert_eq!(b.frame().as_u64(), frame.as_u64() + 1);
}

#[test]
fn a_resume_consumes_the_file_and_a_crashed_resume_is_backed_up_at_boot() {
    let dir = fresh_dir("resume-consumed");
    suspended_run(&dir, false);
    let mut b = boot_tally(tally_game(&dir, true));
    request_resume(&mut b);
    b.advance_live();
    assert!(!dir.join("save/suspend.json").exists());
    assert!(!dir.join("save/suspend.json.resuming").exists());
    assert!(b.run_save_error().is_none());

    // A resume that died between the rename and the delete left its parked file behind.
    write(&dir, "save/suspend.json.resuming", "parked");
    let c = boot_tally(tally_game(&dir, true));
    assert!(pending(&c).is_none());
    assert!(!dir.join("save/suspend.json.resuming").exists());
    assert_kept(&dir.join("save/suspend.json.resuming"), b"parked");
}

#[test]
fn a_boot_reports_the_run_a_crashed_resume_left_behind() {
    for refused_too in [false, true] {
        let dir = fresh_dir(&format!("crashed-resume-{refused_too}"));
        suspended_run(&dir, false);
        let file = suspend_file(&dir);
        let parked = dir.join("save/suspend.json.resuming");
        std::fs::rename(&file, &parked).unwrap();
        let bytes = std::fs::read(&parked).unwrap();
        if refused_too {
            write(&dir, "save/suspend.json", "{ not json");
        }

        let built = tally_game(&dir, true).build().unwrap();
        assert_kept(&parked, &bytes);
        let error = built.run_save_error().expect("the boot reports it");
        assert_eq!(error.code.as_str(), "L1401");
        let name = &backups_of(&parked)[0];
        assert!(
            error.message.contains("a `.resuming` file was there"),
            "{error}"
        );
        assert!(error.message.contains(name.as_str()), "{error}");
        assert_eq!(error.message.contains("unreadable"), refused_too, "{error}");
        if refused_too {
            assert_eq!(std::fs::read(&file).unwrap(), b"{ not json");
        }
    }
}

/// What a boot can say for certain about where a `.resuming` file came from.
const EITHER: &str = "an earlier resume left it, or another copy of the game is resuming now";

#[test]
fn a_boot_does_not_blame_a_crash_for_the_file_a_finished_resume_left() {
    for blocked in [false, true] {
        let dir = fresh_dir(&format!("undeleted-parked-{blocked}"));
        suspended_run(&dir, false);
        let bytes = std::fs::read(suspend_file(&dir)).unwrap();
        let mut b = boot_on(&dir);
        resumed(&mut b);
        // What a delete that failed after the resume leaves.
        let parked = dir.join("save/suspend.json.resuming");
        std::fs::write(&parked, &bytes).unwrap();
        if blocked {
            block_backup(&parked);
        }

        let built = tally_game(&dir, true).build().unwrap();
        let message = &built.run_save_error().expect("the boot reports it").message;
        assert!(
            message.contains("a `.resuming` file was there") && message.contains(EITHER),
            "{message}"
        );
    }
}

#[test]
fn a_boot_that_cannot_back_up_a_crashed_resume_names_what_is_in_the_way() {
    let dir = fresh_dir("crashed-resume-blocked");
    let parked = dir.join("save/suspend.json.resuming");
    write(&dir, "save/suspend.json.resuming", "parked");
    let backup = block_backup(&parked);

    let built = tally_game(&dir, true).build().unwrap();
    let (code, help) = run_error(&built);
    assert_eq!(code, "L1401");
    let message = &built.run_save_error().unwrap().message;
    assert!(
        message.contains("a `.resuming` file was there") && message.contains(EITHER),
        "{message}"
    );
    assert!(help.contains(&backup.display().to_string()), "{help}");
    assert_eq!(std::fs::read(&parked).unwrap(), b"parked");
}

#[test]
fn a_resume_in_the_tick_of_a_failed_suspend_is_refused() {
    let dir = fresh_dir("suspend-failed-resume");
    suspended_run(&dir, false);
    let file = suspend_file(&dir);
    let bytes = std::fs::read(&file).unwrap();
    let mut b = boot_on(&dir);
    for _ in 0..3 {
        b.advance_live();
    }
    // Every temp name this process can use for the next writes is taken by a folder.
    for n in 0..4096 {
        std::fs::create_dir(dir.join(format!("save/.suspend.json.{}.{n}.tmp", std::process::id())))
            .unwrap();
    }
    b.world_mut().resource_mut::<RunSave>().unwrap().suspend();
    let frame = b.frame();
    let reason = resume_refused(&mut b, RefusalKind::Other);
    let cause = format!(
        "the suspended run could not be written to `{}`",
        file.display()
    );
    assert!(reason.contains(&cause), "{reason}");
    let (_, help) = run_error(&b);
    assert!(help.contains("the next `suspend()` retries"), "{help}");
    assert_eq!(b.frame().as_u64(), frame.as_u64() + 1, "the world goes on");
    assert_eq!(std::fs::read(&file).unwrap(), bytes);
    assert!(pending(&b).is_some());

    // The failure is not remembered past its tick.
    resumed(&mut b);
}

// --- refused, unreadable and damaged files ----------------------------------------------------

use super::checkpoints::{Edit, change_a_digit, change_text, change_the_digit_after, edit_file};
use super::player_profile::{
    backup_contents, backups_of, block_backup, block_temps, temp_files, unblock_temps,
};
use ludion_engine::RefusalKind;

fn suspend_file(dir: &Path) -> PathBuf {
    dir.join("save/suspend.json")
}

fn request_suspend(engine: &mut Engine) {
    engine
        .world_mut()
        .resource_mut::<RunSave>()
        .unwrap()
        .suspend();
    engine.advance_live();
}

fn request_discard(engine: &mut Engine) {
    engine
        .world_mut()
        .resource_mut::<RunSave>()
        .unwrap()
        .discard();
    engine.advance_live();
}

fn boot_on(dir: &Path) -> Engine {
    boot_tally(tally_game(dir, true))
}

/// The last run-save error's code and help.
fn run_error(engine: &Engine) -> (String, String) {
    let error = engine.run_save_error().expect("a run-save error");
    (
        error.code.as_str().to_string(),
        error.help.clone().unwrap_or_default(),
    )
}

/// Asks for a resume and checks the refusal's kind and `L1401`, and that the world did not move.
fn resume_refused(engine: &mut Engine, kind: RefusalKind) -> String {
    let twin_dir = fresh_dir("refused-twin");
    resume_refused_beside(engine, boot_tally(tally_game(&twin_dir, false)), kind)
}

/// [`resume_refused`] beside `twin`, a new boot of the same build as `engine`.
fn resume_refused_beside(engine: &mut Engine, mut twin: Engine, kind: RefusalKind) -> String {
    while twin.frame() < engine.frame() {
        twin.advance_live();
    }
    let same = engine.world_hash().unwrap() == twin.world_hash().unwrap();
    request_resume(engine);
    engine.advance_live();
    twin.advance_live();
    if same {
        assert_eq!(engine.world_hash().unwrap(), twin.world_hash().unwrap());
    }
    assert_eq!(engine.run_save_error().unwrap().code.as_str(), "L1401");
    match last_resume(engine) {
        Some(ResumeOutcome::Refused { kind: got, reason }) => {
            assert_eq!(got, kind, "{reason}");
            reason
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
}

fn resumed(engine: &mut Engine) {
    request_resume(engine);
    engine.advance_live();
    assert!(
        matches!(last_resume(engine), Some(ResumeOutcome::Resumed { .. })),
        "{:?}",
        last_resume(engine)
    );
}

#[test]
fn a_resume_while_the_session_is_recorded_is_refused_and_keeps_the_run() {
    let dir = fresh_dir("resume-recorded");
    drop(suspended_run(&dir, false));
    let before = std::fs::read(suspend_file(&dir)).unwrap();

    let sink = SharedSink::default();
    let mut engine = boot_on(&dir);
    engine.set_recording(sink.clone()).unwrap();
    let mut live = vec![(engine.frame(), engine.world_hash().unwrap())];
    resume_refused(&mut engine, RefusalKind::Recording);
    live.push((engine.frame(), engine.world_hash().unwrap()));
    assert_eq!(
        run_error(&engine).1,
        "the suspended run is kept; start without `--record` to resume it"
    );
    assert_eq!(std::fs::read(suspend_file(&dir)).unwrap(), before);
    assert_eq!(backups(&dir), 0);
    assert!(pending(&engine).is_some());
    engine.stop_recording().unwrap();

    let replay_dir = fresh_dir("resume-recorded-replay");
    let bytes = sink.0.lock().unwrap().clone();
    let mut replayed = Vec::new();
    replay_with(
        tally_game(&replay_dir, false),
        &bytes,
        &replay_dir,
        |engine, frame| {
            replayed.push((frame, engine.world_hash().unwrap()));
            Ok(ControlFlow::Continue(()))
        },
    )
    .unwrap();
    assert_eq!(replayed, live);

    resumed(&mut engine);
    assert_eq!(backups(&dir), 0, "a load that took the run leaves no copy");
}

/// The refusal leaves a run the session still has not loaded, so the next write keeps it.
#[test]
fn a_suspend_after_a_recording_refusal_backs_the_run_up() {
    let dir = fresh_dir("resume-recorded-then-suspend");
    drop(suspended_run(&dir, false));
    let before = std::fs::read(suspend_file(&dir)).unwrap();

    let mut engine = boot_on(&dir);
    engine.set_recording(SharedSink::default()).unwrap();
    resume_refused(&mut engine, RefusalKind::Recording);
    request_suspend(&mut engine);
    assert_kept(&suspend_file(&dir), &before);
}

// The files a saved world names.

pub(super) const FLOOR: &str = "meshes/floor.mesh.yaml";
pub(super) const HERO: &str = "art/hero.png";
pub(super) const INTRO: &str = "cuts/intro.yaml";

pub(super) const MESH_FLOOR: &str = "  - name: floor\n    components:\n      Transform: {}\n      Collider:\n        shape:\n          mesh:\n            path: meshes/floor.mesh.yaml\n        body: static\n";
pub(super) const SPRITE: &str = "  - name: hero\n    components:\n      Transform: {}\n      Sprite:\n        texture: art/hero.png\n";
const PLAYING: &str =
    "  - name: cut\n    components:\n      SequencePlayer:\n        sequence: cuts/intro.yaml\n";

pub(super) fn write_needed(dir: &Path, file: &str) {
    if file == FLOOR {
        let floor = ludion_scene::MeshDocument {
            positions: vec![-5.0, 0.0, -5.0, 5.0, 0.0, -5.0, -5.0, 0.0, 5.0],
            indices: vec![0, 2, 1],
            ..ludion_scene::MeshDocument::default()
        };
        write(dir, file, &ludion_scene::emit_mesh(&floor));
    } else if file == INTRO {
        let intro = "format: 1\nkind: sequence\nlength_ticks: 1000\ntracks: {}\n";
        write(dir, file, intro);
    } else {
        write(dir, file, "stands in\n");
    }
}

fn physical_scene(entities: &str) -> String {
    format!("format: 1\nname: hub\nseed: 5\nphysics:\n  space: free\nentities:\n{entities}")
}

/// Suspends a world of `entities` on frame `SUSPEND_FRAME`.
fn suspend_world(builder: EngineBuilder, entities: &str) {
    let mut a = builder
        .system("suspend", suspend_at_five)
        .build()
        .expect("boots");
    a.load_inline_scene(&physical_scene(entities)).unwrap();
    for _ in 0..=SUSPEND_FRAME {
        a.advance_live();
    }
}

/// [`tally_game`] with sequences, so a scene can hold a playing one.
pub(super) fn needing_game(dir: &Path) -> EngineBuilder {
    tally_game(dir, true).sequences()
}

fn boot_needing(dir: &Path) -> Engine {
    boot_tally(needing_game(dir))
}

fn needing_refused(engine: &mut Engine, kind: RefusalKind) -> String {
    let twin_dir = fresh_dir("refused-twin");
    let twin = boot_tally(tally_game(&twin_dir, false).sequences());
    resume_refused_beside(engine, twin, kind)
}

pub(super) fn suspended_needing(label: &str, entities: &str, files: &[&str]) -> ScratchDir {
    let dir = fresh_dir(label);
    for file in files {
        write_needed(&dir, file);
    }
    suspend_world(needing_game(&dir), entities);
    dir
}

/// The refusal keeps the run under its name with nothing beside it, this boot and the next; the
/// run resumes once `file` is back.
pub(super) fn refused_until_back(dir: &Path, file: &str, boot_b: &dyn Fn() -> Engine) {
    std::fs::remove_file(dir.join(file)).unwrap();
    let before = std::fs::read(suspend_file(dir)).unwrap();
    for start in ["this start", "a new start"] {
        let mut engine = boot_b();
        assert_eq!(pending(&engine).expect(start).refusal, None, "{start}");
        let reason = needing_refused(&mut engine, RefusalKind::MissingFiles);
        assert!(reason.contains(file), "{start}: {reason}");
        assert_eq!(std::fs::read(suspend_file(dir)).unwrap(), before, "{start}");
        assert_eq!(backups(dir), 0, "{start}");
        assert!(!dir.join("save/suspend.json.resuming").exists(), "{start}");
        assert_eq!(
            pending(&engine).expect(start).refusal,
            Some(RefusalKind::MissingFiles),
            "{start}"
        );
    }
    write_needed(dir, file);
    resumed(&mut boot_b());
}

#[test]
fn a_missing_collider_mesh_refuses_the_resume_until_it_is_back() {
    let dir = suspended_needing("missing-mesh", MESH_FLOOR, &[FLOOR]);
    refused_until_back(&dir, FLOOR, &|| boot_needing(&dir));
}

#[test]
fn a_missing_sprite_texture_refuses_the_resume_until_it_is_back() {
    let dir = suspended_needing("missing-sprite", SPRITE, &[HERO]);
    refused_until_back(&dir, HERO, &|| boot_needing(&dir));
}

#[test]
fn a_missing_sequence_document_refuses_the_resume_until_it_is_back() {
    let dir = suspended_needing("missing-sequence", PLAYING, &[INTRO]);
    refused_until_back(&dir, INTRO, &|| boot_needing(&dir));
}

fn capture_then_drop_the_floor(world: &mut World, ctx: &SystemCtx) {
    match ctx.frame.as_u64() {
        1 => world
            .resource_mut::<Checkpoints>()
            .unwrap()
            .capture("threshold"),
        2 => {
            let floor: Vec<_> = world
                .entities()
                .filter(|&id| matches!(world.get::<Collider>(id), Ok(Some(_))))
                .collect();
            for id in floor {
                world.despawn(id).unwrap();
            }
        }
        _ => {}
    }
}

#[test]
fn a_mesh_only_a_held_checkpoint_needs_refuses_the_resume() {
    let dir = fresh_dir("missing-held");
    write_needed(&dir, FLOOR);
    let holding = || tally_game(&dir, true).checkpoints(CheckpointConfig::default());
    suspend_world(
        holding().system("checkpoint", capture_then_drop_the_floor),
        MESH_FLOOR,
    );
    refused_until_back(&dir, FLOOR, &|| boot_tally(holding()));
}

#[test]
fn a_drawn_file_already_missing_at_the_suspend_is_listed_and_let_through() {
    let dir = suspended_needing("missing-before", SPRITE, &[]);
    assert_eq!(
        read_envelope(&dir)["missing_files"],
        serde_json::json!([HERO])
    );
    resumed(&mut boot_needing(&dir));

    let whole = suspended_needing("missing-none", SPRITE, &[HERO]);
    assert_eq!(
        read_envelope(&whole)["missing_files"],
        serde_json::json!([])
    );
}

const WALK: &str = "cuts/walk.yaml";

/// A playing sequence whose one transform key, at tick `at`, moves along `WALK`.
fn suspended_walking(label: &str, at: u32, walk_is_there: bool) -> ScratchDir {
    let dir = fresh_dir(label);
    let intro = format!(
        "format: 1\nkind: sequence\nroles:\n  - hero\nlength_ticks: 1000\ntracks:\n  \
         transform:\n    - at: {at}\n      role: hero\n      path: {WALK}\n      over: 1\n"
    );
    write(&dir, INTRO, &intro);
    if walk_is_there {
        write_needed(&dir, WALK);
    }
    suspend_world(needing_game(&dir), PLAYING);
    dir
}

#[test]
fn a_path_a_later_key_names_that_never_existed_does_not_refuse() {
    let dir = suspended_walking("walk-never", 900, false);
    assert_eq!(
        read_envelope(&dir)["missing_files"],
        serde_json::json!([WALK])
    );
    resumed(&mut boot_needing(&dir));
}

#[test]
fn an_old_save_resumes_with_a_path_a_later_key_names_that_never_existed() {
    let dir = suspended_walking("walk-never-old", 900, false);
    let text = std::fs::read_to_string(suspend_file(&dir)).unwrap();
    let emptied = text.replacen(&format!(r#"["{WALK}"]"#), "[]", 1);
    std::fs::write(suspend_file(&dir), emptied).unwrap();
    make_old_form(&dir);
    resumed(&mut boot_needing(&dir));
}

#[test]
fn a_path_a_later_key_names_that_is_gone_since_the_suspend_refuses() {
    let dir = suspended_walking("walk-later", 900, true);
    refused_until_back(&dir, WALK, &|| boot_needing(&dir));
}

#[test]
fn a_path_only_a_passed_key_names_is_not_asked_for() {
    let dir = suspended_walking("walk-passed", 1, true);
    std::fs::remove_file(dir.join(WALK)).unwrap();
    resumed(&mut boot_needing(&dir));
}

#[test]
fn a_required_file_already_missing_at_the_suspend_still_refuses() {
    let dir = fresh_dir("missing-before-required");
    write_needed(&dir, INTRO);
    let mut a = needing_game(&dir)
        .system("suspend", suspend_at_five)
        .build()
        .expect("boots");
    a.load_inline_scene(&physical_scene(PLAYING)).unwrap();
    // The engine holds the sequence it booted with, so the run goes on without the file.
    std::fs::remove_file(dir.join(INTRO)).unwrap();
    for _ in 0..=SUSPEND_FRAME {
        a.advance_live();
    }
    assert_eq!(read_envelope(&dir)["missing_files"], serde_json::json!([]));
    let reason = needing_refused(&mut boot_needing(&dir), RefusalKind::MissingFiles);
    assert!(reason.contains(INTRO), "{reason}");
}

/// Puts `to` where the run's empty `missing_files` field is.
fn replace_list(dir: &Path, to: &str) {
    let text = std::fs::read_to_string(suspend_file(dir)).unwrap();
    let held = r#""missing_files":[],"#;
    assert!(text.contains(held), "{text}");
    std::fs::write(suspend_file(dir), text.replacen(held, to, 1)).unwrap();
}

/// The run as an older build wrote it: no `missing_files`, `head_hash` or `scene_path`.
fn make_old_form(dir: &Path) {
    replace_list(dir, "");
    let mut text = std::fs::read_to_string(suspend_file(dir)).unwrap();
    for field in ["head_hash", "scene_path"] {
        if let Some(start) = text.find(&format!(r#""{field}":""#)) {
            let end = start + text[start..].find(r#"","#).unwrap() + 2;
            text.replace_range(start..end, "");
        }
        assert!(!text.contains(&format!(r#""{field}""#)), "{text}");
    }
    std::fs::write(suspend_file(dir), text).unwrap();
}

/// A save from an older build has no list, and a damaged one says as little.
#[test]
fn a_run_with_no_readable_list_does_not_ask_for_drawn_files() {
    for (label, list) in [
        ("old-form", None),
        ("number", Some(r#""missing_files":3,"#)),
        ("numbers", Some(r#""missing_files":[1],"#)),
    ] {
        let dir = suspended_needing(&format!("missing-list-{label}"), SPRITE, &[HERO]);
        match list {
            Some(list) => replace_list(&dir, list),
            None => make_old_form(&dir),
        }
        std::fs::remove_file(dir.join(HERO)).unwrap();
        let mut engine = boot_needing(&dir);
        let old = std::fs::read(suspend_file(&dir)).unwrap();
        request_suspend(&mut engine);
        assert_eq!(backups(&dir), 0, "{label}: the first write counts no file");

        std::fs::write(suspend_file(&dir), old).unwrap();
        let mut engine = boot_needing(&dir);
        assert_eq!(pending(&engine).expect(label).refusal, None, "{label}");
        resumed(&mut engine);
    }
}

#[test]
fn a_run_with_no_list_still_needs_its_required_files() {
    let dir = suspended_needing("missing-list-required", MESH_FLOOR, &[FLOOR]);
    make_old_form(&dir);
    refused_until_back(&dir, FLOOR, &|| boot_needing(&dir));
}

/// Only the refusal's mark asks for the backup here: a run this session wrote gets no boot check.
#[test]
fn a_suspend_after_a_missing_file_refusal_in_the_same_session_backs_the_run_up() {
    let dir = fresh_dir("missing-same-session");
    write_needed(&dir, HERO);
    let mut engine = needing_game(&dir).build().expect("boots");
    engine.load_inline_scene(&physical_scene(SPRITE)).unwrap();
    request_suspend(&mut engine);
    let old = std::fs::read(suspend_file(&dir)).unwrap();
    std::fs::remove_file(dir.join(HERO)).unwrap();
    needing_refused(&mut engine, RefusalKind::MissingFiles);
    assert_eq!(backups(&dir), 0);

    request_suspend(&mut engine);
    assert_eq!(backups(&dir), 1);
    let backup = std::fs::read_dir(dir.join("save"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.to_string_lossy().contains(".bak."))
        .unwrap();
    assert_eq!(std::fs::read(backup).unwrap(), old);
}

#[test]
fn a_suspend_after_a_missing_file_refusal_backs_the_run_up() {
    let dir = suspended_needing("missing-then-suspend", SPRITE, &[HERO]);
    std::fs::remove_file(dir.join(HERO)).unwrap();
    let old = std::fs::read(suspend_file(&dir)).unwrap();
    let mut engine = boot_needing(&dir);
    needing_refused(&mut engine, RefusalKind::MissingFiles);
    request_suspend(&mut engine);
    engine.advance_live();
    assert_eq!(backups(&dir), 1);
    let backup = std::fs::read_dir(dir.join("save"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.to_string_lossy().contains(".bak."))
        .unwrap();
    assert_eq!(std::fs::read(backup).unwrap(), old);
}

/// Boots on a run nobody loads and writes over it, `file` gone at the boot and, with `restored`,
/// back before the write. Returns the run as it was and the folder.
fn written_over(label: &str, gone: bool, restored: bool, discard: bool) -> (Vec<u8>, ScratchDir) {
    let dir = suspended_needing(label, SPRITE, &[HERO]);
    let old = std::fs::read(suspend_file(&dir)).unwrap();
    if gone {
        std::fs::remove_file(dir.join(HERO)).unwrap();
    }
    let mut engine = boot_needing(&dir);
    if restored {
        write_needed(&dir, HERO);
    }
    let run = engine.world_mut().resource_mut::<RunSave>().unwrap();
    if discard {
        run.discard();
    } else {
        run.suspend();
    }
    engine.advance_live();
    assert!(engine.run_save_error().is_none(), "{label}");
    assert_eq!(suspend_file(&dir).exists(), !discard, "{label}");
    (old, dir)
}

#[test]
fn a_run_nobody_loaded_that_lacks_a_file_is_backed_up_before_it_is_lost() {
    for discard in [false, true] {
        let label = format!("missing-unloaded-{discard}");
        let (old, dir) = written_over(&label, true, false, discard);
        assert_kept(&suspend_file(&dir), &old);
    }
}

#[test]
fn a_run_nobody_loaded_that_lacks_nothing_leaves_no_backup() {
    for (label, gone, restored) in [("whole", false, false), ("restored", true, true)] {
        for discard in [false, true] {
            let label = format!("missing-none-{label}-{discard}");
            let (_, dir) = written_over(&label, gone, restored, discard);
            assert_eq!(backups(&dir), 0, "{label}");
        }
    }
}

#[test]
fn a_damaged_run_with_a_missing_file_is_unreadable() {
    let dir = suspended_needing("missing-damaged", MESH_FLOOR, &[FLOOR]);
    std::fs::remove_file(dir.join(FLOOR)).unwrap();
    let text = std::fs::read_to_string(suspend_file(&dir)).unwrap();
    let damaged = text.replacen("\"seed\":5", "\"seed\":6", 1);
    assert_ne!(damaged, text);
    std::fs::write(suspend_file(&dir), damaged).unwrap();
    needing_refused(&mut boot_needing(&dir), RefusalKind::Unreadable);
}

fn made_newer(path: &Path) -> Vec<u8> {
    let text = std::fs::read_to_string(path).unwrap();
    let newer = text.replacen("\"format\":1,", "\"format\":2,", 1);
    assert_ne!(text, newer);
    std::fs::write(path, &newer).unwrap();
    newer.into_bytes()
}

/// The one backup of `path` holds `bytes`.
fn assert_kept(path: &Path, bytes: &[u8]) {
    let kept = backups_of(path);
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_eq!(std::fs::read(path.with_file_name(&kept[0])).unwrap(), bytes);
}

#[test]
fn a_changed_component_value_is_refused_as_damaged_and_backed_up() {
    let dir = fresh_dir("damaged");
    suspended_run(&dir, false);
    let file = suspend_file(&dir);
    change_a_digit(&file);
    let bytes = std::fs::read(&file).unwrap();

    let built = tally_game(&dir, true).build().unwrap();
    assert_eq!(run_error(&built).0, "L1401");
    let mut b = boot_on(&dir);
    let info = pending(&b).expect("the envelope still reads");
    assert_eq!(info.refusal, Some(RefusalKind::Unreadable));
    assert_eq!(std::fs::read(&file).unwrap(), bytes, "boot moves nothing");

    let reason = resume_refused(&mut b, RefusalKind::Unreadable);
    assert!(reason.contains("checksum"), "{reason}");
    assert!(!file.exists());
    assert_kept(&file, &bytes);
    assert!(pending(&b).is_none());
}

#[test]
fn a_file_without_a_body_hash_still_resumes() {
    let dir = fresh_dir("no-hash");
    suspended_run(&dir, false);
    let file = suspend_file(&dir);
    assert!(read_envelope(&dir).get("body_hash").is_some());
    let mut value = read_envelope(&dir);
    value.as_object_mut().unwrap().remove("body_hash");
    std::fs::write(&file, serde_json::to_string(&value).unwrap()).unwrap();

    let mut b = boot_on(&dir);
    assert_eq!(pending(&b).unwrap().refusal, None);
    resumed(&mut b);
}

/// [`suspended_run`] in a scene loaded from a file, so the session has a scene path.
fn suspended_run_from_a_file(dir: &Path) {
    write(dir, "hub.yaml", TALLY_HUB);
    let mut a = tally_game(dir, true)
        .system("suspend", suspend_at_five)
        .build()
        .expect("boots");
    a.execute(Command::SceneLoad(SceneLoadParams {
        path: "hub.yaml".into(),
    }))
    .unwrap();
    for _ in 0..=SUSPEND_FRAME {
        a.advance_live();
    }
}

#[test]
fn a_suspended_run_holds_the_scene_path_only_when_the_session_has_one() {
    let dir = fresh_dir("scene-path");
    suspended_run_from_a_file(&dir);
    assert_eq!(read_envelope(&dir)["scene_path"], "hub.yaml");
    let dir = fresh_dir("no-scene-path");
    suspended_run(&dir, false);
    assert!(read_envelope(&dir).get("scene_path").is_none());
}

#[test]
fn a_changed_head_field_is_refused_as_damaged_and_backed_up() {
    let edits: [Edit; 3] = [
        ("frame", |file| change_the_digit_after(file, "\"frame\":")),
        ("scene", |file| {
            change_text(file, "\"scene\":\"hub\"", "\"scene\":\"hvb\"");
        }),
        ("scene_path", |file| {
            change_text(
                file,
                "\"scene_path\":\"hub.yaml",
                "\"scene_path\":\"hub.yamk",
            );
        }),
    ];
    for (field, edit) in edits {
        let dir = fresh_dir(&format!("head-{field}"));
        suspended_run_from_a_file(&dir);
        let file = suspend_file(&dir);
        edit(&file);
        let bytes = std::fs::read(&file).unwrap();

        let mut b = boot_on(&dir);
        let info = pending(&b).expect("the envelope still reads");
        assert_eq!(info.refusal, Some(RefusalKind::Unreadable), "{field}");
        assert_eq!(std::fs::read(&file).unwrap(), bytes, "boot moves nothing");

        let reason = resume_refused(&mut b, RefusalKind::Unreadable);
        assert!(reason.contains("checksum"), "{field}: {reason}");
        assert!(!file.exists(), "{field}");
        assert_kept(&file, &bytes);
        assert!(pending(&b).is_none(), "{field}");
    }
}

#[test]
fn a_file_without_a_head_hash_or_any_hash_still_resumes() {
    for keys in [&["head_hash"][..], &["head_hash", "body_hash"][..]] {
        let dir = fresh_dir(&format!("no-{}-hashes", keys.len()));
        suspended_run(&dir, false);
        let mut value = read_envelope(&dir);
        for key in keys {
            assert!(
                value.as_object_mut().unwrap().remove(*key).is_some(),
                "{key}"
            );
        }
        std::fs::write(suspend_file(&dir), serde_json::to_string(&value).unwrap()).unwrap();

        let mut b = boot_on(&dir);
        assert_eq!(pending(&b).unwrap().refusal, None);
        resumed(&mut b);
    }
}

#[test]
fn a_garbled_file_is_reported_at_boot_and_left_in_place() {
    let dir = fresh_dir("garbled-boot");
    write(&dir, "save/suspend.json", "{ not json");
    let b = boot_on(&dir);
    assert!(pending(&b).is_none());
    assert_eq!(std::fs::read(suspend_file(&dir)).unwrap(), b"{ not json");
    assert!(backups_of(&suspend_file(&dir)).is_empty());

    let built = tally_game(&dir, true).build().unwrap();
    assert_eq!(run_error(&built).0, "L1401");
}

#[test]
fn a_newer_format_run_stays_in_place_until_a_write_backs_it_up() {
    for act in ["suspend", "discard"] {
        let dir = fresh_dir(&format!("newer-{act}"));
        suspended_run(&dir, false);
        let file = suspend_file(&dir);
        let bytes = made_newer(&file);

        let built = tally_game(&dir, true).build().unwrap();
        assert_eq!(run_error(&built).0, "L1401");
        let mut b = boot_on(&dir);
        assert_eq!(
            pending(&b).unwrap().refusal,
            Some(RefusalKind::OtherBuild),
            "{act}"
        );
        let reason = resume_refused(&mut b, RefusalKind::OtherBuild);
        assert!(reason.contains("newer version"), "{reason}");
        assert_eq!(std::fs::read(&file).unwrap(), bytes);
        assert!(backups_of(&file).is_empty());
        assert_eq!(pending(&b).unwrap().refusal, Some(RefusalKind::OtherBuild));

        if act == "suspend" {
            request_suspend(&mut b);
            assert_eq!(pending(&b).unwrap().refusal, None);
            assert_eq!(read_envelope(&dir)["format"], 1);
        } else {
            request_discard(&mut b);
            assert!(pending(&b).is_none());
            assert!(!file.exists());
        }
        assert!(b.run_save_error().is_none(), "{:?}", b.run_save_error());
        assert_kept(&file, &bytes);
    }
}

#[test]
fn a_newer_format_with_unknown_fields_is_another_build_and_stays() {
    let dir = fresh_dir("newer-unknown");
    write(&dir, "save/suspend.json", "{\"format\":2,\"worlds\":[]}");
    let mut b = boot_on(&dir);
    assert!(pending(&b).is_none());
    let reason = resume_refused(&mut b, RefusalKind::OtherBuild);
    assert!(reason.contains("newer version"), "{reason}");
    assert_eq!(
        std::fs::read(suspend_file(&dir)).unwrap(),
        b"{\"format\":2,\"worlds\":[]}"
    );
    assert!(backups_of(&suspend_file(&dir)).is_empty());
}

#[cfg(unix)]
#[test]
fn a_run_that_cannot_be_read_stays_until_it_can_or_a_write_keeps_it() {
    use super::player_profile::unlock;
    use std::os::unix::fs::PermissionsExt;
    let lock = |path: &Path| {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o000)).unwrap();
    };

    let dir = fresh_dir("locked");
    suspended_run(&dir, false);
    let file = suspend_file(&dir);
    let bytes = std::fs::read(&file).unwrap();
    lock(&file);
    if std::fs::read(&file).is_ok() {
        return; // root reads it all the same
    }

    let mut b = boot_on(&dir);
    assert!(pending(&b).is_none());
    resume_refused(&mut b, RefusalKind::Unreadable);
    assert!(file.exists());
    assert!(backups_of(&file).is_empty());

    unlock(&file);
    let mut c = boot_on(&dir);
    resumed(&mut c);

    std::fs::write(&file, &bytes).unwrap();
    lock(&file);
    let mut d = boot_on(&dir);
    request_suspend(&mut d);
    assert!(d.run_save_error().is_none(), "{:?}", d.run_save_error());
    let kept = file.with_file_name("suspend.json.bak.unread-1");
    unlock(&kept);
    assert_eq!(std::fs::read(&kept).unwrap(), bytes);
    assert_eq!(read_envelope(&dir)["format"], 1);
}

#[cfg(unix)]
#[test]
fn a_save_folder_that_cannot_be_written_keeps_the_run() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |path: &Path, bits| {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(bits)).unwrap();
    };

    let dir = fresh_dir("read-only");
    suspended_run(&dir, false);
    let file = suspend_file(&dir);
    let bytes = std::fs::read(&file).unwrap();
    let mut b = boot_on(&dir);
    let save = dir.join("save");
    mode(&save, 0o500);
    if std::fs::write(save.join("probe"), "").is_ok() {
        mode(&save, 0o700);
        return; // root writes all the same
    }

    resume_refused(&mut b, RefusalKind::Other);
    let (_, help) = run_error(&b);
    assert!(!help.contains(".bak"), "{help}");
    assert!(pending(&b).is_some());

    // A resume that could not park the file marks it, so the discard backs it up and cannot.
    request_discard(&mut b);
    assert_eq!(run_error(&b).0, "L1400");
    assert!(pending(&b).is_some());

    // A fresh engine knows the file is good, so its discard is a plain delete.
    let mut c = boot_on(&dir);
    request_discard(&mut c);
    let (code, help) = run_error(&c);
    assert_eq!(code, "L1400");
    assert!(help.contains("discard()"), "{help}");
    assert!(pending(&c).is_some());
    assert_eq!(std::fs::read(&file).unwrap(), bytes);

    mode(&save, 0o700);
    resumed(&mut b);
}

#[test]
fn a_blocked_backup_stops_the_write_and_the_discard() {
    let dir = fresh_dir("blocked");
    suspended_run(&dir, false);
    let file = suspend_file(&dir);
    let bytes = made_newer(&file);
    let backup = block_backup(&file);
    let mut b = boot_on(&dir);

    for request in [request_suspend as fn(&mut Engine), request_discard] {
        request(&mut b);
        let (code, help) = run_error(&b);
        assert_eq!(code, "L1400");
        assert!(help.contains(&backup.display().to_string()), "{help}");
        assert_eq!(std::fs::read(&file).unwrap(), bytes);
        assert_eq!(pending(&b).unwrap().refusal, Some(RefusalKind::OtherBuild));
    }

    std::fs::remove_dir(&backup).unwrap();
    request_suspend(&mut b);
    assert!(b.run_save_error().is_none());
    assert_kept(&file, &bytes);
    assert_eq!(read_envelope(&dir)["format"], 1);
    request_discard(&mut b);
    assert!(!file.exists());
    assert!(b.run_save_error().is_none());
}

#[test]
fn a_refused_resume_whose_backup_is_blocked_keeps_the_run() {
    let dir = fresh_dir("resume-blocked");
    write(&dir, "save/suspend.json", "{ not json");
    let file = suspend_file(&dir);
    let backup = block_backup(&file);
    let mut b = boot_on(&dir);
    let reason = resume_refused(&mut b, RefusalKind::Unreadable);
    assert!(reason.contains("left in place"), "{reason}");
    let (_, help) = run_error(&b);
    assert!(help.contains(&backup.display().to_string()), "{help}");
    assert_eq!(std::fs::read(&file).unwrap(), b"{ not json");
}

/// Passes every check of the envelope and fails in the restore itself.
fn unrestorable(dir: &Path) -> Vec<u8> {
    let mut value = read_envelope(dir);
    value["snapshot"]["format"] = json!(99);
    value.as_object_mut().unwrap().remove("body_hash");
    let text = serde_json::to_string(&value).unwrap();
    std::fs::write(suspend_file(dir), &text).unwrap();
    text.into_bytes()
}

#[test]
fn a_run_the_restore_refuses_goes_back_and_is_backed_up() {
    for blocked in [false, true] {
        let dir = fresh_dir(&format!("unrestorable-{blocked}"));
        suspended_run(&dir, false);
        let bytes = unrestorable(&dir);
        let file = suspend_file(&dir);
        let backup = blocked.then(|| block_backup(&file));
        let mut b = boot_on(&dir);
        resume_refused(&mut b, RefusalKind::Unreadable);
        assert!(!dir.join("save/suspend.json.resuming").exists());
        match backup {
            Some(_) => {
                assert_eq!(std::fs::read(&file).unwrap(), bytes);
                assert_eq!(pending(&b).unwrap().refusal, Some(RefusalKind::Unreadable));
            }
            None => {
                assert!(!file.exists());
                assert_kept(&file, &bytes);
                assert!(pending(&b).is_none());
            }
        }
    }
}

#[test]
fn an_old_parked_file_is_backed_up_before_a_resume_takes_its_name() {
    let dir = fresh_dir("old-parked");
    suspended_run(&dir, false);
    let mut b = boot_on(&dir);
    let parked = dir.join("save/suspend.json.resuming");
    std::fs::write(&parked, "older run").unwrap();
    resumed(&mut b);
    assert!(!parked.exists());
    assert_kept(&parked, b"older run");
}

#[test]
fn a_parked_file_that_cannot_be_backed_up_stops_the_resume() {
    let dir = fresh_dir("parked-blocked");
    suspended_run(&dir, false);
    let file = suspend_file(&dir);
    let bytes = std::fs::read(&file).unwrap();
    let parked = dir.join("save/suspend.json.resuming");
    std::fs::write(&parked, "older run").unwrap();
    let backup = block_backup(&parked);

    let mut b = boot_on(&dir);
    assert_eq!(std::fs::read(&parked).unwrap(), b"older run");
    resume_refused(&mut b, RefusalKind::Other);
    let (_, help) = run_error(&b);
    assert!(help.contains(&backup.display().to_string()), "{help}");
    assert_eq!(std::fs::read(&file).unwrap(), bytes);
    assert_eq!(std::fs::read(&parked).unwrap(), b"older run");
    assert!(pending(&b).is_some());
}

#[test]
fn a_suspend_that_cannot_be_written_leaves_the_suspended_run_in_place() {
    let dir = fresh_dir("write-unstaged");
    suspended_run(&dir, false);
    let file = suspend_file(&dir);
    let bytes = made_newer(&file);
    let mut b = boot_on(&dir);
    let before = pending(&b);
    assert!(before.is_some());
    block_temps(&file);
    request_suspend(&mut b);
    let (code, help) = run_error(&b);
    assert_eq!(code, "L1400");
    assert!(!help.contains(".bak."), "{help}");
    assert_eq!(std::fs::read(&file).unwrap(), bytes);
    assert!(backups_of(&file).is_empty());
    assert_eq!(pending(&b), before);
    assert_eq!(temp_files(&file), Vec::<String>::new());

    unblock_temps(&file);
    request_suspend(&mut b);
    assert!(b.run_save_error().is_none(), "{:?}", b.run_save_error());
    assert_kept(&file, &bytes);
}

#[test]
fn a_scene_load_does_not_forget_that_the_file_needs_a_backup() {
    let dir = fresh_dir("mark-kept");
    write(&dir, "save/suspend.json", "{ not json");
    let mut b = boot_on(&dir);
    b.load_inline_scene(TALLY_HUB).unwrap();
    request_suspend(&mut b);
    assert!(b.run_save_error().is_none());
    assert_kept(&suspend_file(&dir), b"{ not json");
}

#[test]
fn a_file_this_engine_does_not_know_is_backed_up_before_a_write_or_a_discard() {
    for act in [request_suspend as fn(&mut Engine), request_discard] {
        let dir = fresh_dir("unknown-file");
        let mut b = boot_on(&dir);
        // Another process wrote it after this one booted.
        write(&dir, "save/suspend.json", "someone else's");
        act(&mut b);
        assert!(b.run_save_error().is_none(), "{:?}", b.run_save_error());
        assert_kept(&suspend_file(&dir), b"someone else's");
    }
}

#[test]
fn the_engines_own_suspends_make_no_backup() {
    let dir = fresh_dir("own-suspends");
    let mut b = boot_on(&dir);
    request_suspend(&mut b);
    request_suspend(&mut b);
    assert!(backups_of(&suspend_file(&dir)).is_empty());
    assert_eq!(read_envelope(&dir)["frame"], 1);
}

#[test]
fn a_run_that_cannot_be_captured_changes_nothing() {
    #[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
    struct Wobble(f32);

    let dir = fresh_dir("capture-fails");
    suspended_run(&dir, false);
    let file = suspend_file(&dir);
    let bytes = std::fs::read(&file).unwrap();
    let mut b = boot_tally(
        tally_game(&dir, true)
            .components(|registry| {
                registry.register::<Wobble>("Wobble")?;
                Ok(())
            })
            .system("poison", |world: &mut World, _: &SystemCtx| {
                let ids: Vec<_> = world.entities().collect();
                for id in ids {
                    world.insert(id, Wobble(f32::NAN)).unwrap();
                }
            }),
    );
    request_suspend(&mut b);
    assert_eq!(run_error(&b).0, "L1400");
    assert_eq!(std::fs::read(&file).unwrap(), bytes);
    assert!(backups_of(&file).is_empty());
    assert!(pending(&b).is_some());
}

// --- a file replaced after boot ----------------------------------------------------------------

/// A valid run of the same game, further on than `suspended_run`'s, as another machine writes it.
fn run_from_elsewhere(label: &str) -> Vec<u8> {
    let dir = fresh_dir(label);
    let mut engine = boot_on(&dir);
    for _ in 0..9 {
        engine.advance_live();
    }
    request_suspend(&mut engine);
    std::fs::read(suspend_file(&dir)).unwrap()
}

#[test]
fn a_run_that_replaced_the_known_one_is_backed_up_first() {
    for (act, label) in [
        (request_suspend as fn(&mut Engine), "suspend"),
        (request_discard, "discard"),
    ] {
        let dir = fresh_dir(&format!("replaced-{label}"));
        suspended_run(&dir, false);
        let file = suspend_file(&dir);
        let mut b = boot_on(&dir);
        let other = run_from_elsewhere(&format!("elsewhere-{label}"));
        assert_ne!(std::fs::read(&file).unwrap(), other);
        std::fs::write(&file, &other).unwrap();

        act(&mut b);
        assert!(b.run_save_error().is_none(), "{:?}", b.run_save_error());
        assert_kept(&file, &other);
    }
}

#[test]
fn a_replaced_run_whose_backup_is_blocked_is_left_alone() {
    for (act, label) in [
        (request_suspend as fn(&mut Engine), "suspend"),
        (request_discard, "discard"),
    ] {
        let dir = fresh_dir(&format!("replaced-blocked-{label}"));
        suspended_run(&dir, false);
        let file = suspend_file(&dir);
        let mut b = boot_on(&dir);
        let other = run_from_elsewhere(&format!("elsewhere-blocked-{label}"));
        std::fs::write(&file, &other).unwrap();
        let backup = block_backup(&file);

        act(&mut b);
        let (code, help) = run_error(&b);
        assert_eq!(code, "L1400");
        assert!(help.contains(&backup.display().to_string()), "{help}");
        assert_eq!(std::fs::read(&file).unwrap(), other);
        assert!(pending(&b).is_some());

        std::fs::remove_dir(&backup).unwrap();
        act(&mut b);
        assert!(b.run_save_error().is_none());
        assert_kept(&file, &other);
    }
}

#[cfg(unix)]
#[test]
fn a_known_run_that_can_no_longer_be_read_is_moved_aside_first() {
    use super::player_profile::unlock;
    use std::os::unix::fs::PermissionsExt;

    for (act, label) in [
        (request_suspend as fn(&mut Engine), "suspend"),
        (request_discard, "discard"),
    ] {
        let dir = fresh_dir(&format!("known-locked-{label}"));
        suspended_run(&dir, false);
        let file = suspend_file(&dir);
        let bytes = std::fs::read(&file).unwrap();
        let mut b = boot_on(&dir);
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read(&file).is_ok() {
            return; // root reads it all the same
        }
        act(&mut b);
        assert!(b.run_save_error().is_none(), "{:?}", b.run_save_error());
        let kept = file.with_file_name("suspend.json.bak.unread-1");
        unlock(&kept);
        assert_eq!(std::fs::read(&kept).unwrap(), bytes);
    }
}

#[test]
fn the_known_run_is_replaced_and_deleted_without_a_backup() {
    let dir = fresh_dir("known-own");
    let mut b = boot_on(&dir);
    request_suspend(&mut b);
    request_suspend(&mut b);
    request_discard(&mut b);
    assert!(backups_of(&suspend_file(&dir)).is_empty());
    assert!(!suspend_file(&dir).exists());

    suspended_run(&dir, false);
    let mut c = boot_on(&dir);
    request_discard(&mut c);
    assert!(backups_of(&suspend_file(&dir)).is_empty());
    assert!(!suspend_file(&dir).exists());
}

/// Windows refuses a rename over a read-only file.
#[cfg(windows)]
#[test]
fn a_discard_deletes_a_run_whose_copy_already_stands() {
    let dir = fresh_dir("discard-held-copy");
    write(&dir, "save/suspend.json", "not a run");
    let file = dir.join("save/suspend.json");
    let hash = ludion_assets::content_hash(b"not a run");
    let copy = file.with_file_name(format!("suspend.json.bak.{hash:016x}"));
    let mut engine = boot(game(&dir, true).system("both", discard_on_one));
    std::fs::write(&file, "not a run").unwrap();
    std::fs::write(&copy, "not a run").unwrap();
    let writable = std::fs::metadata(&copy).unwrap().permissions();
    let mut held = writable.clone();
    held.set_readonly(true);
    std::fs::set_permissions(&copy, held).unwrap();
    engine.advance_live();
    engine.advance_live();
    let left = file.exists();
    std::fs::set_permissions(&copy, writable).unwrap();
    assert!(!left, "discarded: {:?}", engine.run_save_error());
}

#[cfg(windows)]
fn discard_on_one(world: &mut World, ctx: &SystemCtx) {
    if ctx.frame.as_u64() == 1
        && let Some(run) = world.resource_mut::<RunSave>()
    {
        run.discard();
    }
}

// A restart after a load rebuilds the level as its file is now.

const LONE: &str = "  - name: u\n    components:\n      Transform: {}\n";

fn restart(engine: &mut Engine) {
    engine
        .world_mut()
        .resource_mut::<SceneSwitch>()
        .unwrap()
        .restart(Vec::new());
    engine.advance_live();
}

fn entities(engine: &Engine) -> usize {
    engine.world().entities().count()
}

fn execute(engine: &mut Engine, command: Command) {
    engine.execute(command).unwrap();
}

fn load_file_level(engine: &mut Engine, path: &str) {
    execute(
        engine,
        Command::SceneLoad(SceneLoadParams { path: path.into() }),
    );
}

fn leveled(dir: &Path) -> EngineBuilder {
    tally_game(dir, true).checkpoints(CheckpointConfig { max_slots: 2 })
}

/// Suspends the level `hub.yaml`, then resumes it in a new engine.
fn resumed_level(dir: &Path) -> Engine {
    suspended_run_from_a_file(dir);
    let mut engine = boot_tally(leveled(dir));
    resumed(&mut engine);
    engine
}

/// How many `L3018` the engine has put out.
fn unresolved(engine: &Engine) -> usize {
    let entries = engine.reported_diagnostics().entries();
    entries
        .iter()
        .filter(|entry| entry.diagnostic.code.as_str() == "L3018")
        .count()
}

#[test]
fn a_restart_after_a_resume_rebuilds_the_level_as_its_file_is_now() {
    let dir = fresh_dir("restart-current");
    let mut engine = resumed_level(&dir);
    write(&dir, "hub.yaml", &format!("{TALLY_HUB}{LONE}"));
    restart(&mut engine);
    assert_eq!(entities(&engine), 2);
    assert!(engine.last_transition_error().is_none());
}

#[test]
fn a_resumed_run_suspends_with_its_level_path_again() {
    let dir = fresh_dir("restart-path-again");
    let mut engine = resumed_level(&dir);
    request_suspend(&mut engine);
    assert_eq!(read_envelope(&dir)["scene_path"], "hub.yaml");
}

#[test]
fn a_checkpoint_of_a_resumed_run_restarts_from_the_file_again() {
    let dir = fresh_dir("restart-checkpoint");
    let mut engine = resumed_level(&dir);
    let named = || CheckpointNameParams { name: "a".into() };
    execute(&mut engine, Command::CheckpointCapture(named()));
    write(&dir, "hub.yaml", &format!("{TALLY_HUB}{LONE}"));
    restart(&mut engine);
    execute(&mut engine, Command::CheckpointRestore(named()));
    assert_eq!(entities(&engine), 1);
    let three = format!("{TALLY_HUB}{LONE}{}", LONE.replace("name: u", "name: v"));
    write(&dir, "hub.yaml", &three);
    restart(&mut engine);
    assert_eq!(entities(&engine), 3);
}

#[test]
fn a_restart_after_a_resume_resolves_the_base_beside_the_level() {
    let dir = fresh_dir("restart-base");
    let base = format!("format: 1\nname: hub\nseed: 5\nentities:\n{LONE}");
    write(&dir, "levels/base.yaml", &base);
    write(&dir, "levels/child.yaml", "format: 1\nbase: base.yaml\n");
    let mut a = tally_game(&dir, true)
        .system("suspend", suspend_at_five)
        .build()
        .expect("boots");
    load_file_level(&mut a, "levels/child.yaml");
    for _ in 0..=SUSPEND_FRAME {
        a.advance_live();
    }
    drop(a);
    let mut engine = boot_tally(tally_game(&dir, true));
    resumed(&mut engine);
    let two = format!("{base}{}", LONE.replace("name: u", "name: v"));
    write(&dir, "levels/base.yaml", &two);
    restart(&mut engine);
    assert_eq!(entities(&engine), 2);
}

#[test]
fn a_restart_after_a_resume_reads_a_path_that_holds_dot_dot() {
    const GATE: &str =
        "format: 1\nname: b\nentities:\n  - name: gate\n    components:\n      Transform: {}\n";
    let dir = fresh_dir("restart-dot-dot");
    std::fs::create_dir(dir.join("a")).unwrap();
    write(&dir, "b.yaml", GATE);
    let mut a = tally_game(&dir, true)
        .system("suspend", suspend_at_five)
        .build()
        .expect("boots");
    a.load_inline_scene(TALLY_HUB).unwrap();
    a.world_mut()
        .resource_mut::<SceneSwitch>()
        .unwrap()
        .request("a/../b.yaml", "gate", Vec::new());
    for _ in 0..=SUSPEND_FRAME {
        a.advance_live();
    }
    drop(a);
    assert_eq!(read_envelope(&dir)["scene_path"], "a/../b.yaml");
    let mut engine = boot_tally(tally_game(&dir, true));
    resumed(&mut engine);
    write(&dir, "b.yaml", &format!("{GATE}{LONE}"));
    restart(&mut engine);
    assert_eq!(entities(&engine), 2);
}

const CRATE_V1: &str = "format: 1\nkind: prefab\nname: crate\nentities:\n  - name: base\n    components:\n      Transform: {}\n";
const YARD: &str =
    "format: 1\nname: yard\nseed: 5\nentities:\n  - name: placed\n    prefab: crate.prefab.yaml\n";

/// A level of one prefab, suspended, and the prefab then renamed by an update.
fn resumed_before_a_renamed_prefab(dir: &Path) -> Engine {
    write(dir, "crate.prefab.yaml", CRATE_V1);
    write(dir, "hub.yaml", YARD);
    let mut a = tally_game(dir, true)
        .system("suspend", suspend_at_five)
        .build()
        .expect("boots");
    load_file_level(&mut a, "hub.yaml");
    for _ in 0..=SUSPEND_FRAME {
        a.advance_live();
    }
    drop(a);
    std::fs::remove_file(dir.join("crate.prefab.yaml")).unwrap();
    let mut engine = boot_tally(tally_game(dir, true));
    resumed(&mut engine);
    engine
}

#[test]
fn a_restart_after_an_update_renamed_a_prefab_uses_the_new_level() {
    let dir = fresh_dir("restart-prefab");
    let mut engine = resumed_before_a_renamed_prefab(&dir);
    write(&dir, "box.prefab.yaml", CRATE_V1);
    write(
        &dir,
        "hub.yaml",
        &format!("{}{LONE}", YARD.replace("crate.", "box.")),
    );
    restart(&mut engine);
    assert!(engine.last_transition_error().is_none());
    assert_eq!(entities(&engine), 2);
}

#[test]
fn a_broken_level_file_restarts_from_the_saved_text_until_it_is_repaired() {
    let dir = fresh_dir("restart-broken");
    let mut engine = resumed_level(&dir);
    write(&dir, "hub.yaml", "format: 1\nentities: 7\n");
    restart(&mut engine);
    assert_eq!(entities(&engine), 1);
    let entries = engine.reported_diagnostics().entries();
    let line = entries
        .iter()
        .find(|entry| entry.diagnostic.code.as_str() == "L3018")
        .expect("one line");
    assert_eq!(
        line.diagnostic.message,
        "the level file `hub.yaml` does not build; the restart used the text from the save"
    );
    assert!(!line.diagnostic.related.is_empty(), "the file's errors");
    assert_eq!(unresolved(&engine), 1);
    assert!(engine.last_transition_error().is_none(), "it restarted");
    write(&dir, "hub.yaml", &format!("{TALLY_HUB}{LONE}"));
    restart(&mut engine);
    assert_eq!(entities(&engine), 2);
}

#[test]
fn a_restart_neither_text_can_build_is_rejected_and_names_an_update() {
    let dir = fresh_dir("restart-neither");
    let mut engine = resumed_before_a_renamed_prefab(&dir);
    write(&dir, "hub.yaml", "format: 1\nentities: 7\n");
    let before = entities(&engine);
    restart(&mut engine);
    assert_eq!(entities(&engine), before);
    let error = engine.last_transition_error().expect("rejected");
    assert_eq!(error.code.as_str(), "L3018");
    assert!(
        error.help.as_deref().unwrap().contains("update"),
        "{error:?}"
    );
    let files = error
        .related
        .iter()
        .any(|d| d.to_string().contains("entities"));
    assert!(files, "the file's errors are related: {error:?}");
}

#[test]
fn a_missing_level_file_restarts_from_the_saved_text_and_says_nothing() {
    let dir = fresh_dir("restart-missing");
    let mut engine = resumed_level(&dir);
    std::fs::remove_file(dir.join("hub.yaml")).unwrap();
    restart(&mut engine);
    assert_eq!(entities(&engine), 1);
    assert_eq!(unresolved(&engine), 0);
    assert!(engine.last_transition_error().is_none());
}

#[test]
fn a_restart_of_a_session_that_loaded_no_save_keeps_the_loaded_text() {
    let dir = fresh_dir("restart-unmarked");
    write(&dir, "hub.yaml", TALLY_HUB);
    let mut engine = boot_tally(leveled(&dir));
    load_file_level(&mut engine, "hub.yaml");
    write(&dir, "hub.yaml", &format!("{TALLY_HUB}{LONE}"));
    restart(&mut engine);
    assert_eq!(entities(&engine), 1);
}

#[test]
fn a_saved_path_outside_the_project_is_never_read() {
    let dir = fresh_dir("restart-outside");
    let outside = dir.join("x.yaml");
    write(&dir, "x.yaml", &format!("{TALLY_HUB}{LONE}"));
    let absolute = outside.to_str().unwrap().replace('\\', "/");
    for (i, path) in ["../x.yaml", &absolute].into_iter().enumerate() {
        let root = dir.join(format!("game{i}"));
        std::fs::create_dir(&root).unwrap();
        suspended_run_from_a_file(&root);
        let text = std::fs::read_to_string(suspend_file(&root)).unwrap();
        let start = text.find(r#""head_hash":""#).unwrap();
        let end = start + text[start..].find(r#"","#).unwrap() + 2;
        let text = format!("{}{}", &text[..start], &text[end..]).replace(
            r#""scene_path":"hub.yaml""#,
            &format!(r#""scene_path":"{path}""#),
        );
        std::fs::write(suspend_file(&root), text).unwrap();
        let mut engine = boot_tally(tally_game(&root, true));
        resumed(&mut engine);
        restart(&mut engine);
        assert_eq!(entities(&engine), 1, "{path}");
    }
}

// The level file is read again only until something else has read a level.

fn two_lones() -> String {
    format!("{TALLY_HUB}{LONE}{}", LONE.replace("name: u", "name: v"))
}

fn save_scene(engine: &mut Engine, path: &str) {
    let params = ludion_protocol::command::SceneSaveParams {
        path: path.into(),
        force: false,
    };
    execute(engine, Command::SceneSave(params));
}

#[test]
fn a_slot_inside_a_resumed_run_restarts_from_the_file() {
    let dir = fresh_dir("restart-slot-in-run");
    let named = || CheckpointNameParams { name: "a".into() };
    write(&dir, "hub.yaml", TALLY_HUB);
    let mut first = boot_tally(leveled(&dir));
    load_file_level(&mut first, "hub.yaml");
    execute(&mut first, Command::CheckpointCapture(named()));
    request_suspend(&mut first);
    drop(first);

    let mut engine = boot_tally(leveled(&dir));
    resumed(&mut engine);
    execute(&mut engine, Command::CheckpointRestore(named()));
    write(&dir, "hub.yaml", &format!("{TALLY_HUB}{LONE}"));
    restart(&mut engine);
    assert_eq!(entities(&engine), 2);
}

#[test]
fn a_restart_that_read_the_file_is_as_good_as_a_load_of_it() {
    let dir = fresh_dir("restart-once");
    let mut engine = resumed_level(&dir);
    write(&dir, "hub.yaml", &format!("{TALLY_HUB}{LONE}"));
    restart(&mut engine);
    // The file's text is what the session knows, so a save over it is no conflict.
    save_scene(&mut engine, "hub.yaml");
    write(&dir, "hub.yaml", &two_lones());
    restart(&mut engine);
    assert_eq!(entities(&engine), 2);
}

#[test]
fn a_load_after_a_resume_ends_the_reading_of_the_level_file() {
    let dir = fresh_dir("restart-after-load");
    let mut engine = resumed_level(&dir);
    load_file_level(&mut engine, "hub.yaml");
    write(&dir, "hub.yaml", &two_lones());
    restart(&mut engine);
    assert_eq!(entities(&engine), 1);
}

#[test]
fn a_switch_after_a_resume_ends_the_reading_of_the_level_file() {
    let dir = fresh_dir("restart-after-switch");
    let mut engine = resumed_level(&dir);
    write(
        &dir,
        "other.yaml",
        "format: 1\nentities:\n  - name: gate\n    components:\n      Transform: {}\n",
    );
    engine
        .world_mut()
        .resource_mut::<SceneSwitch>()
        .unwrap()
        .request("other.yaml", "gate", Vec::new());
    engine.advance_live();
    let switched = entities(&engine);
    write(&dir, "other.yaml", &two_lones());
    restart(&mut engine);
    assert_eq!(entities(&engine), switched);
}

#[test]
fn a_path_outside_the_project_in_a_checkpoint_file_is_never_read() {
    let dir = fresh_dir("restart-slot-outside");
    let root = dir.join("game");
    std::fs::create_dir(&root).unwrap();
    write(&dir, "x.yaml", &format!("{TALLY_HUB}{LONE}"));
    write(&root, "hub.yaml", TALLY_HUB);
    let mut first = boot_tally(leveled(&root));
    load_file_level(&mut first, "hub.yaml");
    let checkpoints = first.world_mut().resource_mut::<Checkpoints>().unwrap();
    checkpoints.capture("a");
    checkpoints.persist("a");
    first.advance_live();
    drop(first);

    let file = root.join("save/checkpoint.json");
    let text = std::fs::read_to_string(&file).unwrap();
    let mut held: Value = serde_json::from_str(&text).unwrap();
    let fields = held.as_object_mut().unwrap();
    fields.remove("body_hash");
    fields.remove("head_hash");
    let text = held
        .to_string()
        .replace(r#""scene_path":"hub.yaml""#, r#""scene_path":"../x.yaml""#);
    assert!(text.contains("../x.yaml"), "{text}");
    std::fs::write(&file, text).unwrap();

    let mut engine = boot_tally(leveled(&root));
    engine
        .world_mut()
        .resource_mut::<Checkpoints>()
        .unwrap()
        .load_disk();
    engine.advance_live();
    restart(&mut engine);
    assert_eq!(entities(&engine), 1);
    assert_eq!(unresolved(&engine), 0);
}

// Content that does not read: the save is whole, so it is kept for the repaired game.

/// A text that is no mesh, and what its parser's message says.
pub(super) const BROKEN_MESH: &str = "format: 1\nkind: mesh\npositions: nope\n";
pub(super) const MESH_SAYS: &str = "positions";
/// A text that is no sequence, and what its parser's message says.
pub(super) const BROKEN_SEQUENCE: &str =
    "format: 1\nkind: sequence\nlength_ticks: nope\ntracks: {}\n";
pub(super) const SEQUENCE_SAYS: &str = "length_ticks";

/// A sequence no save names.
const UNNAMED: &str = "cuts/other.yaml";

/// The resume is refused naming `file` and why, and the run keeps its name and bytes.
fn refused_and_kept(engine: &mut Engine, dir: &Path, file: &str, says: &str) {
    let before = std::fs::read(suspend_file(dir)).unwrap();
    let reason = needing_refused(engine, RefusalKind::MissingFiles);
    assert!(reason.contains(file) && reason.contains(says), "{reason}");
    assert_eq!(std::fs::read(suspend_file(dir)).unwrap(), before);
    assert_eq!(backups(dir), 0);
    assert!(!dir.join("save/suspend.json.resuming").exists());
    assert_eq!(
        pending(engine).expect("still offered").refusal,
        Some(RefusalKind::MissingFiles)
    );
}

#[test]
fn a_broken_collider_mesh_refuses_the_resume_until_it_is_repaired() {
    let dir = suspended_needing("broken-mesh", MESH_FLOOR, &[FLOOR]);
    write(&dir, FLOOR, BROKEN_MESH);
    for _ in ["this start", "a new start"] {
        refused_and_kept(&mut boot_needing(&dir), &dir, FLOOR, MESH_SAYS);
    }
    write_needed(&dir, FLOOR);
    resumed(&mut boot_needing(&dir));
}

#[test]
fn a_document_broken_while_the_game_runs_keeps_the_run_until_it_is_repaired() {
    for (label, file) in [("named", INTRO), ("unnamed", UNNAMED)] {
        let dir = suspended_needing(&format!("broken-{label}"), PLAYING, &[INTRO]);
        let mut engine = boot_needing(&dir);
        write(&dir, file, BROKEN_SEQUENCE);
        refused_and_kept(&mut engine, &dir, file, SEQUENCE_SAYS);
        write(
            &dir,
            file,
            &std::fs::read_to_string(dir.join(INTRO)).unwrap(),
        );
        write_needed(&dir, INTRO);
        resumed(&mut engine);
    }
}

#[test]
fn a_mesh_only_a_held_checkpoint_needs_refuses_the_resume_when_broken() {
    let dir = fresh_dir("broken-held");
    write_needed(&dir, FLOOR);
    let holding = || tally_game(&dir, true).checkpoints(CheckpointConfig::default());
    suspend_world(
        holding().system("checkpoint", capture_then_drop_the_floor),
        MESH_FLOOR,
    );
    write(&dir, FLOOR, BROKEN_MESH);
    refused_and_kept(&mut boot_tally(holding()), &dir, FLOOR, MESH_SAYS);
}

#[test]
fn a_suspend_after_a_refusal_for_broken_content_backs_the_run_up() {
    let dir = suspended_needing("broken-overwrite", MESH_FLOOR, &[FLOOR]);
    let old = std::fs::read(suspend_file(&dir)).unwrap();
    write(&dir, FLOOR, BROKEN_MESH);
    let mut engine = boot_needing(&dir);
    refused_and_kept(&mut engine, &dir, FLOOR, MESH_SAYS);
    request_suspend(&mut engine);
    assert_eq!(backups_of(&suspend_file(&dir)).len(), 1);
    assert_eq!(backup_contents(&suspend_file(&dir)), [old]);
}

/// A guard: the save's own damage is still the save's.
#[test]
fn a_cut_run_beside_a_broken_mesh_is_unreadable() {
    let dir = suspended_needing("broken-cut", MESH_FLOOR, &[FLOOR]);
    let text = std::fs::read(suspend_file(&dir)).unwrap();
    std::fs::write(suspend_file(&dir), &text[..text.len() / 2]).unwrap();
    write(&dir, FLOOR, BROKEN_MESH);
    assert_refused(&dir, "unreadable", boot_needing(&dir));
}

/// The floor breaks before the first write over a run nobody tried to load, after it, or never.
/// Only the first keeps a copy, and the write after it keeps nothing more.
#[test]
fn a_suspend_over_an_unloaded_run_beside_a_broken_mesh_backs_it_up_once() {
    for breaks in [Some(0), Some(1), None] {
        let label = format!("broken-unloaded-{breaks:?}");
        let dir = suspended_needing(&label, MESH_FLOOR, &[FLOOR]);
        let old = std::fs::read(suspend_file(&dir)).unwrap();
        let mut engine = boot_needing(&dir);
        for write_number in 0..2 {
            if breaks == Some(write_number) {
                write(&dir, FLOOR, BROKEN_MESH);
            }
            request_suspend(&mut engine);
        }
        let kept = backup_contents(&suspend_file(&dir));
        if breaks == Some(0) {
            assert_eq!(kept, std::slice::from_ref(&old), "{label}");
        } else {
            assert!(kept.is_empty(), "{label}");
        }
    }
}

#[test]
fn a_discard_of_an_unloaded_run_beside_a_broken_mesh_backs_it_up_once() {
    for broken in [true, false] {
        let label = format!("broken-discard-{broken}");
        let dir = suspended_needing(&label, MESH_FLOOR, &[FLOOR]);
        let old = std::fs::read(suspend_file(&dir)).unwrap();
        let mut engine = boot_needing(&dir);
        if broken {
            write(&dir, FLOOR, BROKEN_MESH);
        }
        request_discard(&mut engine);
        assert!(!suspend_file(&dir).exists(), "{label}");
        request_suspend(&mut engine);
        let kept = backup_contents(&suspend_file(&dir));
        if broken {
            assert_eq!(kept, [old], "{label}");
        } else {
            assert!(kept.is_empty(), "{label}");
        }
    }
}

/// A guard: only what the world cannot stand without is parsed.
#[test]
fn a_broken_picture_or_sound_still_resumes() {
    let scene = format!(
        "{SPRITE}  - name: hum\n    components:\n      Transform: {{}}\n      AudioEmitter:\n        \
         sound: art/hum.wav\n"
    );
    let dir = suspended_needing("broken-drawn", &scene, &[HERO, "art/hum.wav"]);
    write(&dir, HERO, "not a picture");
    write(&dir, "art/hum.wav", "not a sound");
    resumed(&mut boot_needing(&dir));
}

/// `builder`, counting the walks of the documents: a validator runs once in each.
pub(super) fn counting_walks(builder: EngineBuilder, walks: &Arc<AtomicUsize>) -> EngineBuilder {
    let walks = walks.clone();
    builder.validate_docs(move |_| {
        walks.fetch_add(1, Ordering::SeqCst);
        Vec::new()
    })
}

#[test]
fn a_good_resume_reads_the_documents_once() {
    let dir = suspended_needing("walks-resume", PLAYING, &[INTRO]);
    let walks = Arc::new(AtomicUsize::new(0));
    let mut engine = boot_tally(counting_walks(needing_game(&dir), &walks));
    let at_boot = walks.load(Ordering::SeqCst);
    resumed(&mut engine);
    assert_eq!(walks.load(Ordering::SeqCst) - at_boot, 1);
}

/// The second try finds what the first left: the file, one copy of a profile it would cost, and
/// the world.
#[test]
fn two_resumes_against_a_broken_document_leave_one_profile_copy() {
    let dir = suspended_needing("broken-twice", PLAYING, &[INTRO]);
    edit_file(&suspend_file(&dir), |file| {
        let profile = file["snapshot"]["profile"].as_str().unwrap();
        file["snapshot"]["profile"] = json!(format!("{profile}gone: 1\n"));
        file.as_object_mut().unwrap().remove("body_hash");
    });
    let before = std::fs::read(suspend_file(&dir)).unwrap();
    let mut engine = boot_needing(&dir);
    write(&dir, INTRO, BROKEN_SEQUENCE);
    for _ in 0..2 {
        let twin_dir = fresh_dir("broken-twice-twin");
        let mut twin = boot_tally(tally_game(&twin_dir, false).sequences());
        while twin.frame() < engine.frame() {
            twin.advance_live();
        }
        request_resume(&mut engine);
        engine.advance_live();
        twin.advance_live();
        assert_eq!(engine.world_hash().unwrap(), twin.world_hash().unwrap());
        assert!(matches!(
            last_resume(&engine),
            Some(ResumeOutcome::Refused {
                kind: RefusalKind::MissingFiles,
                ..
            })
        ));
        assert_eq!(std::fs::read(suspend_file(&dir)).unwrap(), before);
        assert!(!dir.join("save/suspend.json.resuming").exists());
        assert_eq!(backups_of(&suspend_file(&dir)).len(), 1);
    }
    let frame = engine.frame();
    engine.advance_live();
    assert!(engine.frame() > frame, "the game goes on");
}

/// A reload held in the save does not stand in for a broken file: the walk reads the file first.
#[test]
fn a_reloaded_text_does_not_load_beside_its_broken_file() {
    let dir = fresh_dir("broken-reloaded");
    write_needed(&dir, INTRO);
    let mut a = needing_game(&dir)
        .system("suspend", suspend_at_five)
        .build()
        .expect("boots");
    a.load_inline_scene(&physical_scene(PLAYING)).unwrap();
    a.execute(Command::AssetReload(AssetReloadParams {
        path: Some(INTRO.to_string()),
    }))
    .unwrap();
    for _ in 0..=SUSPEND_FRAME {
        a.advance_live();
    }
    drop(a);
    let reloads = &read_envelope(&dir)["snapshot"]["doc_reloads"];
    assert_eq!(reloads.as_array().map(Vec::len), Some(1), "{reloads}");
    let mut engine = boot_needing(&dir);
    write(&dir, INTRO, BROKEN_SEQUENCE);
    refused_and_kept(&mut engine, &dir, INTRO, SEQUENCE_SAYS);
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub(super) struct Held {
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    level: Option<u32>,
}

pub(super) fn held(name: &str, level: Option<u32>) -> Held {
    Held {
        name: name.to_string(),
        level,
    }
}

/// A scene that leaves the list to its default, so no loader runs on it.
const RACK_HUB: &str =
    "format: 1\nname: hub\nseed: 5\nentities:\n  - name: r\n    components:\n      Rack: {}\n";

/// Boots a game with component `R` and gives its one `Rack` entity `value`.
pub(super) fn boot_rack<R>(builder: EngineBuilder, value: R) -> Engine
where
    R: ludion_ecs::Component + Serialize + serde::de::DeserializeOwned + JsonSchema + Clone,
{
    let mut engine = builder
        .components(|registry| {
            registry.register::<R>("Rack")?;
            Ok(())
        })
        .build()
        .expect("boots");
    engine.load_inline_scene(RACK_HUB).unwrap();
    let ids: Vec<_> = engine.world().entities().collect();
    for id in ids {
        if let Ok(Some(rack)) = engine.world_mut().get_mut::<R>(id) {
            *rack = value.clone();
        }
    }
    engine
}

pub(super) fn rack<R: ludion_ecs::Component + Clone>(engine: &Engine) -> R {
    let world = engine.world();
    world
        .entities()
        .find_map(|id| world.get::<R>(id).ok().flatten())
        .expect("the scene has a Rack")
        .clone()
}

fn longer_without_level<'de, D: serde::Deserializer<'de>>(
    source: D,
) -> Result<Vec<Held>, D::Error> {
    let mut weapons = Vec::<Held>::deserialize(source)?;
    for weapon in &mut weapons {
        weapon.level = None;
    }
    weapons.push(held("extra", None));
    Ok(weapons)
}

/// A list whose loader adds an element and drops every level.
#[derive(Serialize, Deserialize, JsonSchema, Default, Clone)]
#[serde(default)]
pub(super) struct LosingRack {
    #[serde(deserialize_with = "longer_without_level")]
    pub(super) weapons: Vec<Held>,
}

#[test]
fn a_run_whose_list_comes_back_in_another_order_resumes() {
    fn reversed<'de, D: serde::Deserializer<'de>>(source: D) -> Result<Vec<Held>, D::Error> {
        let mut weapons = Vec::<Held>::deserialize(source)?;
        weapons.reverse();
        Ok(weapons)
    }
    #[derive(Serialize, Deserialize, JsonSchema, Default, Clone)]
    #[serde(default)]
    struct Rack {
        #[serde(deserialize_with = "reversed")]
        weapons: Vec<Held>,
    }

    let dir = fresh_dir("resume-reordered");
    let saved = vec![held("bow", Some(1)), held("axe", None)];
    let mut a = boot_rack(
        game(&dir, true).system("suspend", suspend_on_two),
        Rack {
            weapons: saved.clone(),
        },
    );
    for _ in 0..3 {
        a.advance_live();
    }

    let mut b = boot_rack(game(&dir, true), Rack::default());
    request_resume(&mut b);
    b.advance_live();

    assert!(
        matches!(last_resume(&b), Some(ResumeOutcome::Resumed { .. })),
        "{:?}",
        last_resume(&b)
    );
    let loaded = rack::<Rack>(&b).weapons;
    assert_eq!(loaded, [held("axe", None), held("bow", Some(1))]);
    assert!(!dir.join("save/suspend.json").exists());
    assert_eq!(backups(&dir), 0);
}

#[test]
fn a_run_whose_empty_slot_moves_behind_a_full_one_resumes() {
    #[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
    struct Slot {
        items: Vec<u32>,
    }
    fn reversed<'de, D: serde::Deserializer<'de>>(source: D) -> Result<Vec<Slot>, D::Error> {
        let mut slots = Vec::<Slot>::deserialize(source)?;
        slots.reverse();
        Ok(slots)
    }
    #[derive(Serialize, Deserialize, JsonSchema, Default, Clone)]
    #[serde(default)]
    struct Rack {
        #[serde(deserialize_with = "reversed")]
        slots: Vec<Slot>,
    }

    let dir = fresh_dir("resume-empty-slot");
    let (empty, full) = (Slot { items: vec![] }, Slot { items: vec![1] });
    let mut a = boot_rack(
        game(&dir, true).system("suspend", suspend_on_two),
        Rack {
            slots: vec![empty.clone(), full.clone()],
        },
    );
    for _ in 0..3 {
        a.advance_live();
    }

    let mut b = boot_rack(game(&dir, true), Rack::default());
    request_resume(&mut b);
    b.advance_live();

    assert!(
        matches!(last_resume(&b), Some(ResumeOutcome::Resumed { .. })),
        "{:?}",
        last_resume(&b)
    );
    assert_eq!(rack::<Rack>(&b).slots, [full, empty]);
    assert!(!dir.join("save/suspend.json").exists());
    assert_eq!(backups(&dir), 0);
}

#[test]
fn a_run_whose_object_loads_as_nothing_is_refused_and_kept() {
    #[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
    struct Grip {
        q: u32,
    }
    fn no_grip<'de, D: serde::Deserializer<'de>>(source: D) -> Result<Option<Grip>, D::Error> {
        Option::<Grip>::deserialize(source)?;
        Ok(None)
    }
    #[derive(Serialize, Deserialize, JsonSchema, Default, Clone)]
    #[serde(default)]
    struct Rack {
        #[serde(deserialize_with = "no_grip")]
        grip: Option<Grip>,
    }

    let dir = fresh_dir("resume-lost-grip");
    let mut a = boot_rack(
        game(&dir, true).system("suspend", suspend_on_two),
        Rack {
            grip: Some(Grip { q: 1 }),
        },
    );
    for _ in 0..3 {
        a.advance_live();
    }
    let file = dir.join("save/suspend.json");
    let written = std::fs::read(&file).unwrap();

    let mut b = boot_rack(game(&dir, true), Rack::default());
    request_resume(&mut b);
    b.advance_live();

    let Some(ResumeOutcome::Refused { kind, reason, .. }) = last_resume(&b) else {
        panic!("{:?}", last_resume(&b));
    };
    assert_eq!(kind, ludion_engine::RefusalKind::Unreadable);
    assert!(
        reason.contains("Rack") && reason.contains("grip"),
        "{reason}"
    );
    assert!(!file.exists());
    assert_eq!(backups(&dir), 1);
    let backup = std::fs::read_dir(dir.join("save"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.to_string_lossy().contains("suspend.json.bak."))
        .unwrap();
    assert_eq!(std::fs::read(backup).unwrap(), written);
}

#[test]
fn a_run_with_both_forms_of_a_body_resumes() {
    let collider = |body: &str| {
        format!(
            "    components:\n      Transform: {{}}\n      Collider:\n        shape:\n          box:\n            half_extents:\n              - 1\n              - 1\n              - 1\n{body}"
        )
    };
    let entities = [
        "        body: static\n",
        "        body:\n          static:\n            restitution: 0.3\n",
        "        body:\n          kinematic: {}\n",
    ]
    .iter()
    .enumerate()
    .map(|(i, body)| format!("  - name: c{i}\n{}", collider(body)))
    .collect::<String>();
    let bodies = |engine: &Engine| {
        let world = engine.world();
        let mut bodies: Vec<_> = world
            .entities()
            .filter_map(|id| world.get::<Collider>(id).ok().flatten())
            .map(|collider| format!("{:?}", collider.body))
            .collect();
        bodies.sort();
        bodies
    };

    let dir = fresh_dir("resume-body-forms");
    let mut a = boot(game(&dir, true).system("suspend", suspend_on_two));
    a.load_inline_scene(&physical_scene(&entities)).unwrap();
    for _ in 0..3 {
        a.advance_live();
    }
    let saved = bodies(&a);
    assert_eq!(saved.len(), 3, "{saved:?}");

    let mut b = boot(game(&dir, true));
    request_resume(&mut b);
    b.advance_live();

    assert!(
        matches!(last_resume(&b), Some(ResumeOutcome::Resumed { .. })),
        "{:?}",
        last_resume(&b)
    );
    assert_eq!(bodies(&b), saved);
    assert!(!dir.join("save/suspend.json").exists());
    assert_eq!(backups(&dir), 0);
}

#[test]
fn a_run_whose_longer_list_lost_a_level_is_refused_and_kept() {
    let dir = fresh_dir("resume-lost-level");
    let mut a = boot_rack(
        game(&dir, true).system("suspend", suspend_on_two),
        LosingRack {
            weapons: vec![held("bow", Some(1)), held("axe", None)],
        },
    );
    for _ in 0..3 {
        a.advance_live();
    }
    let file = dir.join("save/suspend.json");
    let written = std::fs::read(&file).unwrap();

    let sentinel = vec![held("spear", Some(3))];
    let mut b = boot_rack(
        game(&dir, true),
        LosingRack {
            weapons: sentinel.clone(),
        },
    );
    request_resume(&mut b);
    b.advance_live();

    assert!(
        matches!(
            last_resume(&b),
            Some(ResumeOutcome::Refused {
                kind: ludion_engine::RefusalKind::Unreadable,
                ..
            })
        ),
        "{:?}",
        last_resume(&b)
    );
    let Some(ResumeOutcome::Refused { reason, .. }) = last_resume(&b) else {
        unreachable!("matched above");
    };
    assert_eq!(b.run_save_error().unwrap().code.as_str(), "L1401");
    let message = &b.run_save_error().unwrap().message;
    for text in [&reason, message] {
        assert!(
            text.contains("Rack") && text.contains("weapons[].level"),
            "{text}"
        );
    }
    assert_eq!(
        rack::<LosingRack>(&b).weapons,
        sentinel,
        "the world is untouched"
    );
    assert!(pending(&b).is_none());
    assert!(!file.exists());
    assert_eq!(backups(&dir), 1);
    let backup = std::fs::read_dir(dir.join("save"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.to_string_lossy().contains("suspend.json.bak."))
        .unwrap();
    assert_eq!(std::fs::read(backup).unwrap(), written);
}

/// A player's suspended run whose solver state is damaged: the resume is refused and the file's
/// bytes stay in the save folder, also after the next suspend writes a new one.
#[test]
fn a_suspended_run_with_damaged_physics_is_refused_and_kept() {
    let dir = fresh_dir("damaged-physics");
    let still = |name, y, half| entity(name, [0.0, y, 0.0], [0.0; 3], half, false);
    let entities = still("floor", -0.5, [10.0, 0.5, 10.0])
        + &entity("box", [0.0, 2.0, 0.0], [0.0; 3], [0.5; 3], true);
    suspend_world(tally_game(&dir, true), &entities);
    let file = suspend_file(&dir);
    let mut value = read_envelope(&dir);
    damage_a_table_row(&mut value["snapshot"], 2);
    value.as_object_mut().unwrap().remove("body_hash");
    let bytes = serde_json::to_string(&value).unwrap().into_bytes();
    std::fs::write(&file, &bytes).unwrap();

    let mut b = boot_on(&dir);
    let reason = resume_refused(&mut b, RefusalKind::Unreadable);
    assert!(reason.contains("damaged"), "{reason}");
    let (code, help) = run_error(&b);
    println!("{code}: {reason}\n{help}");
    assert!(!file.exists());
    assert_kept(&file, &bytes);

    request_suspend(&mut b);
    assert!(file.exists(), "a new run is written");
    assert_kept(&file, &bytes);
}
