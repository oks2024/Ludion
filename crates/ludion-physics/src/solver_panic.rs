//! A panic on the solver's threads returns to the caller with its location, and physics goes on.
//! In the crate because the panics are injected through the solver pipeline.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::Duration;

use ludion_core::ids::EntityId;
use ludion_core::time::{FrameIndex, TickRate};
use ludion_core::{panic_capture, par};
use ludion_ecs::{Schedule, SystemCtx, SystemPanic, World};
use ludion_spatial::{Body, Collider, RigidBody, Shape, Velocity};
use rapier3d::pipeline::PhysicsPipeline;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{NoParent, PhysicsPose, PhysicsSpace, PhysicsWorld, install};

const THREADS: [usize; 3] = [1, 2, 8];
/// Boxes along each side of the floor: enough contact chunks for eight solver workers.
const SIDE: u32 = 24;

const CLAIM: &str = "injected solver panic in a claimed batch";
const ENTRY: &str = "injected solver panic at worker entry";
const DETECT: &str = "injected panic after the broad phase";
const OPTIMIZE: &str = "injected panic in the deferred BVH optimize";

#[derive(Serialize, Deserialize, JsonSchema, Clone)]
struct Pose {
    translation: [f32; 3],
    rotation: [f32; 4],
}

impl PhysicsPose for Pose {
    fn translation(&self) -> [f32; 3] {
        self.translation
    }
    fn set_translation(&mut self, translation: [f32; 3]) {
        self.translation = translation;
    }
    fn rotation_quat(&self) -> [f32; 4] {
        self.rotation
    }
    fn set_rotation_quat(&mut self, rotation: [f32; 4]) {
        self.rotation = rotation;
    }
}

struct Scene {
    world: World,
    schedule: Schedule,
    boxes: Vec<EntityId>,
    frame: u64,
}

impl Scene {
    /// [`SIDE`]² touching boxes on one static floor, ticked until the solver has contacts.
    fn new() -> Scene {
        let mut world = World::new();
        let spawn = |world: &mut World, at: [f32; 3], half_extents: [f32; 3], body: Body| {
            let entity = world.spawn();
            let pose = Pose {
                translation: at,
                rotation: [0.0, 0.0, 0.0, 1.0],
            };
            world.insert(entity, pose).unwrap();
            let collider = Collider {
                shape: Shape::Box { half_extents },
                body,
                layer: None,
                sensor: false,
            };
            world.insert(entity, collider).unwrap();
            entity
        };
        spawn(
            &mut world,
            [0.0, -0.5, 0.0],
            [20.0, 0.5, 20.0],
            Body::new_static(),
        );
        let mut boxes = Vec::new();
        #[allow(clippy::cast_precision_loss)]
        let at = |i: u32| i as f32 - (SIDE - 1) as f32 / 2.0;
        for i in 0..SIDE {
            for j in 0..SIDE {
                let body = Body::Rigid(RigidBody::default());
                let entity = spawn(&mut world, [at(i), 0.5, at(j)], [0.5; 3], body);
                world.insert(entity, Velocity::default()).unwrap();
                boxes.push(entity);
            }
        }
        let mut schedule = Schedule::new();
        install::<Pose, NoParent>(&mut schedule, PhysicsSpace::Free);
        let mut scene = Scene {
            world,
            schedule,
            boxes,
            frame: 0,
        };
        for _ in 0..3 {
            scene.tick();
            assert!(scene.world.resource::<SystemPanic>().is_none());
        }
        scene
    }

    fn tick(&mut self) {
        let ctx = SystemCtx::new(FrameIndex::new(self.frame), TickRate::DEFAULT);
        self.schedule.run(&mut self.world, &ctx);
        self.frame += 1;
    }

    /// Teleports every box half a metre, back on the next tick, so that they stay on the floor.
    fn shake(&mut self) {
        let step = if self.frame.is_multiple_of(2) {
            0.5
        } else {
            -0.5
        };
        for &entity in &self.boxes {
            let pose = self.world.get_mut::<Pose>(entity).unwrap().unwrap();
            pose.translation[0] += step;
        }
    }

