//! What a live host writes to stderr when something fails at run time: each fault once, its cause
//! first; and how long the session's list keeps it. A stderr case re-runs this test binary as a host
//! and reads all it wrote. No GPU: the missing texture fails at extract, and a fake present backend
//! stands in for the window.

use ludion_testkit::ScratchDir;
use std::io::Read;
use std::path::Path;
use std::process::{Child, Command as Process, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use crossbeam_channel::unbounded;
use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_ecs::{SystemCtx, World};
use ludion_engine::diagnostics::report;
use ludion_engine::live::{StampedCommand, run_live, shutdown_channel};
use ludion_engine::{
    CheckpointConfig, Checkpoints, Engine, EngineBuilder, ReplayPlayback, ReplayPlaybackConfig,
    RunRecording, RunRecordingConfig, SceneSwitch, Visibility,
};
use ludion_protocol::Command;
use ludion_protocol::ResponseBody;
use ludion_protocol::command::{EngineRestoreParams, SceneLoadParams, SimStepParams};
use ludion_renderer::{PresentBackend, PresentOutcome, PresentPacket, ProbeResolve};

const CASE: &str = "LUDION_FAULT_STDERR_CASE";
const DIR: &str = "LUDION_FAULT_STDERR_DIR";
const BOUND: Duration = Duration::from_secs(60);
/// `MAX_COMMANDS_PER_DRAIN` of `src/live.rs`: with fewer, `fatal_taken` would test nothing.
const MOST_A_DRAIN_TAKES: usize = 1024;

const REPORTED: &str = "reported before the panic";
/// How many times the bad sprite comes into view before a case is judged.
const SHOWN_WANTED: u64 = 5;

/// The scene a playback returns to.
const HUB_SCENE: &str = "format: 1\nname: hub\nseed: 5\nentities: []\n";

const EMPTY_SCENE: &str = "format: 1\nentities: []\n";
const SPRITE_SCENE: &str = "\
format: 1
entities:
  - name: camera
    components:
      Transform:
        translation:
          - 0.0
          - 0.0
          - 5.0
      Camera:
        projection:
          type: perspective
          fov_y_deg: 50.0
  - name: sprite
    components:
      Transform: {}
      Sprite:
        texture: does-not-exist.png
        size:
          - 1.0
          - 1.0
      Visibility:
        visible: false
";

static PANICS: AtomicU64 = AtomicU64::new(0);
/// Set to make [`doom`] panic, once.
static DOOMED: AtomicBool = AtomicBool::new(false);
static TICKS: AtomicU64 = AtomicU64::new(0);
/// Times the sprite has gone from hidden to shown.
static SHOWN: AtomicU64 = AtomicU64::new(0);
/// Frames the backend drew: each one is a render that succeeded.
static DRAWN: AtomicU64 = AtomicU64::new(0);
/// Renders the failing backend was asked for.
static REFUSED: AtomicU64 = AtomicU64::new(0);

fn fail(world: &mut World, _ctx: &SystemCtx) {
    report(world, code::PROFILE_SAVE_FAILED, "cause", REPORTED);
    PANICS.fetch_add(1, Ordering::SeqCst);
    panic!("the fault under test");
}

/// Panics only when armed, which a recording made before never saw.
fn doom(_: &mut World, _: &SystemCtx) {
    if DOOMED.swap(false, Ordering::SeqCst) {
        PANICS.fetch_add(1, Ordering::SeqCst);
        panic!("the fault under test");
    }
}

/// Shows and hides the sprite every few ticks, so renders that succeed come between the failures.
fn blink(world: &mut World, _ctx: &SystemCtx) {
    let visible = TICKS.fetch_add(1, Ordering::SeqCst) / 4 % 2 == 1;
    for (visibility,) in world.query::<(&mut Visibility,)>() {
        if visible && !visibility.visible {
            SHOWN.fetch_add(1, Ordering::SeqCst);
        }
        visibility.visible = visible;
    }
}

struct Window;

impl PresentBackend for Window {
    fn render(&mut self, _: &PresentPacket) -> Result<(), Diagnostic> {
        DRAWN.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    fn present(&mut self) -> Result<PresentOutcome, Diagnostic> {
        thread::sleep(Duration::from_millis(2));
        Ok(PresentOutcome::Presented)
    }
    fn probe_resolve(&self) -> Option<ProbeResolve> {
        None
    }
    fn reload_shader(&mut self, _: &str, _: String) -> Result<u64, Diagnostic> {
        Ok(0)
    }
    fn idle(&self) -> bool {
        false
    }
}

/// A window whose every render fails the same way.
struct BrokenWindow;

impl PresentBackend for BrokenWindow {
    fn render(&mut self, _: &PresentPacket) -> Result<(), Diagnostic> {
        REFUSED.fetch_add(1, Ordering::SeqCst);
        Err(Diagnostic::new(
            code::RENDER_READBACK_FAILED,
            "the window cannot draw",
        ))
    }
    fn present(&mut self) -> Result<PresentOutcome, Diagnostic> {
        thread::sleep(Duration::from_millis(2));
        Ok(PresentOutcome::Presented)
    }
    fn probe_resolve(&self) -> Option<ProbeResolve> {
        None
    }
    fn reload_shader(&mut self, _: &str, _: String) -> Result<u64, Diagnostic> {
        Ok(0)
    }
    fn idle(&self) -> bool {
        false
    }
}

// The bound on waiting is a wall-clock one; no sim code reads it.
#[allow(clippy::disallowed_methods)]
fn wait_for(mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + BOUND;
    while !done() {
        assert!(Instant::now() < deadline, "timed out after {BOUND:?}");
        thread::sleep(Duration::from_millis(2));
    }
}

fn engine(case: &str, dir: &Path) -> Engine {
    let mut builder = EngineBuilder::new().project_root(dir);
    builder = match case {
        "panic" => builder.system("fail", fail),
        "texture" | "texture_reload" => builder.system("blink", blink),
        _ => builder,
    };
    let mut engine = builder
        .build()
        .expect("the test engine builds")
        .with_render_size(160, 90);
    match case {
        "texture" | "texture_reload" => {
            engine.load_inline_scene(SPRITE_SCENE).expect("loads");
            engine.attach_present_backend(Box::new(Window));
        }
        "presenter" | "presenter_reload" => {
            engine.load_inline_scene(EMPTY_SCENE).expect("loads");
            engine.attach_present_backend(Box::new(BrokenWindow));
        }
        "fatal" | "fatal_stopped" | "fatal_orphaned" | "fatal_shutdown" | "fatal_taken" => {
            engine.load_inline_scene(EMPTY_SCENE).expect("loads");
            engine.queue_render_fault(Diagnostic::new(code::RENDER_DEVICE_LOST, "test fault"));
        }
        _ => {
            engine.load_inline_scene(EMPTY_SCENE).expect("loads");
        }
    }
    engine
}

/// An engine with a replay playing in place, armed to panic on its next tick.
fn playing(dir: &Path) -> Engine {
    std::fs::write(dir.join("hub.yaml"), HUB_SCENE).expect("the scene writes");
    let boot = || {
        let mut engine = Engine::builder()
            .project_root(dir)
            .run_recordings(RunRecordingConfig::default())
            .replay_playback(ReplayPlaybackConfig::default())
            .persist_profile()
            .system("doom", doom)
            .build()
            .expect("the test engine builds");
        engine.load_inline_scene(HUB_SCENE).expect("loads");
        engine
    };
    fn recording(engine: &mut Engine) -> &mut RunRecording {
        engine.world_mut().resource_mut::<RunRecording>().unwrap()
    }
    let mut engine = boot();
    recording(&mut engine).start("run");
    for _ in 0..5 {
        engine.advance_live();
    }
    recording(&mut engine).stop();
    engine.advance_live();

    let mut engine = boot();
    engine
        .world_mut()
        .resource_mut::<ReplayPlayback>()
        .unwrap()
        .play("run", "hub.yaml");
    engine.advance_live();
    assert_eq!(engine.playing(), Some("run"));
    DOOMED.store(true, Ordering::SeqCst);
    engine
}

/// The child: runs one case, through the live loop unless the case is `offline`.
#[test]
#[ignore = "the child process of the tests below"]
fn child() {
    let (Ok(case), Some(dir)) = (std::env::var(CASE), std::env::var_os(DIR)) else {
        return;
    };
    let dir = Path::new(&dir);
    if case == "offline" {
        let mut engine = engine("panic", dir);
        let error = engine
            .execute(Command::SimStep(SimStepParams {
                ticks: 1,
                hash: false,
            }))
            .expect_err("the step that panics answers with it");
        assert_eq!(error.code, code::SYSTEM_PANICKED);
        return;
    }
    let engine = if case == "playback" {
        playing(dir)
    } else {
        engine(&case, dir)
    };
    let (intake, intake_rx) = unbounded();
    let (shutdown, shutdown_rx) = shutdown_channel();
    // The way out is ready before the loop starts.
    if let Some(way_out) = case.strip_prefix("fatal_") {
        let queue = |command| {
            let (stamped, _reply) = StampedCommand::new(command);
            intake.send(stamped).expect("the intake is open");
        };
        match way_out {
            "stopped" => shutdown.signal(),
            "orphaned" => drop(intake),
            "shutdown" => queue(Command::EngineShutdown),
            // One past the most a drain takes, so a whole pass runs before the way out.
            "taken" => {
                (0..MOST_A_DRAIN_TAKES).for_each(|_| queue(Command::SimHash));
                queue(Command::EngineShutdown);
            }
            _ => unreachable!("no such way out"),
        }
        run_live(engine, intake_rx, shutdown_rx, None).expect("a clean stop");
        return;
    }
    let sim = thread::spawn(move || run_live(engine, intake_rx, shutdown_rx, None));
    let send = |command| {
        let (stamped, reply) = StampedCommand::new(command);
        intake.send(stamped).expect("the loop is running");
        reply
            .recv_timeout(BOUND)
            .expect("the loop replies")
            .expect("the command succeeds");
    };
    match case.as_str() {
        "panic" => {
            wait_for(|| PANICS.load(Ordering::SeqCst) == 1);
            send(Command::SimResume);
            wait_for(|| PANICS.load(Ordering::SeqCst) == 2);
        }
        "texture" => wait_for(|| SHOWN.load(Ordering::SeqCst) >= SHOWN_WANTED),
        "texture_reload" => {
            wait_for(|| SHOWN.load(Ordering::SeqCst) >= SHOWN_WANTED);
            send(Command::SceneLoad(SceneLoadParams {
                path: "main.yaml".to_string(),
            }));
            let before = SHOWN.load(Ordering::SeqCst);
            wait_for(|| SHOWN.load(Ordering::SeqCst) >= before + SHOWN_WANTED);
        }
        "presenter" => wait_for(|| REFUSED.load(Ordering::SeqCst) >= SHOWN_WANTED),
        "presenter_reload" => {
            wait_for(|| REFUSED.load(Ordering::SeqCst) >= SHOWN_WANTED);
            send(Command::SceneLoad(SceneLoadParams {
                path: "main.yaml".to_string(),
            }));
            let before = REFUSED.load(Ordering::SeqCst);
            wait_for(|| REFUSED.load(Ordering::SeqCst) >= before + SHOWN_WANTED);
        }
        "playback" => wait_for(|| PANICS.load(Ordering::SeqCst) == 1),
        _ => {}
    }
    // Two round trips: the pass between them has absorbed what the last tick left.
    send(Command::SimHash);
    send(Command::SimHash);
    if case.starts_with("texture") {
        assert!(DRAWN.load(Ordering::SeqCst) > 0, "good frames came between");
    }
    shutdown.signal();
    sim.join().expect("the sim thread").expect("a clean stop");
}

/// Kills the child if the test ends while it still runs.
struct Reaped(Child);

impl Drop for Reaped {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Runs `case` in a child and returns everything it wrote to stderr.
fn stderr_of(case: &str) -> String {
    let dir = ScratchDir::new(&format!("fault-stderr-{case}"));
    std::fs::write(dir.join("main.yaml"), SPRITE_SCENE).unwrap();
    let mut child = Reaped(
        Process::new(std::env::current_exe().unwrap())
            .args([
                "fault_stderr::child",
                "--exact",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(CASE, case)
            .env(DIR, dir.path())
            .env("LUDION_FORBID_GPU", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut pipe = child.0.stderr.take().unwrap();
    // Read as the child writes, so a full pipe cannot stall it.
    let reader = thread::spawn(move || {
        let mut text = String::new();
        pipe.read_to_string(&mut text).map(|_| text)
    });
    let mut status = None;
    wait_for(|| {
        status = child.0.try_wait().unwrap();
        status.is_some()
    });
    let stderr = reader.join().unwrap().unwrap();
    assert!(
        status.is_some_and(|status| status.success()),
        "the `{case}` child failed:\n{stderr}"
    );
    let _ = std::fs::remove_dir_all(&dir);
    stderr
}

fn count(text: &str, needle: &str) -> usize {
    text.matches(needle).count()
}

#[test]
fn a_repeating_panic_prints_once_after_its_cause() {
    let stderr = stderr_of("panic");
    assert_eq!(count(&stderr, REPORTED), 1, "{stderr}");
    assert_eq!(count(&stderr, "error[L4007]"), 1, "{stderr}");
    assert!(
        stderr.find(REPORTED) < stderr.find("error[L4007]"),
        "{stderr}"
    );
}

#[test]
fn a_render_failure_that_comes_and_goes_prints_once() {
    let stderr = stderr_of("texture");
    assert_eq!(count(&stderr, "error[L1101]"), 1, "{stderr}");
    assert!(stderr.contains("does-not-exist.png"), "{stderr}");
}

#[test]
fn a_loaded_scene_prints_its_render_failure_again() {
    let stderr = stderr_of("texture_reload");
    assert_eq!(count(&stderr, "error[L1101]"), 2, "{stderr}");
}

#[test]
fn a_loaded_scene_prints_the_windows_failure_again() {
    assert_eq!(count(&stderr_of("presenter"), "error[L2005]"), 1);
    let stderr = stderr_of("presenter_reload");
    assert_eq!(count(&stderr, "error[L2005]"), 2, "{stderr}");
}

#[test]
fn a_fatal_fault_with_no_listener_prints_once() {
    let stderr = stderr_of("fatal");
    assert_eq!(count(&stderr, "error[L2011]"), 1, "{stderr}");
}

/// However the loop ends, and whether or not a pass had taken the fault by then.
#[test]
fn a_fatal_fault_is_printed_once_on_every_way_out() {
    thread::scope(|scope| {
        for case in [
            "fatal_stopped",
            "fatal_orphaned",
            "fatal_shutdown",
            "fatal_taken",
        ] {
            scope.spawn(move || {
                let stderr = stderr_of(case);
                assert_eq!(count(&stderr, "error[L2011]"), 1, "{case}: {stderr}");
            });
        }
    });
}

#[test]
fn a_caller_that_drives_the_ticks_says_the_panic_itself() {
    let stderr = stderr_of("offline");
    assert_eq!(count(&stderr, REPORTED), 1, "{stderr}");
    assert_eq!(count(&stderr, "error[L4007]"), 0, "{stderr}");
}

#[test]
fn a_panic_in_a_playback_is_said_only_as_its_failure() {
    let stderr = stderr_of("playback");
    assert_eq!(count(&stderr, "warning[L1405]"), 1, "{stderr}");
    assert_eq!(count(&stderr, "error[L4007]"), 0, "{stderr}");
}

/// The scene a switch goes to.
const NEXT_SCENE: &str =
    "format: 1\nentities:\n  - name: gate\n    components:\n      Transform: {}\n";

fn note(world: &mut World, _ctx: &SystemCtx) {
    report(world, code::PROFILE_SAVE_FAILED, "cause", REPORTED);
}

fn grow(world: &mut World, _ctx: &SystemCtx) {
    world.spawn();
}

fn leave(world: &mut World, ctx: &SystemCtx) {
    if ctx.frame.as_u64() == 2
        && let Some(switch) = world.resource_mut::<SceneSwitch>()
    {
        switch.request("next.yaml".to_string(), "gate".to_string(), Vec::new());
    }
}

fn step(engine: &mut Engine, ticks: u64) {
    engine
        .execute(Command::SimStep(SimStepParams { ticks, hash: false }))
        .expect("the ticks run");
}

/// The numbers of the listed entries.
fn listed(engine: &Engine) -> Vec<u64> {
    let entries = engine.reported_diagnostics().entries();
    entries.iter().map(|entry| entry.number).collect()
}

#[test]
fn a_scene_switch_keeps_the_list() {
    let dir = ScratchDir::new("fault-list");
    std::fs::write(dir.join("next.yaml"), NEXT_SCENE).unwrap();
    let mut engine = EngineBuilder::new()
        .project_root(dir.path())
        .system("note", note)
        .system("leave", leave)
        .build()
        .unwrap();
    engine.load_inline_scene(EMPTY_SCENE).unwrap();
    step(&mut engine, 2);
    assert_eq!(listed(&engine), [1]);
    step(&mut engine, 3);
    assert_eq!(engine.world().entity_count(), 1, "the switch happened");
    assert_eq!(listed(&engine), [1]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_checkpoint_restore_keeps_the_list_and_a_load_or_restore_clears_it() {
    let mut engine = EngineBuilder::new()
        .checkpoints(CheckpointConfig { max_slots: 2 })
        .system("note", note)
        .system("grow", grow)
        .build()
        .unwrap();
    engine.load_inline_scene(EMPTY_SCENE).unwrap();
    let checkpoints = |engine: &mut Engine, ask: fn(&mut Checkpoints)| {
        ask(engine.world_mut().resource_mut::<Checkpoints>().unwrap());
        step(engine, 1);
    };
    checkpoints(&mut engine, |store| store.capture("a"));
    step(&mut engine, 3);
    checkpoints(&mut engine, |store| store.restore("a"));
    assert_eq!(engine.world().entity_count(), 1, "the restore happened");
    assert_eq!(listed(&engine), [1]);

    let snapshot = match engine.execute(Command::EngineSnapshot).unwrap().body {
        ResponseBody::Snapshot { snapshot } => snapshot,
        other => panic!("expected a snapshot, got {other:?}"),
    };
    engine
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .unwrap();
    assert_eq!(listed(&engine), [0u64; 0]);

    // The next world reports afresh, under a number not used before.
    engine.load_inline_scene(EMPTY_SCENE).unwrap();
    step(&mut engine, 1);
    assert_eq!(listed(&engine), [2]);
    engine.load_inline_scene(EMPTY_SCENE).unwrap();
    assert_eq!(listed(&engine), [0u64; 0]);
}

#[test]
fn reports_do_not_move_the_world_hash() {
    let run = |reports: bool| {
        let mut builder = EngineBuilder::new().system("grow", grow);
        if reports {
            builder = builder.system("note", note);
        }
        let mut engine = builder.build().unwrap();
        engine.load_inline_scene(EMPTY_SCENE).unwrap();
        step(&mut engine, 5);
        assert_eq!(listed(&engine).len(), usize::from(reports));
        engine.world_hash().unwrap()
    };
    assert_eq!(run(true), run(false));
}
