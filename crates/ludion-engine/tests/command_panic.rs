//! A panicking command handler is a diagnostic, not a dead host (`L4016`), and a speed change
//! re-bases the live loop's tick deadline (`L4001` bounds the factor).
//!
//! The command-path twin of `system_panic.rs`: a handler that panics used to unwind `run_live`, drop
//! the engine and leave a host that answered `L3009` to everything. These tests pin the replacement
//! over a real [`run_live`] thread: the request gets `L4016`, the sim pauses, the next request is
//! answered, and the thread ends cleanly.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crossbeam_channel::{Sender, unbounded};
use ludion_core::diagnostics::Diagnostic;
use ludion_core::ids::EntityId;
use ludion_ecs::{SystemCtx, World};
use ludion_engine::live::{ShutdownSignal, StampedCommand, run_live, shutdown_channel};
use ludion_engine::{Dispatched, Engine, EngineBuilder};
use ludion_protocol::command::{
    ComponentGetParams, ComponentSetParams, SceneLoadParams, SimSetSpeedParams, SimStepParams,
};
use ludion_protocol::{Command, ResponseBody};
use ludion_testkit::ScratchDir;
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Value, json};

const PANIC_TEXT: &str = "the fuse blew";

/// A component whose registry deserialization panics when armed — a handler bug on demand, since
/// `component.set` deserializes inside the handler.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug)]
struct Fuse {
    #[serde(deserialize_with = "blow_when_armed")]
    armed: bool,
}

fn blow_when_armed<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    let armed = bool::deserialize(deserializer)?;
    assert!(!armed, "{PANIC_TEXT}");
    Ok(armed)
}

/// The profile a load carries into the new world, so reading it panics after the world swap.
#[derive(Serialize, Deserialize, JsonSchema, Default, Clone, Debug)]
struct Save {
    #[serde(deserialize_with = "blow_the_load")]
    deaths: u32,
}

static LOAD_ARMED: AtomicBool = AtomicBool::new(false);
/// Held by every test that arms [`LOAD_ARMED`].
static LOAD_TESTS: Mutex<()> = Mutex::new(());

fn blow_the_load<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u32, D::Error> {
    assert!(!LOAD_ARMED.load(Ordering::SeqCst), "{PANIC_TEXT}");
    u32::deserialize(deserializer)
}

/// Panics the free-running tick while armed.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug)]
struct Spark {
    armed: bool,
}

fn burn(world: &mut World, _ctx: &SystemCtx) {
    let armed = world.query::<(&Spark,)>().any(|(spark,)| spark.armed);
    assert!(!armed, "{PANIC_TEXT}");
}

/// Panics the command that reads it while [`SHY_ARMED`].
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug)]
struct Shy {
    #[serde(serialize_with = "blow_when_read")]
    armed: bool,
}

static SHY_ARMED: AtomicBool = AtomicBool::new(false);

fn blow_when_read<S: Serializer>(armed: &bool, serializer: S) -> Result<S::Ok, S::Error> {
    assert!(!SHY_ARMED.load(Ordering::SeqCst), "{PANIC_TEXT}");
    serializer.serialize_bool(*armed)
}

const LOADED: &str = "\
format: 1
entities:
  - name: wire
    components:
      Fuse:
        armed: false
      Spark:
        armed: false
      Shy:
        armed: false
";

const SCENE: &str = "\
format: 1
entities:
  - name: wire
    components:
      Fuse:
        armed: false
";

/// A [`run_live`] loop on its own thread over the one-entity fuse scene, plus the entity to target.
struct Session {
    intake: Sender<StampedCommand>,
    shutdown: ShutdownSignal,
    handle: Option<JoinHandle<Result<(), Diagnostic>>>,
    fuse: EntityId,
    _root: Option<ScratchDir>,
}

impl Session {
    fn start() -> Session {
        let mut engine: Engine = EngineBuilder::new()
            .components(|registry| registry.register::<Fuse>("Fuse"))
            .build()
            .expect("the test engine builds");
        engine.load_inline_scene(SCENE).expect("the scene loads");
        Session::serve(engine, None)
    }

