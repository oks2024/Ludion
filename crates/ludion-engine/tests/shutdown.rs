//! The quit a game system asks for: the [`Shutdown`] resource a title screen's back binding sets,
//! honored at the frame boundary through the same path the wire `engine.shutdown` takes.
//!
//! Three claims, over the ordinary public surface (a system, `Engine`, a recording):
//!
//! - **The request lands at the boundary, not inside the tick.** `shutdown_requested()` is false
//!   before the requesting frame's boundary and true after it — and false on every frame before.
//! - **An idle engine never quits.** A session whose systems leave the resource alone runs on.
//! - **A recorded session that quits replays to the same trace, ending at the quit frame.** A quit
//!   mutates no world state, so it writes no record; the recording simply stops there, and the
//!   replay reproduces every frame up to it and no more.

use ludion_core::time::FrameIndex;
use ludion_ecs::{SystemCtx, World};
use ludion_engine::{Engine, EngineBuilder, Shutdown, replay_hashes_with};
use ludion_sim::WorldHash;
use ludion_testkit::ScratchDir;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The frame the quitting system asks on — far enough in that a replay that stopped early would show
/// it as a short trace.
const QUIT_FRAME: u64 = 7;

/// A component a system moves every tick, so the `WorldHash` differs frame to frame and a replay that
/// ends one frame early is visible in the trace.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
struct Mover {
    x: f32,
}

fn drift(world: &mut World, _ctx: &SystemCtx) {
    for (mover,) in world.query::<(&mut Mover,)>() {
        mover.x += 1.0;
    }
}

/// The title screen's back binding, reduced to its one line: on [`QUIT_FRAME`], ask the host to stop.
fn quit_on_cue(world: &mut World, ctx: &SystemCtx) {
    if ctx.frame.as_u64() == QUIT_FRAME
        && let Some(quit) = world.resource_mut::<Shutdown>()
    {
        quit.request();
    }
}

fn game() -> EngineBuilder {
    Engine::builder()
        .components(|reg| reg.register::<Mover>("Mover"))
        .system("drift", drift)
        .system("quit_on_cue", quit_on_cue)
}

/// The same game with the quitting system removed — the idle control.
fn idle_game() -> EngineBuilder {
    Engine::builder()
        .components(|reg| reg.register::<Mover>("Mover"))
        .system("drift", drift)
}

const SCENE: &str = "\
format: 1
seed: 1
entities:
  - components:
      Mover:
        x: 0.0
";

#[test]
fn a_system_request_flags_shutdown_at_that_frames_boundary() {
    let mut engine = game().build().unwrap();
    engine.load_inline_scene(SCENE).unwrap();

    // Every frame before the cue leaves the flag alone, and the resource is empty at rest.
    for _ in 0..QUIT_FRAME {
        assert!(
            !engine.shutdown_requested(),
            "frame {} must not have requested a quit",
            engine.frame().as_u64()
        );
        assert!(engine.advance_live(), "a running engine ticks");
        assert!(
            !engine
                .world()
                .resource::<Shutdown>()
                .expect("the engine installs the resource on every world it builds")
                .is_pending(),
            "the boundary drains the request, so it is never left pending"
        );
    }

    // The tick that runs `quit_on_cue` is the one that flips it — at its boundary, after the systems.
    assert!(!engine.shutdown_requested());
    assert!(engine.advance_live());
    assert_eq!(engine.frame(), FrameIndex::new(QUIT_FRAME + 1));
    assert!(
        engine.shutdown_requested(),
        "the frame-boundary drain routes the request into the engine's shutdown path"
    );
}

#[test]
fn an_idle_engine_never_requests_shutdown() {
    let mut engine = idle_game().build().unwrap();
    engine.load_inline_scene(SCENE).unwrap();
    for _ in 0..(QUIT_FRAME + 5) {
        assert!(engine.advance_live());
    }
    assert!(
        !engine.shutdown_requested(),
        "a game that never touches the resource keeps running"
    );
}

