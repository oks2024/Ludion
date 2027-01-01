//! The presenter seam: a windowed host's presenter thread is fed the sim's extracted scenes and must
//! never slow, or change, the sim. A fake [`PresentBackend`] stands in for the window, so none of
//! this needs a GPU (`Plan/display-paced-present.md`).

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use crossbeam_channel::unbounded;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::time::FrameIndex;
use ludion_ecs::{Registry, World};
use ludion_engine::live::{StampedCommand, run_live, shutdown_channel};
use ludion_engine::{CheckpointConfig, Engine, Name, TickObserver};
use ludion_protocol::command::{
    CheckpointNameParams, ComponentSetParams, QueryEntitiesParams, RenderViewParams,
    SequencePlayParams, SequenceSeekParams,
};
use ludion_protocol::{Command, ResponseBody};
use ludion_renderer::{PresentBackend, PresentOutcome, PresentPacket, ProbeResolve};
use ludion_sim::WorldHash;

const SCENE: &str =
    "format: 1\nentities:\n  - name: cam\n    components:\n      Transform: {}\n      Camera: {}\n";

/// Each render's frame index and whether its tick stamp was re-based.
type Stamps = Arc<Mutex<Vec<(u64, Option<bool>)>>>;

/// Each render's frame index and the x translation of its first mesh.
type Poses = Arc<Mutex<Vec<(u64, f32)>>>;

/// A cube a builder system marches +1 m along x every tick.
const CUBE_SCENE: &str = "format: 1\nentities:\n  - name: cam\n    components:\n      Transform: {}\n      Camera: {}\n  - name: cube\n    components:\n      Transform: {}\n      Mesh: {}\n";

fn march(world: &mut World, _ctx: &ludion_ecs::SystemCtx) {
    for (transform,) in world.query::<(&mut ludion_engine::Transform,)>() {
        transform.translation[0] += 1.0;
    }
}

/// Counts renders and presents; `present` sleeps `present_for`, standing in for a display's refresh.
struct Fake {
    renders: Arc<AtomicU64>,
    presents: Arc<AtomicU64>,
    stamps: Stamps,
    poses: Poses,
    present_for: Duration,
    /// When set, `present` blocks on it until its sender is dropped, instead of sleeping.
    gate: Option<crossbeam_channel::Receiver<()>>,
}