    /// The same scene, read from a file in a root of its own, so `scene.load` can read it again.
    fn over_a_file() -> Session {
        let root = ScratchDir::new("command-panic-load");
        std::fs::write(root.join("fuse.yaml"), SCENE).unwrap();
        let mut engine: Engine = EngineBuilder::new()
            .project_root(root.path())
            .components(|registry| registry.register::<Fuse>("Fuse"))
            .build()
            .expect("the test engine builds");
        engine
            .execute(Command::SceneLoad(SceneLoadParams {
                path: "fuse.yaml".into(),
            }))
            .expect("the scene loads");
        Session::serve(engine, Some(root))
    }

    /// A file-backed engine whose next `scene.load` can panic after the world swap, with a system
    /// that can panic a tick and a component that can panic a read.
    fn for_loads(tag: &str) -> Session {
        let root = ScratchDir::new(&format!("command-panic-{tag}"));
        std::fs::write(root.join("fuse.yaml"), LOADED).unwrap();
        // A load reads the save after it has swapped the world in.
        std::fs::create_dir(root.join("save")).unwrap();
        std::fs::write(
            root.join("save/profile.yaml"),
            "format: 1\nkind: profile\ndeaths: 3\n",
        )
        .unwrap();
        let mut engine: Engine = EngineBuilder::new()
            .project_root(root.path())
            .profile::<Save>()
            .components(|registry| {
                registry.register::<Fuse>("Fuse")?;
                registry.register::<Spark>("Spark")?;
                registry.register::<Shy>("Shy")?;
                Ok(())
            })
            .system("burn", burn)
            .build()
            .expect("the test engine builds");
        engine
            .execute(Command::SceneLoad(SceneLoadParams {
                path: "fuse.yaml".into(),
            }))
            .expect("the scene loads");
        Session::serve(engine, Some(root))
    }

    fn serve(mut engine: Engine, root: Option<ScratchDir>) -> Session {
        let fuse = engine
            .world_mut()
            .query_ids::<(&Fuse,)>()
            .map(|(id, _)| id)
            .next()
            .expect("the scene has the fuse entity");

        let (intake, intake_rx) = unbounded();
        let (shutdown, shutdown_rx) = shutdown_channel();
        let handle = thread::spawn(move || run_live(engine, intake_rx, shutdown_rx, None));
        Session {
            intake,
            shutdown,
            handle: Some(handle),
            fuse,
            _root: root,
        }
    }

    fn try_send(&self, command: Command) -> Result<Dispatched, Diagnostic> {
        let (stamped, reply) = StampedCommand::new(command);
        self.intake.send(stamped).unwrap();
        reply
            .recv_timeout(Duration::from_secs(5))
            .expect("the sim thread replied in time — a dead one would time out here")
    }

    fn send(&self, command: Command) -> Dispatched {
        self.try_send(command).expect("command succeeded")
    }

    fn set_fuse(&self, armed: bool) -> Result<Dispatched, Diagnostic> {
        self.try_send(Command::ComponentSet(ComponentSetParams {
            entity: self.fuse,
            component: "Fuse".into(),
            value: serde_json::json!({ "armed": armed }),
        }))
    }

    fn set_speed(&self, speed: f64) {
        self.send(Command::SimSetSpeed(SimSetSpeedParams { speed }));
    }

    fn load(&self) -> Result<Dispatched, Diagnostic> {
        self.try_send(Command::SceneLoad(SceneLoadParams {
            path: "fuse.yaml".into(),
        }))
    }

    /// The `run` object of `engine.describe`.
    fn run(&self) -> Value {
        match self.send(Command::EngineDescribe).body {
            ResponseBody::EngineDescription { description } => description["run"].clone(),
            other => panic!("{other:?}"),
        }
    }

    fn load_into_panic(&self) {
        LOAD_ARMED.store(true, Ordering::SeqCst);
        let error = self.load().expect_err("the load panics");
        assert_eq!(error.code.as_str(), "L4016");
        LOAD_ARMED.store(false, Ordering::SeqCst);
    }

    fn set(&self, component: &str, armed: bool) -> Result<Dispatched, Diagnostic> {
        self.try_send(Command::ComponentSet(ComponentSetParams {
            entity: self.fuse,
            component: component.into(),
            value: json!({ "armed": armed }),
        }))
    }