#[test]
fn a_recorded_session_that_quits_replays_to_the_quit_frame() {
    let dir = ScratchDir::new("shutdown");
    let path = dir.join("session.lrp");

    let mut engine = game().build().unwrap();
    engine.load_inline_scene(SCENE).unwrap();
    engine
        .set_recording(std::fs::File::create(&path).unwrap())
        .unwrap();

    // Drive it exactly as `run_live` does: tick, then leave the loop the moment the boundary flags a
    // quit. The trace is the live one the replay must reproduce.
    let mut live: Vec<(FrameIndex, WorldHash)> =
        vec![(engine.frame(), engine.world_hash().unwrap())];
    while !engine.shutdown_requested() {
        assert!(engine.advance_live(), "a running engine ticks");
        live.push((engine.frame(), engine.world_hash().unwrap()));
        assert!(
            live.len() < 64,
            "the quitting system must end the session long before this"
        );
    }
    engine.stop_recording().unwrap();

    assert_eq!(
        engine.frame(),
        FrameIndex::new(QUIT_FRAME + 1),
        "the session stopped on the frame the system asked to quit"
    );

    let bytes = std::fs::read(&path).unwrap();
    let replayed = replay_hashes_with(game(), &bytes, &*ScratchDir::new("shutdown-root")).unwrap();
    assert_eq!(
        live, replayed,
        "a recording ended by a system's quit must replay to the live trace, ending at the same frame"
    );
    let _ = std::fs::remove_file(&path);
}

/// The closing tick: a stop by a person or a lost device runs the game once more, over a real
/// `run_live` thread, and what it saves is on disk.
mod closing {
    use std::io::Write;
    use std::path::Path;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::thread::{self, JoinHandle};
    use std::time::Duration;

    use crossbeam_channel::{Sender, bounded, unbounded};
    use ludion_core::diagnostics::Diagnostic;
    use ludion_core::time::FrameIndex;
    use ludion_ecs::{SystemCtx, World};
    use ludion_engine::live::{
        ShutdownReceiver, ShutdownSignal, StampedCommand, StopOutcome, StopReason, join_sim,
        run_live, shutdown_channel,
    };
    use ludion_engine::{
        AudioQueue, CheckpointConfig, Checkpoints, CursorLock, Engine, EngineBuilder,
        ReplayPlayback, ReplayPlaybackConfig, ResumeOutcome, Rumble, RumbleEffect, RunRecording,
        RunRecordingConfig, RunSave, SceneSwitch, Settings, Shutdown, WindowMode,
        replay_hashes_with,
    };
    use ludion_protocol::Command;
    use ludion_protocol::command::{SceneLoadParams, SimStepParams};
    use ludion_sim::WorldHash;
    use ludion_testkit::ScratchDir;
    use serde_json::Value;

    use super::Mover;

    const HUB: &str = "format: 1\nname: hub\nseed: 1\nentities:\n  - name: gate\n    components:\n      Transform:\n        translation:\n          - 0.0\n          - 0.0\n          - 0.0\n      Mover:\n        x: 0.0\n";
    const NEXT: &str = "format: 1\nname: arrival\nentities:\n  - name: gate\n    components:\n      Transform:\n        translation:\n          - 0.0\n          - 0.0\n          - 0.0\n";
    const LIMIT: Duration = Duration::from_secs(30);

    fn is_closing(world: &World) -> bool {
        world.resource::<Shutdown>().is_some_and(Shutdown::closing)
    }

    fn suspend(world: &mut World) {
        if let Some(run) = world.resource_mut::<RunSave>() {
            run.suspend();
        }
    }

    fn suspend_when_closing(world: &mut World, _ctx: &SystemCtx) {
        if is_closing(world) {
            suspend(world);
        }
    }

    fn drift(world: &mut World, _ctx: &SystemCtx) {
        for (mover,) in world.query::<(&mut Mover,)>() {
            mover.x += 1.0;
        }
    }

    fn base(dir: &Path, persist: bool) -> EngineBuilder {
        let builder = Engine::builder()
            .run_save()
            .project_root(dir)
            .components(|registry| registry.register::<Mover>("Mover"))
            .system("drift", drift);
        if persist {
            builder.persist_profile()
        } else {
            builder
        }
    }

    /// A game that suspends when it is closing.
    fn game(dir: &Path) -> EngineBuilder {
        base(dir, true).system("save", suspend_when_closing)
    }

    fn boot(builder: EngineBuilder) -> Engine {
        let mut engine = builder.build().expect("boots");
        engine.load_inline_scene(HUB).unwrap();
        engine
    }