impl PresentBackend for Fake {
    fn render(&mut self, packet: &PresentPacket) -> Result<(), Diagnostic> {
        self.renders.fetch_add(1, Ordering::Relaxed);
        if let Some(mesh) = packet.scene.meshes.first() {
            self.poses
                .lock()
                .unwrap()
                .push((packet.frame.0, mesh.model.w_axis.x));
        }
        self.stamps
            .lock()
            .unwrap()
            .push((packet.frame.0, packet.tick.map(|tick| tick.rebased)));
        Ok(())
    }
    fn present(&mut self) -> Result<PresentOutcome, Diagnostic> {
        match &self.gate {
            Some(gate) => {
                let _ = gate.recv();
            }
            None => thread::sleep(self.present_for),
        }
        self.presents.fetch_add(1, Ordering::Relaxed);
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

struct Counts {
    renders: Arc<AtomicU64>,
    presents: Arc<AtomicU64>,
    stamps: Stamps,
    poses: Poses,
}

/// An engine over [`SCENE`], with a fake presenter attached when `present_for` is given.
fn engine(present_for: Option<Duration>) -> (Engine, Counts) {
    attach(
        Engine::builder().build().unwrap(),
        SCENE,
        present_for.map(|d| (d, false)),
    )
}

/// An engine over [`SCENE`] whose display holds every present until the returned sender is dropped.
fn gated() -> (Engine, Counts, crossbeam_channel::Sender<()>) {
    let (release, gate) = crossbeam_channel::bounded(0);
    let mut engine = Engine::builder().build().unwrap();
    engine.load_inline_scene(SCENE).unwrap();
    let counts = Counts {
        renders: Arc::default(),
        presents: Arc::default(),
        stamps: Arc::default(),
        poses: Arc::default(),
    };
    engine.attach_present_backend(Box::new(Fake {
        renders: Arc::clone(&counts.renders),
        presents: Arc::clone(&counts.presents),
        stamps: Arc::clone(&counts.stamps),
        poses: Arc::clone(&counts.poses),
        present_for: Duration::ZERO,
        gate: Some(gate),
    }));
    (engine, counts, release)
}

/// An engine over [`CUBE_SCENE`] with the marching system; `interpolate` is the builder flag.
fn marching(present_for: Option<Duration>, interpolate: bool) -> (Engine, Counts) {
    let engine = Engine::builder()
        .present_interpolation(interpolate)
        .system("march", march)
        .build()
        .unwrap();
    attach(engine, CUBE_SCENE, present_for.map(|d| (d, interpolate)))
}

fn attach(
    mut engine: Engine,
    scene: &str,
    presenter: Option<(Duration, bool)>,
) -> (Engine, Counts) {
    engine.load_inline_scene(scene).unwrap();
    let counts = Counts {
        renders: Arc::default(),
        presents: Arc::default(),
        stamps: Arc::default(),
        poses: Arc::default(),
    };
    if let Some((present_for, _)) = presenter {
        engine.attach_present_backend(Box::new(Fake {
            renders: Arc::clone(&counts.renders),
            presents: Arc::clone(&counts.presents),
            stamps: Arc::clone(&counts.stamps),
            poses: Arc::clone(&counts.poses),
            present_for,
            gate: None,
        }));
    }
    (engine, counts)
}

/// Records each tick's frame and `WorldHash`.
struct Hashes(Arc<Mutex<BTreeMap<u64, WorldHash>>>);

impl TickObserver for Hashes {
    fn after_tick(&mut self, frame: FrameIndex, world: &World, registry: &Registry) {
        if let Ok(hash) = WorldHash::compute(world, registry) {
            self.0.lock().unwrap().insert(frame.0, hash);
        }
    }
}

struct Ticks(Arc<AtomicU64>);

impl TickObserver for Ticks {
    fn after_tick(&mut self, _: FrameIndex, _: &World, _: &Registry) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

/// A live loop on its own thread; `stop` ends it and joins.
struct Live {
    intake: crossbeam_channel::Sender<StampedCommand>,
    shutdown: ludion_engine::live::ShutdownSignal,
    handle: thread::JoinHandle<Result<(), Diagnostic>>,
}

fn run(engine: Engine) -> Live {
    let (intake, intake_rx) = unbounded();
    let (shutdown, shutdown_rx) = shutdown_channel();
    let handle = thread::spawn(move || run_live(engine, intake_rx, shutdown_rx, None));
    Live {
        intake,
        shutdown,
        handle,
    }
}

impl Live {
    fn send(&self, command: Command) -> Result<(), Diagnostic> {
        let (stamped, reply) = StampedCommand::new(command);
        self.intake.send(stamped).unwrap();
        let answer = reply.recv_timeout(Duration::from_secs(5)).unwrap();
        answer.map(drop)
    }

    fn stop(self) {
        self.shutdown.signal();
        self.handle.join().unwrap().unwrap();
    }
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    for _ in 0..2000 {
        if done() {
            return;
        }
        thread::sleep(Duration::from_millis(5));
    }
    panic!("timed out waiting for {what}");
}

#[test]
fn a_slow_display_never_slows_the_tick() {
    let (mut engine, counts, release) = gated();
    let ticks = Arc::new(AtomicU64::new(0));
    engine.set_tick_observer(Ticks(Arc::clone(&ticks)));
    let live = run(engine);
    let count = |n: &Arc<AtomicU64>| n.load(Ordering::Relaxed);
    until("the presenter holds its first present", || {
        count(&counts.renders) >= 1
    });
    let before = count(&ticks);
    until("the sim ticks past a held display", || {
        count(&ticks) >= before + 30
    });
    // A display held open for good is the slowest one there is: the sim advancing while no present
    // has returned, and the presenter stuck on its first render, shows the tick is not coupled to it.
    let (renders, presents) = (count(&counts.renders), count(&counts.presents));
    drop(release);
    until("the display resumes", || count(&counts.presents) >= 1);
    live.stop();
    assert_eq!(renders, 1, "the presenter rendered once while held");
    assert_eq!(presents, 0, "no present returned while held");
}

#[test]
fn a_presenter_leaves_the_world_hash_unchanged() {
    let hashes = |present_for| {
        let (mut engine, _) = engine(present_for);
        let seen = Arc::new(Mutex::new(BTreeMap::new()));
        engine.set_tick_observer(Hashes(Arc::clone(&seen)));
        let live = run(engine);
        until("30 recorded frames", || seen.lock().unwrap().len() >= 30);
        live.stop();
        Arc::try_unwrap(seen).unwrap().into_inner().unwrap()
    };
    let with = hashes(Some(Duration::from_millis(20)));
    let without = hashes(None);
    let common: Vec<_> = with.keys().filter(|f| without.contains_key(f)).collect();
    assert!(
        common.len() >= 10,
        "the runs overlap on {} frames",
        common.len()
    );
    for frame in common {
        assert_eq!(with[frame], without[frame], "frame {frame} diverged");
    }
}

#[test]
fn a_rebased_deadline_is_stamped() {
    let (engine, counts) = engine(Some(Duration::from_millis(1)));
    let live = run(engine);
    let rendered = || counts.stamps.lock().unwrap().len();
    until("steady packets", || rendered() >= 5);
    live.send(Command::SimPause).unwrap();
    thread::sleep(Duration::from_millis(200));
    let paused_at = rendered();
    live.send(Command::SimResume).unwrap();
    until("a packet after resume", || rendered() > paused_at + 3);
    live.stop();
    let stamps = counts.stamps.lock().unwrap();
    assert_eq!(
        stamps[paused_at].1,
        Some(true),
        "the first tick after a pause is re-based"
    );
    assert!(
        stamps[..paused_at]
            .iter()
            .any(|(_, rebased)| *rebased == Some(false)),
        "steady ticks are not"
    );
}

/// The x offset of each render from its frame index: constant while every render shows a whole
/// tick pose, within one tick's step while blended.
fn offsets(counts: &Counts) -> Vec<f32> {
    counts
        .poses
        .lock()
        .unwrap()
        .iter()
        .map(|(frame, x)| x - *frame as f32)
        .collect()
}

/// Runs `engine` until it has made `n` ticks, and returns the count at stop.
fn run_for_ticks(mut engine: Engine, n: u64) -> u64 {
    let ticks = Arc::new(AtomicU64::new(0));
    engine.set_tick_observer(Ticks(Arc::clone(&ticks)));
    let live = run(engine);
    until("the sim ticks", || ticks.load(Ordering::Relaxed) >= n);
    live.stop();
    ticks.load(Ordering::Relaxed)
}

#[test]
fn interpolation_draws_between_ticks() {
    let (engine, counts) = marching(Some(Duration::from_millis(4)), true);
    let ticks = run_for_ticks(engine, 72);
    let offsets = offsets(&counts);
    let hi = offsets.iter().fold(f32::MIN, |hi, o| hi.max(*o));
    // A render blends from the last pose the presenter saw, which is at most as many ticks back as
    // the frames the presenter skipped since its previous render (a loaded box skips some): it
    // never draws past its own tick, nor before the previous render's tick.
    assert!(
        hi <= 1e-3,
        "no extrapolation: a render drew {hi} past its tick"
    );
    let frames: Vec<u64> = counts.poses.lock().unwrap().iter().map(|p| p.0).collect();
    let mut earlier = 0; // the last distinct frame rendered; a re-render of one frame re-blends it
    let mut current = 0;
    for (i, offset) in offsets.iter().enumerate() {
        if frames[i] != current {
            earlier = current;
            current = frames[i];
        }
        let gap = frames[i] - earlier;
        assert!(
            *offset >= hi - gap as f32 - 1e-3,
            "no extrapolation: render {i} (frame {}) sits {} ticks before its pose, over a {gap}-frame gap",
            frames[i],
            hi - offset
        );
    }
    assert!(
        offsets.iter().any(|o| (o - hi).abs() > 1e-3),
        "at least one render sits between two poses: {} renders",
        offsets.len()
    );
    let presents = counts.presents.load(Ordering::Relaxed);
    assert!(
        counts.renders.load(Ordering::Relaxed) > ticks.min(presents) / 2,
        "renders happen per refresh"
    );
}

#[test]
fn without_interpolation_every_render_is_a_whole_tick_pose() {
    let (engine, counts) = marching(Some(Duration::from_millis(4)), false);
    let _ = run_for_ticks(engine, 72);
    let offsets = offsets(&counts);
    assert!(!offsets.is_empty());
    assert!(
        offsets.iter().all(|o| *o == offsets[0]),
        "whole poses only: {offsets:?}"
    );
    let renders = counts.renders.load(Ordering::Relaxed);
    let presents = counts.presents.load(Ordering::Relaxed);
    assert!(
        renders <= presents + 1,
        "{renders} renders, {presents} presents"
    );
}

#[test]
fn interpolation_leaves_the_world_hash_unchanged() {
    let hashes = |interpolate| {
        let (mut engine, _) = marching(Some(Duration::from_millis(4)), interpolate);
        let seen = Arc::new(Mutex::new(BTreeMap::new()));
        engine.set_tick_observer(Hashes(Arc::clone(&seen)));
        let live = run(engine);
        until("30 recorded frames", || seen.lock().unwrap().len() >= 30);
        live.stop();
        Arc::try_unwrap(seen).unwrap().into_inner().unwrap()
    };
    let on = hashes(true);
    let off = hashes(false);
    let common: Vec<_> = on.keys().filter(|f| off.contains_key(f)).collect();
    assert!(
        common.len() >= 10,
        "the runs overlap on {} frames",
        common.len()
    );
    for frame in common {
        assert_eq!(on[frame], off[frame], "frame {frame} diverged");
    }
}

/// A first-person camera riding a hero, turned by a game system from the mouse delta.
const LOOK_SCENE: &str = "format: 1
seed: 1
entities:
  - name: cam
    components:
      Transform: {}
      Camera: {}
      CameraRig:
        target:
          index: 1
          generation: 0
        rig:
          mode:
            first_person: {}
  - name: hero
    components:
      Transform: {}
";

fn look(world: &mut World, _ctx: &ludion_ecs::SystemCtx) {
    let [dx, dy] = world
        .resource::<ludion_sim::InputState>()
        .unwrap()
        .mouse()
        .delta();
    let Some(cam) = world
        .entities()
        .find(|&id| world.has::<ludion_camera::CameraRig>(id))
    else {
        return;
    };
    let rig = world
        .get_mut::<ludion_camera::CameraRig>(cam)
        .unwrap()
        .unwrap();
    ludion_camera::add_look_counts(rig, dx, dy);
}

#[test]
fn late_latch_leaves_the_world_hash_unchanged() {
    let hashes = |latch| {
        let engine = Engine::builder()
            .late_latch(latch)
            .system("look", look)
            .build()
            .unwrap();
        let motion = ludion_renderer::LookMotion::new();
        motion.set_locked(true);
        let mut engine = engine;
        engine.set_look_motion(Arc::clone(&motion));
        let (mut engine, _) = attach(engine, LOOK_SCENE, Some((Duration::from_millis(4), false)));
        let seen = Arc::new(Mutex::new(BTreeMap::new()));
        engine.set_tick_observer(Hashes(Arc::clone(&seen)));
        let live = run(engine);
        // Scripted look at fixed frames, with the host total running ahead so the latch has work.
        for i in 0..8_u64 {
            let counts = 3.0 + i as f32;
            motion.store([f64::from(counts) * (i + 1) as f64, 0.0], None);
            live.send(Command::InputInject(
                ludion_protocol::command::InputInjectParams {
                    frame: Some(FrameIndex(20 + 3 * i)),
                    event: serde_json::json!({
                        "kind": "mouse_motion",
                        "delta_bits": [counts.to_bits(), 1.0_f32.to_bits()],
                    }),
                },
            ))
            .unwrap();
        }
        until("50 recorded frames", || seen.lock().unwrap().len() >= 50);
        live.stop();
        Arc::try_unwrap(seen).unwrap().into_inner().unwrap()
    };
    let on = hashes(true);
    let off = hashes(false);
    let common: Vec<_> = on.keys().filter(|f| off.contains_key(f)).collect();
    assert!(
        common.len() >= 30,
        "the runs overlap on {} frames",
        common.len()
    );
    for frame in common {
        assert_eq!(on[frame], off[frame], "frame {frame} diverged");
    }
}

/// `LOOK_SCENE` plus a gun and a named muzzle under the camera, both `Viewmodel` presentation
/// entities, so convergence has a muzzle to draw from.
const MUZZLE_LOOK_SCENE: &str = "format: 1
seed: 1
entities:
  - name: cam
    components:
      Transform: {}
      Camera: {}
      CameraRig:
        target:
          index: 1
          generation: 0
        rig:
          mode:
            first_person: {}
  - name: hero
    components:
      Transform: {}
  - name: gun
    presentation: true
    components:
      Parent:
        index: 0
        generation: 0
      Transform:
        translation:
          - 0.2
          - -0.2
          - -0.4
      Mesh: {}
      Viewmodel: {}
  - name: muzzle
    presentation: true
    components:
      Parent:
        index: 0
        generation: 0
      Transform:
        translation:
          - 0.2
          - -0.2
          - -0.7
      Viewmodel: {}
";

/// Every third tick, a shot from the camera along -Z.
fn fire(world: &mut World, ctx: &ludion_ecs::SystemCtx) {
    if !ctx.frame.as_u64().is_multiple_of(3) {
        return;
    }
    let origin = world
        .entities()
        .find(|&id| world.has::<ludion_camera::CameraRig>(id))
        .and_then(|id| {
            world
                .get::<ludion_engine::Transform>(id)
                .ok()
                .flatten()
                .copied()
        })
        .map_or([0.0; 3], |t| t.translation);
    ludion_engine::spawn_projectile(
        world,
        ludion_projectiles::ProjectileDesc::new(origin, [0.0, 0.0, -30.0]),
    );
}

/// Records each tick's `WorldHash` and the pool's live count.
struct PoolHashes(Arc<Mutex<BTreeMap<u64, (WorldHash, usize)>>>);

impl TickObserver for PoolHashes {
    fn after_tick(&mut self, frame: FrameIndex, world: &World, registry: &Registry) {
        let live = world
            .resource::<ludion_engine::Projectiles>()
            .map_or(0, |p| p.pool().len());
        if let Ok(hash) = WorldHash::compute(world, registry) {
            self.0.lock().unwrap().insert(frame.0, (hash, live));
        }
    }
}

/// Live projectiles drawn from a muzzle: neither the late latch nor the visual table (muzzle
/// convergence included) moves the sim's hash.
#[test]
fn late_latch_and_convergence_leave_the_world_hash_unchanged_with_live_projectiles() {
    let run_with = |latch: bool, visuals: bool| {
        let mut builder = Engine::builder()
            .late_latch(latch)
            .present_interpolation(true)
            .projectiles(ludion_engine::ProjectileConfig {
                capacity: 32,
                ..Default::default()
            })
            .system("look", look)
            .system(
                "spatial3d_rebuild",
                ludion_spatial::spatial3d::rebuild::<
                    ludion_engine::Transform,
                    ludion_engine::TransformHierarchy,
                >,
            )
            .system("fire", fire)
            .system("projectiles_step", ludion_engine::projectiles_step);
        if visuals {
            builder = builder.projectile_visuals(ludion_engine::ProjectileVisuals {
                muzzle: Some("muzzle".to_string()),
                ..Default::default()
            });
        }
        let engine = builder.build().unwrap();
        let motion = ludion_renderer::LookMotion::new();
        motion.set_locked(true);
        let mut engine = engine;
        engine.set_look_motion(Arc::clone(&motion));
        let (mut engine, _) = attach(
            engine,
            MUZZLE_LOOK_SCENE,
            Some((Duration::from_millis(4), false)),
        );
        let seen = Arc::new(Mutex::new(BTreeMap::new()));
        engine.set_tick_observer(PoolHashes(Arc::clone(&seen)));
        let live = run(engine);
        for i in 0..8_u64 {
            let counts = 3.0 + i as f32;
            motion.store([f64::from(counts) * (i + 1) as f64, 0.0], None);
            live.send(Command::InputInject(
                ludion_protocol::command::InputInjectParams {
                    frame: Some(FrameIndex(20 + 3 * i)),
                    event: serde_json::json!({
                        "kind": "mouse_motion",
                        "delta_bits": [counts.to_bits(), 1.0_f32.to_bits()],
                    }),
                },
            ))
            .unwrap();
        }
        until("50 recorded frames", || seen.lock().unwrap().len() >= 50);
        live.stop();
        Arc::try_unwrap(seen).unwrap().into_inner().unwrap()
    };
    let on = run_with(true, true);
    for other in [run_with(false, true), run_with(false, false)] {
        let common: Vec<_> = on.keys().filter(|f| other.contains_key(f)).collect();
        assert!(
            common.len() >= 30,
            "the runs overlap on {} frames",
            common.len()
        );
        assert!(
            common.iter().any(|f| on[*f].1 > 0),
            "the pool held shots on a recorded frame"
        );
        for frame in common {
            assert_eq!(on[frame].0, other[frame].0, "frame {frame} diverged");
        }
    }
}

/// Waits for `n` more presents, by when the presenter has taken whatever was published before.
fn presents(counts: &Counts, n: u64) {
    let from = counts.presents.load(Ordering::Relaxed);
    until("more presents", || {
        counts.presents.load(Ordering::Relaxed) >= from + n
    });
}

#[test]
fn a_paused_window_draws_again_after_an_edit_and_only_then() {
    let (mut engine, counts) = attach(
        Engine::builder()
            .checkpoints(CheckpointConfig { max_slots: 1 })
            .build()
            .unwrap(),
        CUBE_SCENE,
        Some((Duration::from_millis(1), false)),
    );
    let cube = engine
        .world_mut()
        .query_ids::<(&Name,)>()
        .find(|(_, (name,))| name.0 == "cube")
        .map(|(id, _)| id)
        .unwrap();
    let live = run(engine);
    let done = |command| live.send(command).expect("the command succeeds");
    let renders = || counts.renders.load(Ordering::Relaxed);
    let x = || counts.poses.lock().unwrap().last().unwrap().1;
    let set = |x: f32| {
        Command::ComponentSet(ComponentSetParams {
            entity: cube,
            component: "Transform".into(),
            value: serde_json::json!({ "translation": [x, 0.0, 0.0] }),
        })
    };
    let slot = || CheckpointNameParams { name: "a".into() };

    until("a first image", || renders() >= 1);
    done(Command::SimPause);
    presents(&counts, 5);
    let at_rest = renders();
    let old = x();

    done(Command::CheckpointCapture(slot()));
    done(set(old + 5.0));
    until("the set is drawn", || renders() > at_rest);
    presents(&counts, 5);
    assert_eq!((renders(), x()), (at_rest + 1, old + 5.0));

    done(Command::CheckpointRestore(slot()));
    until("the restore is drawn", || renders() > at_rest + 1);
    presents(&counts, 5);
    assert_eq!((renders(), x()), (at_rest + 2, old));

    let refused = Command::ComponentSet(ComponentSetParams {
        entity: cube,
        component: "NoSuchComponent".into(),
        value: serde_json::json!({}),
    });
    assert!(live.send(refused).is_err());
    done(Command::QueryEntities(QueryEntitiesParams::default()));
    done(Command::RenderView(RenderViewParams::default()));
    presents(&counts, 5);
    assert_eq!(renders(), at_rest + 2, "nothing was edited");
    live.stop();
}

const HOLD: &str = "format: 1
kind: sequence
roles:
  - cube
length_ticks: 40
clock: game
tracks:
  event:
    - at: 35
      name: done
";

/// A seek rewinds to the same frame each time and is no edit: only the timeline says that the
/// picture is not the edited one.
#[test]
fn a_paused_window_draws_a_second_seek_to_one_tick() {
    let (mut engine, counts) = attach(
        Engine::builder()
            .sequences()
            .doc_text("sequences/hold.yaml", HOLD)
            .build()
            .unwrap(),
        CUBE_SCENE,
        Some((Duration::from_millis(1), false)),
    );
    let cube = engine
        .world_mut()
        .query_ids::<(&Name,)>()
        .find(|(_, (name,))| name.0 == "cube")
        .map(|(id, _)| id)
        .unwrap();
    let play = Command::SequencePlay(SequencePlayParams {
        sequence: "sequences/hold.yaml".into(),
        bindings: BTreeMap::from([("cube".to_string(), cube)]),
    });
    let ResponseBody::Sequence { player, .. } = engine.execute(play).unwrap().body else {
        panic!("a sequence reply");
    };
    let live = run(engine);
    let done = |command| live.send(command).expect("the command succeeds");
    let renders = || counts.renders.load(Ordering::Relaxed);
    let x = || counts.poses.lock().unwrap().last().unwrap().1;
    let seek = || Command::SequenceSeek(SequenceSeekParams { player, tick: 3 });

    until("a first image", || renders() >= 1);
    done(Command::SimPause);
    done(seek());
    presents(&counts, 5);
    let old = x();
    done(Command::ComponentSet(ComponentSetParams {
        entity: cube,
        component: "Transform".into(),
        value: serde_json::json!({ "translation": [old + 5.0, 0.0, 0.0] }),
    }));
    until("the set is drawn", || x() == old + 5.0);
    let edited = renders();
    done(seek());
    presents(&counts, 5);
    assert_eq!((renders(), x()), (edited + 1, old));
    live.stop();
}