    fn physics(&mut self) -> &mut PhysicsWorld {
        self.world
            .resource_mut::<PhysicsWorld>()
            .expect("the write system installed a world")
    }

    fn pipeline(&mut self) -> &mut PhysicsPipeline {
        &mut self.physics().rapier.physics_pipeline
    }

    /// The panic is reported once, no half-stepped world stays, and the boxes rest again.
    fn check_panic_and_resume(&mut self, message: &str, files: &[&str]) {
        let panic = self
            .world
            .remove_resource::<SystemPanic>()
            .expect("the tick reports the injected panic");
        assert_eq!(panic.message, message);
        let location = panic.location.expect("the panic has a location");
        assert!(
            files.iter().any(|file| names(&location, file)),
            "location {location}, expected one of {files:?}"
        );
        assert!(
            self.world.resource::<PhysicsWorld>().is_none(),
            "a half-stepped physics world stayed"
        );
        for _ in 0..30 {
            self.tick();
            assert!(self.world.resource::<SystemPanic>().is_none());
        }
        assert!(self.world.resource::<PhysicsWorld>().is_some());
        for &entity in &self.boxes {
            let pose = self.world.get::<Pose>(entity).unwrap().unwrap();
            assert!(
                (0.45..0.55).contains(&pose.translation[1]),
                "a box does not rest on the floor: {:?}",
                pose.translation
            );
        }
    }
}

/// Whether a `file:line:column` location names `file`.
fn names(location: &str, file: &str) -> bool {
    location.contains(&format!("{file}:"))
}

enum Mark {
    /// The tick that must return starts.
    Ticking,
    Returned,
}