    fn counted(builder: EngineBuilder) -> (EngineBuilder, Arc<AtomicU64>) {
        let ticks = Arc::new(AtomicU64::new(0));
        let seen = ticks.clone();
        let builder = builder.system("count", move |_: &mut World, _: &SystemCtx| {
            seen.fetch_add(1, Ordering::SeqCst);
        });
        (builder, ticks)
    }

    /// An earlier session's run, two ticks in.
    fn old_run(dir: &Path) -> Vec<u8> {
        let mut engine = boot(base(dir, true));
        engine.advance_live();
        suspend_now(&mut engine);
        std::fs::read(file(dir)).unwrap()
    }

    fn suspend_now(engine: &mut Engine) {
        engine
            .world_mut()
            .resource_mut::<RunSave>()
            .unwrap()
            .suspend();
        engine.advance_live();
        assert!(engine.run_save_error().is_none());
    }

    fn file(dir: &Path) -> std::path::PathBuf {
        dir.join("save/suspend.json")
    }

    fn envelope(dir: &Path) -> Value {
        serde_json::from_slice(&std::fs::read(file(dir)).unwrap()).unwrap()
    }

    fn backups(dir: &Path) -> Vec<Vec<u8>> {
        let Ok(entries) = std::fs::read_dir(dir.join("save")) else {
            return Vec::new();
        };
        entries
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.to_string_lossy().contains("suspend.json.bak.") && path.is_file())
            .map(|path| std::fs::read(path).unwrap())
            .collect()
    }

    fn step_params(ticks: u64) -> SimStepParams {
        SimStepParams { ticks, hash: false }
    }

    /// A `run_live` thread that is paused before its first tick, so every tick is one asked for.
    struct Session {
        intake: Sender<StampedCommand>,
        stop: ShutdownSignal,
        sim: JoinHandle<Result<(), Diagnostic>>,
    }

    impl Session {
        fn start(engine: Engine) -> Session {
            Session::with(engine, shutdown_channel(), Vec::new())
        }

        fn with(
            engine: Engine,
            (stop, receiver): (ShutdownSignal, ShutdownReceiver),
            queued: Vec<StampedCommand>,
        ) -> Session {
            let (intake, commands) = unbounded();
            intake
                .send(StampedCommand::new(Command::SimPause).0)
                .unwrap();
            for command in queued {
                intake.send(command).unwrap();
            }
            let sim = thread::spawn(move || run_live(engine, commands, receiver, None));
            Session { intake, stop, sim }
        }

        fn send(&self, command: Command) -> Result<ludion_engine::Dispatched, Diagnostic> {
            let (stamped, reply) = StampedCommand::new(command);
            self.intake.send(stamped).unwrap();
            reply.recv_timeout(LIMIT).expect("the sim thread answers")
        }

        fn step(&self, ticks: u64) {
            self.send(Command::SimStep(step_params(ticks))).unwrap();
        }

        fn join(self) -> Result<(), Diagnostic> {
            join_sim(self.sim, LIMIT, &self.stop)
                .expect("the sim thread stops")
                .expect("the sim thread does not panic")
        }

        fn stop(self, reason: StopReason) -> Result<(), Diagnostic> {
            self.stop.stop(reason);
            self.join()
        }
    }

    #[test]
    fn a_person_or_a_lost_device_gives_the_game_one_last_tick() {
        for reason in [StopReason::Person, StopReason::LostDevice] {
            let dir = ScratchDir::new("closing-reason");
            let session = Session::start(boot(game(&dir)));
            session.step(3);
            session.stop(reason).unwrap();
            assert_eq!(envelope(&dir)["snapshot"]["frame"], 4, "{reason:?}");
        }
    }

    #[test]
    fn no_other_stop_gives_a_last_tick() {
        let dir = ScratchDir::new("closing-other");
        let session = Session::start(boot(game(&dir)));
        session.step(3);
        session.stop.signal();
        session.join().unwrap();
        assert!(!file(&dir).exists(), "signal()");

        let session = Session::start(boot(game(&dir)));
        session.step(3);
        let Session { intake, stop, sim } = session;
        drop(intake);
        Session {
            intake: unbounded().0,
            stop,
            sim,
        }
        .join()
        .unwrap();
        assert!(!file(&dir).exists(), "intake dropped");

        let quitting = game(&dir).system("quit", super::quit_on_cue);
        let session = Session::start(boot(quitting));
        session.step(super::QUIT_FRAME + 1);
        session.join().unwrap();
        assert!(!file(&dir).exists(), "the game's own quit");

        let session = Session::start(boot(game(&dir)));
        session.step(3);
        session.send(Command::EngineShutdown).unwrap();
        session.join().unwrap();
        assert!(!file(&dir).exists(), "engine.shutdown");
    }

    #[test]
    fn a_paused_game_steps_once_more() {
        let dir = ScratchDir::new("closing-paused");
        let (builder, ticks) = counted(game(&dir));
        let session = Session::start(boot(builder));
        session.step(3);
        assert_eq!(ticks.load(Ordering::SeqCst), 3);
        session.stop(StopReason::Person).unwrap();
        assert_eq!(ticks.load(Ordering::SeqCst), 4);
        assert!(file(&dir).exists());
    }

    #[test]
    fn a_second_closing_tick_does_nothing() {
        let dir = ScratchDir::new("closing-twice");
        let (builder, ticks) = counted(game(&dir));
        let mut engine = boot(builder);
        assert!(!engine.closing_tick(), "no tick ran yet");
        engine.advance_live();
        assert!(engine.closing_tick());
        assert!(!engine.closing_tick());
        assert_eq!(ticks.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_panicked_session_gets_no_last_tick() {
        fn doom(world: &mut World, ctx: &SystemCtx) {
            assert!(ctx.frame.as_u64() != 2 || is_closing(world), "doomed");
        }
        let dir = ScratchDir::new("closing-panic");
        let old = old_run(&dir);
        let (builder, ticks) = counted(game(&dir).system("doom", doom));
        let session = Session::start(boot(builder));
        session
            .send(Command::SimStep(step_params(5)))
            .expect_err("the third tick panics");
        let before = ticks.load(Ordering::SeqCst);
        session.stop(StopReason::Person).unwrap();
        assert_eq!(ticks.load(Ordering::SeqCst), before);
        assert_eq!(std::fs::read(file(&dir)).unwrap(), old);
        assert!(backups(&dir).is_empty());
    }

    /// The resume a panicked tick asked for waits for a tick from a sound world, and the closing
    /// tick is not one.
    #[test]
    fn a_resume_kept_from_a_panicked_tick_gets_no_last_tick() {
        fn ask_and_doom(world: &mut World, ctx: &SystemCtx) {
            if ctx.frame.as_u64() == 2 && !is_closing(world) {
                world.resource_mut::<RunSave>().unwrap().resume();
                panic!("doomed");
            }
        }
        let dir = ScratchDir::new("closing-kept-resume");
        let old = old_run(&dir);
        let (builder, ticks) = counted(game(&dir).system("doom", ask_and_doom));
        let session = Session::start(boot(builder));
        session
            .send(Command::SimStep(step_params(5)))
            .expect_err("the third tick panics");
        let before = ticks.load(Ordering::SeqCst);
        session.stop(StopReason::Person).unwrap();
        assert_eq!(ticks.load(Ordering::SeqCst), before);
        assert_eq!(std::fs::read(file(&dir)).unwrap(), old);
        assert!(backups(&dir).is_empty());
        assert!(!dir.join("save/suspend.json.resuming").exists());
    }

    #[test]
    fn a_load_after_a_panic_gives_the_last_tick_back() {
        fn doom(world: &mut World, _: &SystemCtx) {
            let doomed = world.query::<(&Mover,)>().any(|(m,)| m.x > 50.0);
            assert!(!doomed, "doomed");
        }
        let dir = ScratchDir::new("closing-reload");
        std::fs::write(dir.join("doomed.yaml"), HUB.replace("x: 0.0", "x: 60.0")).unwrap();
        std::fs::write(dir.join("hub.yaml"), HUB).unwrap();
        let mut engine = game(&dir).system("doom", doom).build().unwrap();
        let load = |engine: &mut Engine, path: &str| {
            engine
                .execute(Command::SceneLoad(SceneLoadParams {
                    path: path.to_string(),
                }))
                .unwrap();
        };
        load(&mut engine, "doomed.yaml");
        engine
            .execute(Command::SimStep(step_params(1)))
            .expect_err("panics");
        assert!(!engine.closing_tick());
        load(&mut engine, "hub.yaml");
        engine.execute(Command::SimStep(step_params(2))).unwrap();
        assert!(engine.closing_tick());
        assert!(file(&dir).exists());
    }

    #[test]
    fn a_playback_gets_no_last_tick() {
        let dir = ScratchDir::new("closing-playback");
        std::fs::write(dir.join("hub.yaml"), HUB).unwrap();
        let playing = || {
            game(&dir)
                .run_recordings(RunRecordingConfig::default())
                .replay_playback(ReplayPlaybackConfig::default())
        };
        let mut engine = boot(playing());
        engine
            .world_mut()
            .resource_mut::<RunRecording>()
            .unwrap()
            .start("run");
        for _ in 0..30 {
            engine.advance_live();
        }
        engine
            .world_mut()
            .resource_mut::<RunRecording>()
            .unwrap()
            .stop();
        engine.advance_live();

        let (builder, ticks) = counted(playing());
        let mut engine = boot(builder);
        engine
            .world_mut()
            .resource_mut::<ReplayPlayback>()
            .unwrap()
            .play("run", "hub.yaml");
        engine.advance_live();
        engine.advance_live();
        assert_eq!(engine.playing(), Some("run"));
        let before = ticks.load(Ordering::SeqCst);
        assert!(!engine.closing_tick());
        assert_eq!(ticks.load(Ordering::SeqCst), before);
        assert!(!file(&dir).exists());
    }

    #[test]
    fn no_last_tick_before_the_first_tick() {
        let dir = ScratchDir::new("closing-early");
        let old = old_run(&dir);
        // Ticks run before the live loop took the engine are not this host's.
        for queued in [false, true] {
            let mut engine = boot(game(&dir));
            if !queued {
                engine.advance_live();
            }
            let (stop, receiver) = shutdown_channel();
            stop.stop(StopReason::Person);
            Session::with(engine, (stop, receiver), Vec::new())
                .join()
                .unwrap();
            assert_eq!(std::fs::read(file(&dir)).unwrap(), old);
            assert!(backups(&dir).is_empty());
        }
    }

    #[test]
    fn a_resume_asked_for_in_the_last_tick_is_dropped() {
        let dir = ScratchDir::new("closing-resume");
        let old = old_run(&dir);
        let builder = base(&dir, true).system("resume", |world: &mut World, _: &SystemCtx| {
            if is_closing(world)
                && let Some(run) = world.resource_mut::<RunSave>()
            {
                run.resume();
            }
        });
        let session = Session::start(boot(builder));
        session.step(3);
        session.stop(StopReason::Person).unwrap();
        assert_eq!(std::fs::read(file(&dir)).unwrap(), old);
        assert!(!dir.join("save/suspend.json.resuming").exists());
        assert!(backups(&dir).is_empty());
    }

    #[test]
    fn a_run_never_resumed_is_kept_as_a_backup() {
        let dir = ScratchDir::new("closing-title");
        let old = old_run(&dir);
        let session = Session::start(boot(game(&dir)));
        session.step(5);
        session.stop(StopReason::Person).unwrap();
        let first = std::fs::read(file(&dir)).unwrap();
        assert_ne!(first, old, "the title's suspend replaced the run");
        assert_eq!(backups(&dir), std::slice::from_ref(&old));

        // A second close from the title keeps the first title save too.
        let session = Session::start(boot(game(&dir)));
        session.step(7);
        session.stop(StopReason::Person).unwrap();
        let kept = backups(&dir);
        assert_eq!(kept.len(), 2);
        assert!(kept.contains(&old) && kept.contains(&first));
    }

    #[test]
    fn a_failed_copy_keeps_the_old_run_and_is_reported() {
        let dir = ScratchDir::new("closing-copy");
        let old = old_run(&dir);
        let hash = ludion_assets::content_hash(&old);
        std::fs::create_dir(dir.join(format!("save/suspend.json.bak.{hash:016x}"))).unwrap();

        let mut engine = boot(game(&dir));
        engine.advance_live();
        assert!(engine.closing_tick());
        assert_eq!(
            engine.run_save_error().expect("reported").code.as_str(),
            "L1400"
        );
        assert_eq!(std::fs::read(file(&dir)).unwrap(), old);

        let session = Session::start(boot(game(&dir)));
        session.step(5);
        session.stop(StopReason::Person).unwrap();
        assert_eq!(std::fs::read(file(&dir)).unwrap(), old);
    }

    #[test]
    fn a_run_resumed_or_written_in_this_session_is_not_backed_up() {
        for request in [RunSave::resume, RunSave::suspend] {
            let dir = ScratchDir::new("closing-own");
            old_run(&dir);
            let mut engine = boot(game(&dir));
            request(engine.world_mut().resource_mut::<RunSave>().unwrap());
            engine.advance_live();
            assert!(engine.closing_tick());
            assert!(file(&dir).exists());
            assert!(backups(&dir).is_empty());
        }
    }

    #[test]
    fn an_ordinary_suspend_over_an_earlier_run_makes_no_backup() {
        let dir = ScratchDir::new("closing-ordinary");
        let old = old_run(&dir);
        let mut engine = boot(game(&dir));
        suspend_now(&mut engine);
        assert_ne!(std::fs::read(file(&dir)).unwrap(), old);
        assert!(backups(&dir).is_empty());
    }

    /// A suspend that could not be staged.
    #[test]
    fn a_failed_suspend_does_not_cost_the_backup() {
        let dir = ScratchDir::new("closing-failed-suspend");
        let old = old_run(&dir);
        let mut engine = boot(game(&dir));
        std::fs::rename(dir.join("save"), dir.join("aside")).unwrap();
        std::fs::write(dir.join("save"), "not a directory").unwrap();
        engine
            .world_mut()
            .resource_mut::<RunSave>()
            .unwrap()
            .suspend();
        engine.advance_live();
        assert!(engine.run_save_error().is_some());
        std::fs::remove_file(dir.join("save")).unwrap();
        std::fs::rename(dir.join("aside"), dir.join("save")).unwrap();
        assert!(engine.closing_tick());
        assert_eq!(backups(&dir), [old]);
    }

    /// Windows refuses a rename over a read-only file: the suspend fails after the session has
    /// looked at the file.
    #[cfg(windows)]
    #[test]
    fn a_suspend_that_fails_to_land_does_not_cost_the_backup() {
        let dir = ScratchDir::new("closing-failed-commit");
        let old = old_run(&dir);
        let mut engine = boot(game(&dir));
        let writable = std::fs::metadata(file(&dir)).unwrap().permissions();
        let mut held = writable.clone();
        held.set_readonly(true);
        std::fs::set_permissions(file(&dir), held).unwrap();
        engine
            .world_mut()
            .resource_mut::<RunSave>()
            .unwrap()
            .suspend();
        engine.advance_live();
        let failed = engine.run_save_error().is_some();
        std::fs::set_permissions(file(&dir), writable).unwrap();
        assert!(failed);
        assert!(engine.closing_tick());
        assert_eq!(backups(&dir), [old]);
    }

    #[test]
    fn a_scene_switch_or_a_load_asked_for_in_the_last_tick_is_dropped() {
        let dir = ScratchDir::new("closing-switch");
        std::fs::write(dir.join("next.yaml"), NEXT).unwrap();
        let builder = base(&dir, true)
            .checkpoints(CheckpointConfig::default())
            .system("leave", |world: &mut World, ctx: &SystemCtx| {
                let closing = is_closing(world);
                if let Some(slots) = world.resource_mut::<Checkpoints>() {
                    if ctx.frame.as_u64() == 0 {
                        slots.capture("a");
                        slots.persist("a");
                    }
                    if closing {
                        slots.load_disk();
                    }
                }
                if closing {
                    if let Some(switch) = world.resource_mut::<SceneSwitch>() {
                        switch.request("next.yaml".to_string(), "gate".to_string(), Vec::new());
                    }
                    suspend(world);
                }
            });
        let mut engine = boot(builder);
        for _ in 0..3 {
            engine.advance_live();
        }
        assert!(engine.closing_tick());
        // The hub's own mover, four ticks on: neither the next scene nor the slot of tick 0.
        let movers: Vec<f32> = engine
            .world_mut()
            .query::<(&Mover,)>()
            .map(|(mover,)| mover.x)
            .collect();
        assert_eq!(movers, [4.0]);
        assert_eq!(engine.frame().as_u64(), 4);
        let saved = envelope(&dir);
        assert_eq!(saved["scene"], "hub");
        assert_eq!(saved["snapshot"]["frame"], 4);
    }

    /// One request of each host sender a tick; the last tick asks the other way round, so each
    /// one is a change.
    fn ask_the_host(world: &mut World, _ctx: &SystemCtx) {
        let closing = is_closing(world);
        world
            .resource_mut::<AudioQueue>()
            .unwrap()
            .play("a.wav", 1.0);
        world.resource_mut::<Rumble>().unwrap().play(RumbleEffect {
            low: 0.5,
            high: 0.5,
            duration: 0.1,
        });
        let lock = world.resource_mut::<CursorLock>().unwrap();
        if closing {
            lock.release();
        } else {
            lock.lock();
        }
        let mode = if closing {
            WindowMode::Windowed
        } else {
            WindowMode::BorderlessFullscreen
        };
        world
            .resource_mut::<Settings>()
            .unwrap()
            .request_window_mode(mode);
    }

    #[test]
    fn the_last_tick_sends_the_host_nothing() {
        let dir = ScratchDir::new("closing-senders");
        let mut engine = boot(base(&dir, false).system("ask", ask_the_host));
        let (audio, sounds) = unbounded();
        let (rumble, thumps) = unbounded();
        let (cursor, grabs) = unbounded();
        let (window, modes) = unbounded();
        engine.set_audio_sender(audio);
        engine.set_rumble_sender(rumble);
        engine.set_cursor_lock_sender(cursor);
        engine.set_window_mode_sender(window);
        // Audio, rumble, cursor lock, window mode.
        let arrived = || {
            [
                sounds.try_iter().count(),
                thumps.try_iter().count(),
                grabs.try_iter().count(),
                modes.try_iter().count(),
            ]
        };
        engine.advance_live();
        assert_eq!(arrived(), [1; 4], "an ordinary tick");
        assert!(engine.closing_tick());
        assert_eq!(arrived(), [0; 4], "the last tick");
    }

    /// A game that resumes on its first tick and is closed in that very tick.
    fn resume_and_close(dir: &Path, saves: bool) -> Session {
        let (stop, receiver) = shutdown_channel();
        let closer = stop.clone();
        let builder = if saves { game(dir) } else { base(dir, true) };
        let builder = builder.system("resume", move |world: &mut World, ctx: &SystemCtx| {
            if ctx.frame.as_u64() == 0
                && let Some(run) = world.resource_mut::<RunSave>()
            {
                run.resume();
                closer.stop(StopReason::Person);
            }
        });
        let session = Session::with(boot(builder), (stop, receiver), Vec::new());
        session
            .intake
            .send(StampedCommand::new(Command::SimResume).0)
            .unwrap();
        session
    }

    #[test]
    fn a_run_resumed_in_the_tick_of_the_stop_is_saved_again() {
        let dir = ScratchDir::new("closing-resumed");
        old_run(&dir);
        resume_and_close(&dir, true).join().unwrap();
        assert!(file(&dir).exists(), "the resumed run was saved again");
        let mut engine = boot(game(&dir));
        engine
            .world_mut()
            .resource_mut::<RunSave>()
            .unwrap()
            .resume();
        engine.advance_live();
        assert!(matches!(
            engine.world().resource::<RunSave>().unwrap().last_resume(),
            Some(ResumeOutcome::Resumed { .. })
        ));

        let dir = ScratchDir::new("closing-resumed-unguarded");
        old_run(&dir);
        resume_and_close(&dir, false).join().unwrap();
        assert!(
            !file(&dir).exists(),
            "a game that ignores closing() is as before"
        );
    }

    /// A sink that starts refusing on request.
    #[derive(Clone, Default)]
    struct FailingSink(Arc<AtomicBool>);

    impl Write for FailingSink {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.flush().map(|()| buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            if self.0.load(Ordering::SeqCst) {
                return Err(std::io::Error::other("the disk is gone"));
            }
            Ok(())
        }
    }

    #[test]
    fn a_recording_that_fails_at_the_stop_still_leaves_the_last_tick() {
        let dir = ScratchDir::new("closing-sink");
        let sink = FailingSink::default();
        let mut engine = boot(game(&dir));
        engine.set_recording(sink.clone()).unwrap();
        let session = Session::start(engine);
        session.step(3);
        sink.0.store(true, Ordering::SeqCst);
        let signal = session.stop.clone();
        let error = session.stop(StopReason::Person).unwrap_err();
        assert_eq!(
            signal.wait_outcome(LIMIT),
            StopOutcome::Finished(Err(error))
        );
        assert!(file(&dir).exists());
    }

    #[test]
    fn an_unwritable_save_leaves_the_old_run_and_stops_cleanly() {
        let dir = ScratchDir::new("closing-unwritable");
        let old = old_run(&dir);
        let session = Session::start(boot(game(&dir)));
        session.step(3);
        std::fs::rename(dir.join("save"), dir.join("aside")).unwrap();
        std::fs::write(dir.join("save"), "not a directory").unwrap();
        session.stop(StopReason::Person).unwrap();
        assert_eq!(std::fs::read(dir.join("aside/suspend.json")).unwrap(), old);
    }

    #[test]
    fn the_last_tick_is_after_the_recording() {
        let builder = |dir: &Path, persist: bool| {
            base(dir, persist).system("last", |world: &mut World, _: &SystemCtx| {
                if is_closing(world) {
                    for (mover,) in world.query::<(&mut Mover,)>() {
                        mover.x += 100.0;
                    }
                    suspend(world);
                }
            })
        };
        let dir = ScratchDir::new("closing-replay");
        let record = |name: &str, reason: StopReason| {
            let path = dir.join(name);
            let mut engine = boot(builder(&dir, true));
            engine
                .set_recording(std::fs::File::create(&path).unwrap())
                .unwrap();
            let session = Session::start(engine);
            session.step(5);
            session.stop(reason).unwrap();
            std::fs::read(path).unwrap()
        };
        let other = record("other.lrp", StopReason::Other);
        let person = record("person.lrp", StopReason::Person);
        assert_eq!(person, other);
        assert!(file(&dir).exists(), "the last tick ran");

        let mut engine = boot(builder(&dir, false));
        let mut live: Vec<(FrameIndex, WorldHash)> =
            vec![(engine.frame(), engine.world_hash().unwrap())];
        engine.execute(Command::SimStep(step_params(5))).unwrap();
        live.push((engine.frame(), engine.world_hash().unwrap()));
        let root = ScratchDir::new("closing-replay-root");
        let replayed = replay_hashes_with(builder(&root, false), &person, &root).unwrap();
        assert_eq!(replayed.first(), live.first());
        assert_eq!(replayed.last(), live.last());
    }

    #[test]
    fn the_outcome_is_published_before_the_engine_drops() {
        struct SlowDrop(crossbeam_channel::Receiver<()>);
        impl Drop for SlowDrop {
            fn drop(&mut self) {
                let _ = self.0.recv();
            }
        }
        let dir = ScratchDir::new("closing-slow-drop");
        let (release, gate) = bounded::<()>(0);
        let held = SlowDrop(gate);
        let builder = game(&dir).system("hold", move |_: &mut World, _: &SystemCtx| {
            let _ = &held;
        });
        let session = Session::start(boot(builder));
        session.stop.stop(StopReason::Other);
        let outcome = session.stop.wait_outcome(Duration::from_secs(10));
        let dropping = !session.sim.is_finished();
        drop(release);
        session.join().unwrap();
        assert_eq!(outcome, StopOutcome::Finished(Ok(())));
        assert!(dropping);
    }

    #[test]
    fn a_stuck_last_tick_is_reported_as_a_tick() {
        let dir = ScratchDir::new("closing-stuck");
        let (entered, inside) = bounded::<()>(1);
        let (release, gate) = bounded::<()>(0);
        let builder = game(&dir).system("gate", move |world: &mut World, _: &SystemCtx| {
            if is_closing(world) {
                let _ = entered.send(());
                let _ = gate.recv();
            }
        });
        let session = Session::start(boot(builder));
        session.step(2);
        session.stop.stop(StopReason::Person);
        let inside = inside.recv_timeout(Duration::from_secs(10));
        let outcome = session.stop.wait_outcome(Duration::from_millis(100));
        let (ended, end) = bounded(1);
        let sim = session.sim;
        // `join_sim` drops the handle it gives up on; `end` still tells when the sim is gone.
        let watcher = thread::spawn(move || ended.send(sim.join()));
        let stuck = join_sim(watcher, Duration::from_millis(100), &session.stop);
        drop(release);
        // The sim thread writes into `dir` until it ends.
        let ended = end.recv_timeout(LIMIT);
        assert!(matches!(ended, Ok(Ok(Ok(())))), "{ended:?}");
        assert!(inside.is_ok(), "the last tick ran");
        assert_eq!(outcome, StopOutcome::Running);
        let stuck = stuck.expect_err("still running");
        assert!(
            stuck.message.contains("still running a sim tick"),
            "{stuck:?}"
        );
    }
}