    /// A `sim.step` whose tick runs and whose hash then panics on [`Shy`].
    fn step_into_panic(&self) {
        SHY_ARMED.store(true, Ordering::SeqCst);
        let step = self.try_send(Command::SimStep(SimStepParams {
            ticks: 1,
            hash: true,
        }));
        SHY_ARMED.store(false, Ordering::SeqCst);
        let error = step.expect_err("the hash panics");
        assert_eq!(error.code.as_str(), "L4016");
    }

    fn wait_for_tick_panic(&self) {
        let deadline = crossbeam_channel::after(Duration::from_secs(4));
        while self.run()["state"] != "paused" {
            assert!(deadline.try_recv().is_err(), "the tick panics");
            thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(self.run()["panic"]["code"], "L4007");
    }

    fn frame(&self) -> u64 {
        self.send(Command::SimHash).frame.as_u64()
    }

    /// Polls `sim.hash` until the frame stamp reaches `target`; `false` once `within` has elapsed.
    /// The deadline is a channel timer, since the sim-side lint bans `Instant::now` in tests too.
    fn reaches_frame(&self, target: u64, within: Duration) -> bool {
        let deadline = crossbeam_channel::after(within);
        while deadline.try_recv().is_err() {
            if self.frame() >= target {
                return true;
            }
            thread::sleep(Duration::from_millis(2));
        }
        false
    }

    /// Signals the loop and joins it, returning whether the sim thread ended without a panic.
    fn finish(mut self) -> bool {
        self.shutdown.signal();
        self.handle.take().expect("not yet joined").join().is_ok()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.shutdown.signal();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[test]
fn a_panicking_command_answers_l4016_pauses_and_the_host_keeps_serving() {
    let session = Session::start();
    session.send(Command::SimResume);

    let error = session
        .set_fuse(true)
        .expect_err("the panicking handler answers with a diagnostic, not an Ack");
    assert_eq!(error.code.as_str(), "L4016");
    assert!(
        error.message.contains("component.set") && error.message.contains(PANIC_TEXT),
        "the diagnostic names the method and quotes the payload: {}",
        error.message
    );
    assert!(error.help.is_some(), "L4016 carries a likely fix");

    // The host still answers, and the sim was told to run but is paused: the frame stamp holds still.
    let first = session.frame();
    thread::sleep(Duration::from_millis(120));
    assert_eq!(
        session.frame(),
        first,
        "a resumed sim must not tick on after a command panic"
    );

    // A well-formed command still works on the same host.
    session
        .set_fuse(false)
        .expect("a disarmed fuse is accepted");
    assert!(session.finish(), "the sim thread ends cleanly");
}

#[test]
fn a_load_runs_again_after_a_command_panic_stopped_a_running_game() {
    let session = Session::over_a_file();
    session.send(Command::SimResume);
    session
        .set_fuse(true)
        .expect_err("the panicking handler answers with a diagnostic");

    let ResponseBody::EngineDescription { description } =
        session.send(Command::EngineDescribe).body
    else {
        panic!("describe answers with a description");
    };
    assert_eq!(description["run"]["state"], "paused");
    assert_eq!(description["run"]["panic"]["code"], "L4016");

    session.send(Command::SceneLoad(SceneLoadParams {
        path: "fuse.yaml".into(),
    }));
    assert!(
        session.reaches_frame(3, Duration::from_secs(4)),
        "the loaded scene runs"
    );
    assert!(session.finish(), "the sim thread ends cleanly");
}

#[test]
fn a_speed_change_rebases_the_tick_deadline() {
    let session = Session::start();
    session.send(Command::SimResume);

    // At 1/64 the next tick is ~1.07 s out. Wait for one to land so the loop has scheduled the
    // *following* deadline at that slow period.
    session.set_speed(1.0 / 64.0);
    let start = session.frame();
    assert!(
        session.reaches_frame(start + 1, Duration::from_secs(4)),
        "the slow loop still ticks"
    );

    // Pre-fix the deadline stayed ~1 s out and this stalled; re-based, three ticks at 64x take a
    // few milliseconds, so 500 ms is a wide margin for a loaded box.
    session.set_speed(64.0);
    let slow = session.frame();
    assert!(
        session.reaches_frame(slow + 3, Duration::from_millis(500)),
        "raising the speed must take effect without waiting out the slow deadline"
    );
}

#[test]
fn a_load_that_panics_while_paused_leaves_the_pause_and_the_speed() {
    let _serial = LOAD_TESTS.lock().unwrap_or_else(PoisonError::into_inner);
    let session = Session::for_loads("paused");
    session.send(Command::SimPause);
    session.set_speed(0.25);
    session.load_into_panic();
    let after = session.run();
    assert_eq!(after["state"], "paused", "{after}");
    assert_eq!(after["speed"], 0.25, "{after}");

    session.load().expect("the next load works");
    let loaded = session.run();
    assert_eq!(loaded["state"], "paused", "{loaded}");
    assert_eq!(loaded["speed"], 0.25, "{loaded}");
    assert!(session.finish(), "the sim thread ends cleanly");
}

#[test]
fn a_load_that_panics_while_running_runs_again_at_its_speed_after_the_next() {
    let _serial = LOAD_TESTS.lock().unwrap_or_else(PoisonError::into_inner);
    let session = Session::for_loads("running");
    session.send(Command::SimResume);
    session.set_speed(2.0);
    session.load_into_panic();
    let after = session.run();
    assert_eq!(after["state"], "paused", "{after}");
    assert_eq!(after["speed"], 2.0, "{after}");

    session.load().expect("the next load works");
    let loaded = session.run();
    assert_eq!(loaded["state"], "running", "{loaded}");
    assert_eq!(loaded["speed"], 2.0, "{loaded}");
    assert!(session.finish(), "the sim thread ends cleanly");
}

#[test]
fn a_load_that_panics_keeps_that_a_tick_panic_had_stopped_the_game() {
    let _serial = LOAD_TESTS.lock().unwrap_or_else(PoisonError::into_inner);
    let session = Session::for_loads("after-tick");
    session.send(Command::SimPause);
    session.set("Spark", true).expect("armed");
    session.send(Command::SimResume);
    session.wait_for_tick_panic();
    session.load_into_panic();

    session.load().expect("the next load works");
    let loaded = session.run();
    assert_eq!(loaded["state"], "running", "{loaded}");
    assert!(session.finish(), "the sim thread ends cleanly");
}

#[test]
fn a_step_that_panics_in_a_running_game_leaves_the_pause_after_a_load() {
    let _serial = LOAD_TESTS.lock().unwrap_or_else(PoisonError::into_inner);
    let session = Session::for_loads("step");
    session.send(Command::SimResume);
    session.step_into_panic();

    session.load().expect("the next load works");
    let loaded = session.run();
    assert_eq!(loaded["state"], "paused", "{loaded}");
    assert!(session.finish(), "the sim thread ends cleanly");
}

#[test]
fn a_step_that_panics_on_an_unasked_pause_leaves_the_pause_after_a_load() {
    let _serial = LOAD_TESTS.lock().unwrap_or_else(PoisonError::into_inner);
    let session = Session::for_loads("step-after-panic");
    session.send(Command::SimResume);
    session.set("Fuse", true).expect_err("the set panics");
    session.step_into_panic();

    session.load().expect("the next load works");
    let loaded = session.run();
    assert_eq!(loaded["state"], "paused", "{loaded}");
    assert!(session.finish(), "the sim thread ends cleanly");
}

#[test]
fn a_command_that_panics_counts_as_an_edit_only_if_it_edits() {
    let _serial = LOAD_TESTS.lock().unwrap_or_else(PoisonError::into_inner);
    let session = Session::for_loads("edits");
    session.send(Command::SimPause);
    let edits = |session: &Session| session.run()["edits"].as_u64().expect("a count");
    let start = edits(&session);

    session.set("Fuse", true).expect_err("the set panics");
    assert_eq!(
        edits(&session),
        start + 1,
        "a set may have changed the world"
    );

    SHY_ARMED.store(true, Ordering::SeqCst);
    let error = session
        .try_send(Command::ComponentGet(ComponentGetParams {
            entity: session.fuse,
            component: "Shy".into(),
        }))
        .expect_err("the read panics");
    SHY_ARMED.store(false, Ordering::SeqCst);
    assert_eq!(error.code.as_str(), "L4016");
    assert_eq!(edits(&session), start + 1, "a read counts nothing");
    assert!(session.finish(), "the sim thread ends cleanly");
}