/// Runs `case` on its own thread at `threads`, so a hang fails instead of hanging the test.
/// Returns why it failed.
#[allow(clippy::disallowed_methods)] // watchdog thread: a hang must fail the test, not hang it
fn watched(threads: usize, case: impl FnOnce(&Sender<Mark>) + Send + 'static) -> Option<String> {
    let (tx, rx) = mpsc::channel();
    let thread = std::thread::spawn(move || par::with_threads(threads, || case(&tx)));
    let mut limit = Duration::from_secs(120);
    loop {
        match rx.recv_timeout(limit) {
            Ok(Mark::Ticking) => limit = Duration::from_secs(20),
            Ok(Mark::Returned) => limit = Duration::from_secs(120),
            Err(RecvTimeoutError::Timeout) => {
                return Some(format!(
                    "{threads} threads: the tick did not return within {limit:?}"
                ));
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    thread
        .join()
        .err()
        .map(|payload| format!("{threads} threads: {}", text(payload.as_ref())))
}

fn text(payload: &(dyn std::any::Any + Send)) -> &str {
    payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("a panic without a message")
}

fn assert_no_failures(failures: impl Iterator<Item = String>) {
    let failures: Vec<String> = failures.collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Panics the solver on the next tick at each thread count.
fn solver_case(worker: Option<usize>, panics: usize, message: &'static str) {
    assert_no_failures(THREADS.into_iter().filter_map(|threads| {
        watched(threads, move |marks| {
            let mut scene = Scene::new();
            let counts: Arc<[AtomicUsize; 2]> = scene.pipeline().arm_solver_panic(worker, panics);
            let _ = marks.send(Mark::Ticking);
            scene.tick();
            let _ = marks.send(Mark::Returned);
            let entered = counts[0].load(Ordering::Acquire);
            assert!(entered >= threads.min(2), "{entered} workers entered");
            assert!(counts[1].load(Ordering::Acquire) >= 1, "no panic fired");
            scene.check_panic_and_resume(message, &["sync.rs", "init.rs"]);
        })
    }));
}

#[test]
fn a_panic_in_a_claimed_batch_returns() {
    solver_case(None, 1, CLAIM);
}

#[test]
fn two_panics_at_once_return() {
    solver_case(None, 2, CLAIM);
}

#[test]
fn a_panic_in_worker_0_returns() {
    solver_case(Some(0), 1, ENTRY);
}

#[test]
fn a_panic_in_the_deferred_optimize_returns() {
    assert_no_failures(THREADS.into_iter().filter_map(|threads| {
        watched(threads, |marks| {
            let mut scene = Scene::new();
            scene.pipeline().arm_detect_panic(true);
            for _ in 0..300 {
                // The broad phase defers an optimize only when many colliders moved.
                scene.shake();
                let _ = marks.send(Mark::Ticking);
                scene.tick();
                let _ = marks.send(Mark::Returned);
                if scene.world.resource::<SystemPanic>().is_some() {
                    break;
                }
            }
            scene.check_panic_and_resume(OPTIMIZE, &["solve.rs"]);
        })
    }));
}

/// The panic of [`a_panic_in_prime_has_a_location`], met by an ordinary tick: the world goes too.
#[test]
fn a_panic_in_detection_discards_the_world() {
    assert_no_failures(THREADS.into_iter().filter_map(|threads| {
        watched(threads, |marks| {
            let mut scene = Scene::new();
            scene.pipeline().arm_detect_panic(false);
            let _ = marks.send(Mark::Ticking);
            scene.tick();
            let _ = marks.send(Mark::Returned);
            scene.check_panic_and_resume(DETECT, &["solve.rs"]);
        })
    }));
}

#[test]
fn a_panic_in_prime_has_a_location() {
    assert_no_failures(THREADS.into_iter().filter_map(|threads| {
        watched(threads, |marks| {
            panic_capture::install_hook();
            let mut scene = Scene::new();
            scene.pipeline().arm_detect_panic(false);
            let physics = scene.physics();
            let _ = marks.send(Mark::Ticking);
            let caught = panic_capture::scoped(true, || {
                catch_unwind(AssertUnwindSafe(|| physics.prime_detection()))
            });
            let _ = marks.send(Mark::Returned);
            let payload = caught.expect_err("the prime panics");
            assert_eq!(text(payload.as_ref()), DETECT);
            let site = panic_capture::take_site().expect("the panic has a site");
            assert_eq!(site.message.as_deref(), Some(DETECT));
            let location = site.location.expect("the site has a location");
            assert!(names(&location, "solve.rs"), "location {location}");
        })
    }));
}

#[derive(Clone, Copy)]
enum Inject {
    Detect,
    Solver(usize),
}

/// Two panics in two steps of one `PhysicsWorld`, so on the same pool threads: each reports its own
/// site, and none stays behind in a thread.
fn two_steps(injections: [Inject; 2]) {
    assert_no_failures(THREADS.into_iter().filter_map(|threads| {
        watched(threads, move |marks| {
            panic_capture::install_hook();
            let mut scene = Scene::new();
            let physics = scene.physics();
            for inject in injections {
                let pipeline = &mut physics.rapier.physics_pipeline;
                let (message, file) = match inject {
                    Inject::Detect => {
                        pipeline.arm_detect_panic(false);
                        (DETECT, "solve.rs")
                    }
                    Inject::Solver(panics) => {
                        pipeline.arm_solver_panic(None, panics);
                        (CLAIM, "sync.rs")
                    }
                };
                let _ = marks.send(Mark::Ticking);
                let caught = panic_capture::scoped(true, || {
                    catch_unwind(AssertUnwindSafe(|| physics.step()))
                });
                let _ = marks.send(Mark::Returned);
                let payload = caught.expect_err("the step panics");
                assert_eq!(text(payload.as_ref()), message);
                let site = panic_capture::take_site().expect("the panic has a site");
                assert_eq!(site.message.as_deref(), Some(message));
                let location = site.location.expect("the site has a location");
                assert!(names(&location, file), "location {location}");
                let pool = physics.rapier.physics_pipeline.thread_pool();
                let left = pool
                    .expect("the step configured a pool")
                    .broadcast(|_| panic_capture::take_site().is_some());
                assert!(!left.contains(&true), "a site stayed in a solver thread");
            }
        })
    }));
}

#[test]
fn each_step_reports_its_own_site() {
    two_steps([Inject::Detect, Inject::Solver(1)]);
}

#[test]
fn two_workers_leave_no_site_behind() {
    two_steps([Inject::Solver(2), Inject::Detect]);
}
