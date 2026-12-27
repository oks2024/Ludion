//! In-memory checkpoints (`Plan/checkpoints.md`, Wave 1): a system captures the world into a named
//! slot and restores it at the frame boundary. The sim frame, held input, the live profile,
//! `carry_resource` resources and an open recording continue; the world, RNG, scene and residue
//! rewind; the `GameClock` is rebased.
//!
//! The scene is a floor with three falling crates, a projectile pool firing every fifth tick and a
//! `Tally` component that reads the RNG and the input, so a wrong rewind of any of them diverges the
//! `WorldHash`. A closure system (`director`) plays a frame-addressed script of requests, the way a
//! game system issues them from hashed state: the same script on a replaying engine regenerates the
//! same requests.

use super::player_profile::{backup_contents, block_backup, keeps_one_replaced_file};
use super::run_save::{
    BROKEN_MESH, BROKEN_SEQUENCE, FLOOR, Held, INTRO, LosingRack, MESH_FLOOR, MESH_SAYS,
    SEQUENCE_SAYS, boot_rack, counting_walks, held, rack, write_needed,
};
use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::par;
use ludion_core::rng::DeterministicRng;
use ludion_core::time::{FrameIndex, GameClock};
use ludion_ecs::{Registry, SystemCtx, World};
use ludion_engine::diagnostics::Diagnostics;
use ludion_engine::{
    CheckpointConfig, Checkpoints, Engine, EngineBuilder, Profile, ProjectileConfig, RefusalKind,
    ResidueStore, RestoreOutcome, RunSave, SceneSwitch, Transform, TransformHierarchy,
    projectiles_step, replay_hashes_with, spawn_projectile,
};
use ludion_projectiles::ProjectileDesc;
use ludion_protocol::command::{
    CheckpointNameParams, EngineRestoreParams, InputInjectParams, SceneLoadParams,
};
use ludion_protocol::replay::{ReplayReader, ReplayRecord};
use ludion_protocol::response::{CheckpointRefusal, CheckpointRestore};
use ludion_protocol::{Command, ResponseBody};
use ludion_sim::{InputState, Key, WorldHash};
use ludion_spatial::spatial3d;
use ludion_testkit::ScratchDir;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

type Trace = Vec<(FrameIndex, WorldHash)>;

/// Depends on the RNG and on input, so a wrong rewind of either shows in the hash.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
struct Tally {
    sum: u64,
    edges: u32,
    held: u32,
}

/// Holds a value JSON cannot store once a script poisons it.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
struct Wobble(f32);

#[derive(Serialize, Deserialize, JsonSchema, Default, Clone, Debug, PartialEq)]
struct Save {
    deaths: u32,
}

/// A resource a game marks `carry_resource`.
struct Carried(u32);

/// A resource nobody carries.
struct Fresh;

const HUB: &str = "\
format: 1
name: hub
seed: 5
physics:
  space: free
entities:
  - name: t
    components:
      Tally:
        sum: 0
        edges: 0
        held: 0
      Residue: {}
  - name: floor
    components:
      Transform:
        translation:
          - 0.0
          - 0.0
          - 0.0
      Collider:
        shape:
          box:
            half_extents:
              - 6.0
              - 0.5
              - 6.0
        body: static
  - name: crate0
    components:
      Transform:
        translation:
          - 0.0
          - 3.0
          - 0.0
      Collider:
        shape:
          box:
            half_extents:
              - 0.5
              - 0.5
              - 0.5
        body:
          rigid:
            mass: 1.0
            friction: 0.5
            restitution: 0.25
  - name: crate1
    components:
      Transform:
        translation:
          - 0.25
          - 5.0
          - 0.125
      Collider:
        shape:
          box:
            half_extents:
              - 0.5
              - 0.5
              - 0.5
        body:
          rigid:
            mass: 1.0
            friction: 0.5
            restitution: 0.25
  - name: crate2
    components:
      Transform:
        translation:
          - -0.25
          - 7.0
          - -0.125
      Collider:
        shape:
          box:
            half_extents:
              - 0.5
              - 0.5
              - 0.5
        body:
          rigid:
            mass: 1.0
            friction: 0.5
            restitution: 0.25
";

const NEXT: &str = "format: 1\nname: arrival\nentities:\n  - name: gate\n    components:\n      Transform:\n        translation:\n          - 4.0\n          - 0.0\n          - 0.0\n";

/// One scripted request, played at the frame it is keyed to.
#[derive(Clone, Debug)]
pub(super) enum Act {
    Capture(&'static str),
    Restore(&'static str),
    Discard(&'static str),
    Persist(&'static str),
    LoadDisk,
    DiscardDisk,
    /// The file's summary is its name.
    PersistFile(&'static str),
    /// `(file, slot)`.
    /// A live file and its summary.
    PersistSummary(&'static str, &'static str),
    PersistSlotFile(&'static str, &'static str),
    LoadFile(&'static str),
    DiscardFile(&'static str),
    Switch,
    Restart,
    Hold,
    Suspend,
    Resume,
    Earn,
    Plant,
    /// Spawns an entity, despawns the last one and rewrites a component: the live world moves on.
    Churn,
    /// Puts a NaN on the first entity.
    Poison,
}

pub(super) type Script = Arc<Vec<(u64, Act)>>;

pub(super) fn script(acts: &[(u64, Act)]) -> Script {
    Arc::new(acts.to_vec())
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

fn fire(world: &mut World, ctx: &SystemCtx) {
    if ctx.frame.as_u64().is_multiple_of(5) {
        let mut shot = ProjectileDesc::new([0.0, 9.0, 0.0], [0.0, -30.0, 0.0]);
        shot.lifetime = 0.5;
        spawn_projectile(world, shot);
    }
}

fn director(script: Script) -> impl Fn(&mut World, &SystemCtx) + Send + Sync + 'static {
    move |world, ctx| {
        for (_, act) in script.iter().filter(|(at, _)| *at == ctx.frame.as_u64()) {
            match act {
                Act::Capture(name) => world.resource_mut::<Checkpoints>().unwrap().capture(*name),
                Act::Restore(name) => world.resource_mut::<Checkpoints>().unwrap().restore(*name),
                Act::Discard(name) => world.resource_mut::<Checkpoints>().unwrap().discard(*name),
                Act::Persist(name) => world.resource_mut::<Checkpoints>().unwrap().persist(*name),
                Act::LoadDisk => world.resource_mut::<Checkpoints>().unwrap().load_disk(),
                Act::DiscardDisk => world.resource_mut::<Checkpoints>().unwrap().discard_disk(),
                Act::PersistFile(file) => world
                    .resource_mut::<Checkpoints>()
                    .unwrap()
                    .persist_file(*file, *file),
                Act::PersistSummary(file, summary) => world
                    .resource_mut::<Checkpoints>()
                    .unwrap()
                    .persist_file(*file, *summary),
                Act::PersistSlotFile(file, slot) => world
                    .resource_mut::<Checkpoints>()
                    .unwrap()
                    .persist_slot_file(*file, *slot, *file),
                Act::LoadFile(file) => world
                    .resource_mut::<Checkpoints>()
                    .unwrap()
                    .load_file(*file),
                Act::DiscardFile(file) => world
                    .resource_mut::<Checkpoints>()
                    .unwrap()
                    .discard_file(*file),
                Act::Switch => world.resource_mut::<SceneSwitch>().unwrap().request(
                    "next.yaml".to_string(),
                    "gate".to_string(),
                    Vec::new(),
                ),
                Act::Restart => world
                    .resource_mut::<SceneSwitch>()
                    .unwrap()
                    .restart(Vec::new()),
                Act::Hold => world.resource_mut::<GameClock>().unwrap().hold(),
                Act::Suspend => world.resource_mut::<RunSave>().unwrap().suspend(),
                Act::Resume => world.resource_mut::<RunSave>().unwrap().resume(),
                Act::Earn => {
                    world
                        .resource_mut::<Profile<Save>>()
                        .unwrap()
                        .get_mut()
                        .deaths += 1;
                }
                Act::Plant => {
                    world.insert_resource(Carried(7));
                    world.insert_resource(Fresh);
                }
                Act::Churn => {
                    let fresh = world.spawn();
                    world
                        .insert(
                            fresh,
                            Tally {
                                sum: 1,
                                edges: 2,
                                held: 3,
                            },
                        )
                        .unwrap();
                    let live: Vec<_> = world.entities().collect();
                    world.despawn(live[live.len() - 2]).unwrap();
                    let first = world.entities().next().unwrap();
                    world
                        .insert(
                            first,
                            Tally {
                                sum: 9,
                                edges: 9,
                                held: 9,
                            },
                        )
                        .unwrap();
                }
                Act::Poison => {
                    let first = world.entities().next().unwrap();
                    world.insert(first, Wobble(f32::NAN)).unwrap();
                }
            }
        }
    }
}

pub(super) fn game(dir: &Path, max_slots: u32, acts: Script) -> EngineBuilder {
    Engine::builder()
        .project_root(dir)
        .checkpoints(CheckpointConfig { max_slots })
        .profile::<Save>()
        .carry_resource::<Carried>()
        .projectiles(ProjectileConfig {
            capacity: 16,
            ..ProjectileConfig::default()
        })
        .components(|registry| {
            registry.register::<Tally>("Tally")?;
            registry.register::<Wobble>("Wobble")?;
            Ok(())
        })
        .system("tally", tally)
        .system(
            "spatial3d_rebuild",
            spatial3d::rebuild::<Transform, TransformHierarchy>,
        )
        .system("fire", fire)
        .system("projectiles_step", projectiles_step)
        .system("director", director(acts))
}

pub(super) fn boot(builder: EngineBuilder) -> Engine {
    let mut engine = builder.build().expect("boots");
    engine.load_inline_scene(HUB).unwrap();
    engine
}

pub(super) fn fresh_dir(name: &str) -> ScratchDir {
    let dir = ScratchDir::new(&format!("checkpoints-{name}"));
    std::fs::write(dir.join("next.yaml"), NEXT).unwrap();
    dir
}

/// The engine's `WorldHash`, which also folds in the `GameClock` and the checkpoint store.
pub(super) fn full_hash(engine: &mut Engine) -> WorldHash {
    engine.world_hash().unwrap()
}

/// [`full_hash`] after each of `n` more ticks.
fn full_trace(engine: &mut Engine, n: usize) -> Vec<WorldHash> {
    (0..n)
        .map(|_| {
            engine.advance_live();
            full_hash(engine)
        })
        .collect()
}

/// The hash of the world's content and the projectile pool, less the clock and store terms. A
/// restore moves those on purpose (the clock rebases past the frames it gave up, the store holds a
/// slot), so "the restore is the capture" is a claim about this hash.
pub(crate) fn content_hash(
    engine: &Engine,
    extra: fn(&mut Registry) -> Result<(), Diagnostic>,
) -> WorldHash {
    let mut registry = ludion_components::builtin_registry();
    registry.register::<Tally>("Tally").unwrap();
    registry.register::<Wobble>("Wobble").unwrap();
    extra(&mut registry).unwrap();
    registry
        .register_resource_digest::<ludion_engine::Projectiles>("projectiles", |p| {
            Some(p.pool().digest())
        })
        .unwrap();
    WorldHash::compute(engine.world(), &registry).unwrap()
}

fn hash(engine: &Engine) -> WorldHash {
    content_hash(engine, |_| Ok(()))
}

/// The content hash after each of `n` more ticks.
pub(super) fn trace(engine: &mut Engine, n: usize) -> Vec<WorldHash> {
    (0..n)
        .map(|_| {
            engine.advance_live();
            hash(engine)
        })
        .collect()
}

pub(super) fn checkpoints(engine: &Engine) -> &Checkpoints {
    engine.world().resource::<Checkpoints>().unwrap()
}

pub(super) fn reported(engine: &Engine, code: ludion_core::diagnostics::DiagnosticCode) -> usize {
    engine
        .world()
        .resource::<Diagnostics>()
        .unwrap()
        .reported(code)
        .count()
}

pub(super) fn snapshot_of(engine: &mut Engine) -> Value {
    match engine.execute(Command::EngineSnapshot).unwrap().body {
        ResponseBody::Snapshot { snapshot } => snapshot,
        other => panic!("expected a snapshot, got {other:?}"),
    }
}

fn press(engine: &mut Engine, kind: &str) {
    engine
        .execute(Command::InputInject(InputInjectParams {
            frame: None,
            event: json!({ "kind": kind, "key": "W" }),
        }))
        .unwrap();
}

#[test]
fn a_restore_returns_the_world_and_replays_the_same_future() {
    let dir = fresh_dir("rewind");
    let mut engine = boot(game(
        &dir,
        4,
        script(&[(10, Act::Capture("a")), (310, Act::Restore("a"))]),
    ));
    let first = trace(&mut engine, 311);
    let captured = first[10];
    assert_eq!(engine.frame().as_u64(), 311);
    assert_eq!(
        first[310], captured,
        "the world after the restore tick is the captured world"
    );
    assert_eq!(
        checkpoints(&engine).last_restore(),
        Some(&RestoreOutcome::Restored {
            name: "a".to_string(),
            frame: FrameIndex::new(11),
        })
    );
    assert!(checkpoints(&engine).slot("a").is_some());

    let second = trace(&mut engine, 300);
    assert_eq!(
        second[..299],
        first[11..310],
        "the next 300 ticks reproduce the ticks after the capture"
    );
    assert_eq!(engine.frame().as_u64(), 611, "the frame kept counting");
}

#[test]
fn a_slot_survives_ten_restores() {
    let dir = fresh_dir("ten");
    let mut acts = vec![(10, Act::Capture("a"))];
    acts.extend((0..10).map(|i| (30 + 20 * i, Act::Restore("a"))));
    let mut engine = boot(game(&dir, 4, script(&acts)));
    let all = trace(&mut engine, 31 + 20 * 9 + 19);
    let captured = all[10];
    for i in 0..10usize {
        assert_eq!(all[30 + 20 * i], captured, "restore {i}");
        let after = &all[31 + 20 * i..31 + 20 * i + 19];
        assert_eq!(after, &all[11..30], "the 19 ticks after restore {i}");
    }
    assert!(checkpoints(&engine).slot("a").is_some(), "the slot is kept");
}

#[test]
fn the_gameplay_clock_rebases_so_game_frame_matches_the_slot() {
    for acts in [
        vec![(10, Act::Capture("a")), (40, Act::Restore("a"))],
        // Captured inside a hold, restored after more holds.
        vec![
            (3, Act::Hold),
            (4, Act::Hold),
            (6, Act::Hold),
            (6, Act::Capture("a")),
            (20, Act::Hold),
            (40, Act::Restore("a")),
        ],
    ] {
        let dir = fresh_dir("clock");
        let mut engine = boot(game(&dir, 4, script(&acts)));
        trace(&mut engine, 41);
        let slot = checkpoints(&engine).slot("a").unwrap().clone();
        let clock = *engine.world().resource::<GameClock>().unwrap();
        assert_eq!(
            clock.game_frame(engine.frame()),
            slot.game_frame,
            "{acts:?}: gameplay time resumes where the slot stood"
        );
        assert_eq!(engine.frame().as_u64(), 41);
        trace(&mut engine, 5);
        let clock = *engine.world().resource::<GameClock>().unwrap();
        assert_eq!(
            clock.game_frame(engine.frame()).as_u64(),
            slot.game_frame.as_u64() + 5,
            "{acts:?}: and advances one per tick"
        );
    }
}

#[test]
fn the_live_profile_and_carried_resources_survive_a_restore() {
    let dir = fresh_dir("meta");
    let mut engine = boot(game(
        &dir,
        4,
        script(&[
            (10, Act::Capture("a")),
            (20, Act::Plant),
            (30, Act::Earn),
            (60, Act::Restore("a")),
        ]),
    ));
    trace(&mut engine, 61);
    let profile = engine.world().resource::<Profile<Save>>().unwrap();
    assert_eq!(profile.get().deaths, 1, "the death survived the rollback");
    assert_eq!(
        engine.world().resource::<Carried>().map(|c| c.0),
        Some(7),
        "a carry_resource resource crosses"
    );
    assert!(
        engine.world().resource::<Fresh>().is_none(),
        "other resources reset"
    );
}

#[test]
fn held_input_is_kept_and_no_edge_refires() {
    let dir = fresh_dir("input");
    let mut engine = boot(game(
        &dir,
        4,
        script(&[(10, Act::Capture("a")), (40, Act::Restore("a"))]),
    ));
    trace(&mut engine, 20);
    press(&mut engine, "key_down");
    trace(&mut engine, 21);
    assert_eq!(engine.frame().as_u64(), 41, "restored on the last tick");
    let input = engine.world().resource::<InputState>().unwrap();
    assert!(
        input.is_held(Key::W),
        "the capture had W up; the hand is still down"
    );
    trace(&mut engine, 1);
    let input = engine.world().resource::<InputState>().unwrap();
    assert!(input.is_held(Key::W));
    assert!(
        !input.was_pressed(Key::W),
        "the press edge did not fire again"
    );
}

#[test]
fn a_restore_across_a_switch_rewinds_the_scene_and_residue() {
    let dir = fresh_dir("switch");
    let mut engine = boot(game(
        &dir,
        4,
        script(&[
            (10, Act::Capture("a")),
            (20, Act::Switch),
            (40, Act::Restore("a")),
        ]),
    ));
    trace(&mut engine, 25);
    let store = engine.world().resource::<ResidueStore>().unwrap();
    assert_eq!(
        store.scenes().collect::<Vec<_>>(),
        ["hub"],
        "hub left residue"
    );
    trace(&mut engine, 16);
    let store = engine.world().resource::<ResidueStore>().unwrap();
    assert_eq!(
        store.scenes().count(),
        0,
        "the residue rewound to the slot's"
    );
    let snapshot = snapshot_of(&mut engine);
    assert_eq!(
        snapshot["scene_name"], "hub",
        "back in the captured district"
    );
    assert!(checkpoints(&engine).slot("a").is_some());
}

#[test]
fn a_restore_wins_over_a_switch_requested_the_same_frame() {
    let dir = fresh_dir("wins");
    let mut engine = boot(game(
        &dir,
        4,
        script(&[
            (10, Act::Capture("a")),
            (30, Act::Restore("a")),
            (30, Act::Switch),
        ]),
    ));
    trace(&mut engine, 31);
    let snapshot = snapshot_of(&mut engine);
    assert_eq!(snapshot["scene_name"], "hub", "the switch was dropped");
    assert_eq!(reported(&engine, code::CHECKPOINT_SWITCH_DROPPED), 1);
    assert_eq!(engine.frame().as_u64(), 31);
    trace(&mut engine, 3);
    assert!(
        !engine
            .world()
            .resource::<SceneSwitch>()
            .unwrap()
            .is_pending(),
        "and nothing is queued behind it"
    );
}

#[test]
fn a_capture_and_a_restore_in_one_frame_restore_what_was_just_captured() {
    let dir = fresh_dir("same-frame");
    let mut engine = boot(game(
        &dir,
        4,
        script(&[(10, Act::Restore("a")), (10, Act::Capture("a"))]),
    ));
    let mut control = boot(game(&dir, 4, script(&[(10, Act::Capture("a"))])));
    assert_eq!(trace(&mut engine, 12), trace(&mut control, 12));
    assert_eq!(
        checkpoints(&engine).last_restore(),
        Some(&RestoreOutcome::Restored {
            name: "a".to_string(),
            frame: FrameIndex::new(11),
        })
    );
}

#[test]
fn refusals_leave_the_world_untouched() {
    let dir = fresh_dir("refusals");
    let long = "x".repeat(65);
    let leaked: &'static str = Box::leak(long.into_boxed_str());
    let mut control = boot(game(&dir, 2, script(&[])));
    let mut engine = boot(game(
        &dir,
        2,
        script(&[
            (5, Act::Restore("nothing")),
            (6, Act::Capture("bad name")),
            (7, Act::Capture(leaked)),
            (8, Act::Capture("one")),
            (9, Act::Capture("two")),
            (10, Act::Capture("three")),
            (11, Act::Restore("three")),
            (12, Act::Restore("")),
        ]),
    ));
    let expected = trace(&mut control, 20);
    let got = trace(&mut engine, 20);
    assert_eq!(got, expected, "no refusal moved the world");
    assert_eq!(
        reported(&engine, code::CHECKPOINT_NO_SLOT),
        2,
        "nothing, three"
    );
    assert_eq!(
        reported(&engine, code::CHECKPOINT_NAME_INVALID),
        3,
        "space, long, empty"
    );
    assert_eq!(reported(&engine, code::CHECKPOINT_SLOTS_FULL), 1);
    let names: Vec<_> = checkpoints(&engine)
        .slots()
        .iter()
        .map(|s| s.name.as_str())
        .collect();
    assert_eq!(
        names,
        ["one", "two"],
        "sorted, and the full store evicted nothing"
    );
    assert!(matches!(
        checkpoints(&engine).last_restore(),
        Some(RestoreOutcome::Refused { name, kind: RefusalKind::Other, .. }) if name == "three"
    ));
}

#[test]
fn recapturing_a_held_name_and_discarding_work_at_the_limit() {
    let dir = fresh_dir("limit");
    let mut engine = boot(game(
        &dir,
        1,
        script(&[
            (5, Act::Capture("a")),
            (6, Act::Capture("a")),
            (7, Act::Discard("a")),
            (7, Act::Capture("b")),
        ]),
    ));
    trace(&mut engine, 10);
    assert_eq!(reported(&engine, code::CHECKPOINT_SLOTS_FULL), 0);
    let names: Vec<_> = checkpoints(&engine)
        .slots()
        .iter()
        .map(|s| s.name.clone())
        .collect();
    assert_eq!(names, ["b"], "discard runs before capture");
}

#[derive(Clone, Default)]
pub(super) struct SharedSink(pub(super) Arc<Mutex<Vec<u8>>>);

impl Write for SharedSink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn sample(engine: &mut Engine) -> (FrameIndex, WorldHash) {
    (engine.frame(), full_hash(engine))
}

fn recorded_acts() -> Script {
    script(&[
        (10, Act::Capture("a")),
        (50, Act::Restore("a")),
        (80, Act::Capture("b")),
        (320, Act::Restore("b")),
        (400, Act::Restore("a")),
    ])
}

#[test]
fn a_recording_with_deaths_replays_as_one_linear_run() {
    let dir = fresh_dir("recording");
    let sink = SharedSink::default();
    let mut engine = boot(game(&dir, 4, recorded_acts()));
    engine.set_recording(sink.clone()).unwrap();
    let mut live: Trace = vec![sample(&mut engine)];
    for _ in 0..700 {
        engine.advance_live();
        live.push(sample(&mut engine));
    }
    engine.stop_recording().unwrap();

    let bytes = sink.0.lock().unwrap().clone();
    let replayed = replay_hashes_with(game(&dir, 4, recorded_acts()), &bytes, &dir).unwrap();
    assert_eq!(replayed, live);
    let frames: Vec<u64> = live.iter().map(|(f, _)| f.as_u64()).collect();
    assert!(
        frames.windows(2).all(|w| w[1] == w[0] + 1),
        "one linear frame axis"
    );

    // Slots no longer suppress keyframes: the one at 300 sits inside the held window.
    let reader = ReplayReader::new(&bytes).unwrap();
    let inside = reader.seek(FrameIndex::new(350)).unwrap();
    let (keyframe_frame, _) = inside.keyframe.expect("a keyframe inside the held window");
    assert_eq!(keyframe_frame.as_u64(), 300);
}

/// A seek lands on a keyframe between a capture and its restore; the slots ride that keyframe, so
/// the restores the game requests after it still reproduce the live run.
#[test]
fn a_seek_inside_a_held_window_continues_to_the_live_trace() {
    let dir = fresh_dir("seek");
    let sink = SharedSink::default();
    let mut engine = boot(game(&dir, 4, recorded_acts()));
    engine.set_recording(sink.clone()).unwrap();
    let mut live: BTreeMap<u64, u64> = BTreeMap::new();
    live.insert(engine.frame().as_u64(), full_hash(&mut engine).as_u64());
    for _ in 0..700 {
        engine.advance_live();
        live.insert(engine.frame().as_u64(), full_hash(&mut engine).as_u64());
    }
    engine.stop_recording().unwrap();
    let bytes = sink.0.lock().unwrap().clone();

    let reader = ReplayReader::new(&bytes).unwrap();
    // Frame 300 holds slots `a` (captured at 10) and `b` (at 80); `b` restores at 320, `a` at 400.
    let seek = reader.seek(FrameIndex::new(350)).unwrap();
    let (keyframe_frame, snapshot) = seek.keyframe.expect("a keyframe at or before 350");
    assert_eq!(keyframe_frame.as_u64(), 300);
    let mut recon = boot(game(&dir, 4, recorded_acts()));
    recon
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .unwrap();
    assert_eq!(
        checkpoints(&recon).slots().len(),
        2,
        "the slots rode the keyframe"
    );
    assert_eq!(full_hash(&mut recon).as_u64(), live[&300]);
    let mut compared = 0;
    for record in seek.deltas {
        if let ReplayRecord::Command { command, .. } = record {
            recon.execute(command).unwrap();
            let frame = recon.frame().as_u64();
            assert_eq!(
                full_hash(&mut recon).as_u64(),
                live[&frame],
                "frame {frame}"
            );
            compared += 1;
        }
    }
    assert!(
        compared > 0 && recon.frame().as_u64() >= 600,
        "drove past both restores (to the next keyframe)"
    );
}

#[test]
fn an_engine_restore_installs_the_snapshot_store() {
    let dir = fresh_dir("install");
    let acts = script(&[
        (2, Act::Capture("a")),
        (3, Act::Restore("a")),
        (20, Act::Restore("a")),
    ]);
    let mut engine = boot(game(&dir, 4, acts.clone()));
    trace(&mut engine, 8);
    assert_eq!(checkpoints(&engine).slots().len(), 1);
    let slots = checkpoints(&engine).slots().to_vec();
    let last = checkpoints(&engine).last_restore().cloned();
    assert!(last.is_some(), "the restore at frame 3 ran");
    let snapshot = snapshot_of(&mut engine);
    let live = full_trace(&mut engine, 30);

    let mut other = boot(game(&dir, 4, acts));
    assert!(checkpoints(&other).slots().is_empty());
    other
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .unwrap();
    assert_eq!(checkpoints(&other).slots(), slots.as_slice());
    assert_eq!(checkpoints(&other).last_restore(), last.as_ref());
    assert_eq!(
        full_trace(&mut other, 30),
        live,
        "the restored store serves the restore at frame 20"
    );
}

/// A run resume replaces the store with the suspended one, so a restore requested the same frame
/// asks for a world that is gone: it is refused (`L4204`), and the resumed world is what runs on.
#[test]
fn a_restore_requested_with_a_run_resume_is_refused() {
    let dir = fresh_dir("resume-restore");
    let acts = script(&[
        (2, Act::Capture("a")),
        (4, Act::Suspend),
        (10, Act::Capture("b")),
        (12, Act::Resume),
        (12, Act::Restore("b")),
    ]);
    let mut engine = boot(game(&dir, 4, acts).run_save().persist_profile());
    trace(&mut engine, 14);
    let names: Vec<_> = checkpoints(&engine)
        .slots()
        .iter()
        .map(|slot| slot.name.as_str())
        .collect();
    assert_eq!(names, ["a"], "the suspended store replaced the live one");
    assert!(
        matches!(
            checkpoints(&engine).last_restore(),
            Some(RestoreOutcome::Refused { name, kind: RefusalKind::Other, reason })
                if name == "b" && reason.contains("replaced the world")
        ),
        "{:?}",
        checkpoints(&engine).last_restore()
    );
    assert_eq!(reported(&engine, code::CHECKPOINT_RESTORE_FAILED), 1);
}

#[test]
fn a_snapshot_without_slots_omits_the_field() {
    let dir = fresh_dir("nofield");
    let mut engine = boot(game(&dir, 4, script(&[])));
    trace(&mut engine, 3);
    assert!(snapshot_of(&mut engine).get("checkpoints").is_none());
}

/// The store adds a `WorldHash` term only while a slot is held.
#[test]
fn the_world_hash_covers_the_slot_metadata_only_while_a_slot_is_held() {
    let dir = fresh_dir("hashterm");
    let with = |acts: &[(u64, Act)]| {
        let mut engine = boot(game(&dir, 4, script(acts)));
        full_trace(&mut engine, 12)
    };
    let free = with(&[]);
    // A capture at 5 that does not move the world: the hash differs from the slot-free run from
    // the next frame, and a discard puts it back.
    let held = with(&[(5, Act::Capture("a"))]);
    assert_eq!(held[..5], free[..5]);
    assert_ne!(held[6], free[6], "a held slot is in the hash");
    let dropped = with(&[(5, Act::Capture("a")), (8, Act::Discard("a"))]);
    assert_eq!(dropped[..5], free[..5]);
    assert_ne!(dropped[6], free[6]);
    assert_eq!(dropped[9..], free[9..], "an empty store adds no term");
}

/// A structured slot and the document a keyframe restore turns it into hash alike.
#[test]
fn a_structured_slot_and_its_document_twin_hash_alike() {
    let dir = fresh_dir("twin");
    let acts = script(&[(10, Act::Capture("a"))]);
    let mut live = boot(game(&dir, 4, acts.clone()));
    trace(&mut live, 20);
    let snapshot = snapshot_of(&mut live);
    let mut twin = boot(game(&dir, 4, acts));
    twin.execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .unwrap();
    assert_eq!(full_hash(&mut twin), full_hash(&mut live));
    assert_eq!(full_trace(&mut twin, 5), full_trace(&mut live, 5));
}

#[test]
fn a_scene_load_clears_the_store() {
    let dir = fresh_dir("load");
    let mut engine = boot(game(&dir, 4, script(&[(2, Act::Capture("a"))])));
    trace(&mut engine, 5);
    engine.load_inline_scene(HUB).unwrap();
    assert!(checkpoints(&engine).slots().is_empty());
}

#[test]
fn a_bad_config_is_refused_at_build() {
    for max_slots in [0, 65] {
        let error = Engine::builder()
            .checkpoints(CheckpointConfig { max_slots })
            .build()
            .err()
            .expect("refused");
        assert_eq!(error.code, code::CHECKPOINT_CONFIG_INVALID);
    }
}

#[test]
fn checkpoint_traces_are_thread_count_invariant() {
    let run = |n: usize| {
        let dir = fresh_dir(&format!("threads-{n}"));
        let mut engine = boot(game(&dir, 4, recorded_acts()));
        trace(&mut engine, 450)
    };
    #[allow(clippy::disallowed_methods)]
    let [one, two, eight] = std::thread::scope(|scope| {
        [1usize, 2, 8]
            .map(|n| {
                let run = &run;
                scope.spawn(move || par::with_threads(n, || run(n)))
            })
            .map(|handle| {
                handle
                    .join()
                    .unwrap_or_else(|payload| std::panic::resume_unwind(payload))
            })
    });
    assert_eq!(one, two, "1 vs 2 threads");
    assert_eq!(one, eight, "1 vs 8 threads");
}

// --- Wave 2: the disk slot ----------------------------------------------------------------------

pub(super) fn persisting(dir: &Path, acts: Script) -> EngineBuilder {
    game(dir, 4, acts).persist_profile()
}

fn checkpoint_file(dir: &Path) -> PathBuf {
    dir.join("save/checkpoint.json")
}

/// Boots a persisting engine that captures `a` at frame 10 and persists it at 12, then quits.
/// Returns the world hash the capture was taken at.
fn persist_a(dir: &Path) -> WorldHash {
    let acts = script(&[(10, Act::Capture("a")), (12, Act::Persist("a"))]);
    let mut engine = boot(persisting(dir, acts));
    trace(&mut engine, 14)[10]
}

fn backups(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir.join("save"))
        .unwrap()
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| name.starts_with("checkpoint.json.bak."))
        .collect()
}

pub(super) fn refused_kind(engine: &Engine) -> RefusalKind {
    match checkpoints(engine).last_restore() {
        Some(RestoreOutcome::Refused { kind, .. }) => *kind,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

fn refused_reason(engine: &Engine) -> String {
    match checkpoints(engine).last_restore() {
        Some(RestoreOutcome::Refused { reason, .. }) => reason.clone(),
        other => panic!("expected a refusal, got {other:?}"),
    }
}

/// A later format may reshape the whole envelope, not just bump the number.
pub(super) fn unknown_newer_format(path: &Path) {
    std::fs::write(path, r#"{"format":99,"worlds":[]}"#).unwrap();
}

#[test]
fn a_reshaped_newer_disk_slot_is_refused_as_newer() {
    a_newer_disk_slot_stays("disk-reshaped", unknown_newer_format);
}

#[test]
fn a_persisted_slot_continues_after_a_relaunch_and_the_file_stays() {
    let dir = fresh_dir("disk-continue");
    let captured = persist_a(&dir);
    assert!(checkpoint_file(&dir).exists());

    let acts = script(&[(3, Act::LoadDisk), (40, Act::Restore("a"))]);
    let mut engine = boot(persisting(&dir, acts));
    let info = checkpoints(&engine).disk().cloned().expect("read at boot");
    assert!(checkpoints(&engine).disk_error().is_none());
    assert!(checkpoints(&engine).disk_refusal().is_none());
    assert!(backups(&dir).is_empty());
    assert_eq!((info.name.as_str(), info.frame.as_u64()), ("a", 11));
    assert!(
        checkpoints(&engine).slots().is_empty(),
        "nothing is loaded before the request"
    );

    let loaded = trace(&mut engine, 4);
    assert_eq!(loaded[3], captured, "the world is the slot's");
    assert_eq!(
        engine.frame().as_u64(),
        11,
        "the frame jumped forward, never back"
    );
    let clock = *engine.world().resource::<GameClock>().unwrap();
    assert_eq!(clock.game_frame(engine.frame()), info.game_frame);
    assert_eq!(
        checkpoints(&engine).last_restore(),
        Some(&RestoreOutcome::Restored {
            name: "a".to_string(),
            frame: FrameIndex::new(11),
        })
    );
    assert!(checkpoint_file(&dir).exists(), "a Continue keeps the file");
    assert_eq!(checkpoints(&engine).disk(), Some(&info));
    assert!(
        checkpoints(&engine).slot("a").is_some(),
        "the slot is in the store"
    );

    // Dying after a Continue restores it.
    let after = trace(&mut engine, 30);
    assert_eq!(
        after[29], captured,
        "the in-memory restore of the loaded slot works"
    );
}

#[test]
fn loading_the_disk_slot_twice_gives_identical_worlds() {
    let dir = fresh_dir("disk-twice");
    persist_a(&dir);
    let acts = script(&[(3, Act::LoadDisk), (20, Act::LoadDisk)]);
    let mut engine = boot(persisting(&dir, acts));
    let first = trace(&mut engine, 4)[3];
    let second = trace(&mut engine, 10)[9];
    assert_eq!(first, second);
}

#[test]
fn discard_disk_removes_the_file() {
    let dir = fresh_dir("disk-discard");
    persist_a(&dir);
    let mut engine = boot(persisting(&dir, script(&[(2, Act::DiscardDisk)])));
    assert!(checkpoints(&engine).disk().is_some());
    trace(&mut engine, 4);
    assert!(!checkpoint_file(&dir).exists());
    assert!(checkpoints(&engine).disk().is_none());
}

fn refused_load_leaves_the_world_alone(label: &str, kind: RefusalKind, spoil: impl Fn(&Path)) {
    let dir = fresh_dir(label);
    persist_a(&dir);

    // Spoiled after the boot, so it is the load that refuses it.
    let mut engine = boot(persisting(&dir, script(&[(3, Act::LoadDisk)])));
    assert!(checkpoints(&engine).disk().is_some(), "{label}");
    spoil(&checkpoint_file(&dir));
    let control_dir = fresh_dir(&format!("{label}-control"));
    let mut control = boot(game(&control_dir, 4, script(&[])));
    assert_eq!(
        trace(&mut engine, 6),
        trace(&mut control, 6),
        "{label}: the world is untouched"
    );

    let reason = refused_reason(&engine);
    assert!(!reason.is_empty());
    assert_eq!(refused_kind(&engine), kind, "{label}");
    assert_eq!(
        checkpoints(&engine).disk_error().map(|d| d.code),
        Some(code::CHECKPOINT_DISK_LOAD_REFUSED),
        "{label}"
    );
    assert_eq!(checkpoints(&engine).disk_refusal(), Some(kind), "{label}");
    assert!(checkpoints(&engine).disk().is_none(), "{label}");
    assert!(checkpoints(&engine).slots().is_empty(), "{label}");
    assert!(!checkpoint_file(&dir).exists(), "{label}: renamed away");
    assert_eq!(backups(&dir).len(), 1, "{label}");
}

pub(super) fn edit_file(path: &Path, edit: impl FnOnce(&mut Value)) {
    let mut file: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    edit(&mut file);
    std::fs::write(path, serde_json::to_string(&file).unwrap()).unwrap();
}

/// Changes one digit of the `Tally` sum a save holds, as a flipped bit would.
pub(super) fn change_a_digit(path: &Path) {
    change_the_digit_after(path, "\"sum\":");
}

pub(super) fn change_the_digit_after(path: &Path, key: &str) {
    let mut bytes = std::fs::read(path).unwrap();
    let key = key.as_bytes();
    let at = bytes.windows(key.len()).position(|w| w == key).unwrap() + key.len();
    bytes[at] = if bytes[at] == b'9' {
        b'8'
    } else {
        bytes[at] + 1
    };
    std::fs::write(path, bytes).unwrap();
}

/// Replaces the first `from` in the file's text, as damage outside the world would.
pub(super) fn change_text(path: &Path, from: &str, to: &str) {
    let text = std::fs::read_to_string(path).unwrap();
    assert!(text.contains(from), "no {from} in {text}");
    std::fs::write(path, text.replacen(from, to, 1)).unwrap();
}

/// Edits the slot document and drops the checksum, so only the restore can refuse it.
pub(super) fn edit_slot(path: &Path, edit: impl FnOnce(&mut Value)) {
    edit_file(path, |file| {
        edit(&mut file["slot"]);
        file.as_object_mut().unwrap().remove("body_hash");
    });
}

pub(super) fn foreign_build(path: &Path) {
    edit_file(path, |file| {
        file["build"]["engine_version"] = json!("0.0.0-old");
    });
}

pub(super) fn not_json(path: &Path) {
    std::fs::write(path, "{ not json").unwrap();
}

pub(super) fn newer_format(path: &Path) {
    edit_file(path, |file| file["format"] = json!(99));
}

#[test]
fn a_disk_slot_that_no_longer_restores_is_unreadable() {
    // The envelope still reads; only the restore looks at the slot document's own format.
    refused_load_leaves_the_world_alone("disk-unrestorable", RefusalKind::Unreadable, |path| {
        edit_slot(path, |slot| slot["format"] = json!(99));
    });
}

#[test]
fn a_disk_slot_with_a_changed_value_is_damaged() {
    refused_load_leaves_the_world_alone("disk-damaged", RefusalKind::Unreadable, change_a_digit);
    boot_refuses(
        "boot-damaged",
        RefusalKind::Unreadable,
        "checksum",
        change_a_digit,
    );
}

#[test]
fn a_disk_slot_without_a_body_hash_still_loads() {
    let dir = fresh_dir("disk-no-hash");
    let captured = persist_a(&dir);
    edit_file(&checkpoint_file(&dir), |file| {
        assert!(file.as_object_mut().unwrap().remove("body_hash").is_some());
    });
    let mut engine = boot(persisting(&dir, script(&[(3, Act::LoadDisk)])));
    assert_eq!(trace(&mut engine, 4)[3], captured);
}

/// An envelope field and what damages it.
pub(super) type Edit = (&'static str, fn(&Path));

/// [`persist_a`] in a scene loaded from a file, so the envelope holds a `scene_path`.
fn persist_a_from_a_file(dir: &Path) -> WorldHash {
    std::fs::write(dir.join("hub.yaml"), HUB).unwrap();
    let acts = script(&[(10, Act::Capture("a")), (12, Act::Persist("a"))]);
    let mut engine = persisting(dir, acts).build().expect("boots");
    assert!(load(&mut engine, "hub.yaml"));
    trace(&mut engine, 14)[10]
}

#[test]
fn a_disk_slot_with_a_changed_head_field_is_damaged() {
    let edits: [Edit; 6] = [
        ("frame", |file| change_the_digit_after(file, "\"frame\":")),
        ("scene_path", |file| {
            change_text(
                file,
                "\"scene_path\":\"hub.yaml",
                "\"scene_path\":\"hub.yamk",
            );
        }),
        ("name", |file| {
            change_text(file, "\"name\":\"a\"", "\"name\":\"b\"");
        }),
        ("scene", |file| {
            change_text(file, "\"scene\":\"hub\"", "\"scene\":\"hvb\"");
        }),
        ("authored_names", |file| {
            change_text(
                file,
                "\"authored_names\":[\"crate0",
                "\"authored_names\":[\"crate9",
            );
        }),
        ("live", |file| {
            change_text(file, "\"body_hash\"", "\"live\":true,\"body_hash\"");
        }),
    ];
    for (field, edit) in edits {
        let label = format!("head-{field}");
        let dir = fresh_dir(&label);
        persist_a_from_a_file(&dir);
        boot_refuses_the_file_in(&dir, &label, RefusalKind::Unreadable, "checksum", edit);
    }
}

#[test]
fn a_disk_slot_without_a_head_hash_or_any_hash_still_loads() {
    for (label, keys) in [
        ("disk-no-head-hash", &["head_hash"][..]),
        ("disk-no-hashes", &["head_hash", "body_hash"][..]),
    ] {
        let dir = fresh_dir(label);
        let captured = persist_a(&dir);
        edit_file(&checkpoint_file(&dir), |file| {
            for key in keys {
                let removed = file.as_object_mut().unwrap().remove(*key);
                assert!(removed.is_some(), "{label}: {key}");
            }
        });
        let mut engine = boot(persisting(&dir, script(&[(3, Act::LoadDisk)])));
        assert_eq!(trace(&mut engine, 4)[3], captured, "{label}");
    }
}

#[test]
fn a_foreign_build_is_refused_and_backed_up() {
    refused_load_leaves_the_world_alone("disk-build", RefusalKind::OtherBuild, foreign_build);
}

#[test]
fn a_garbled_file_is_refused_and_backed_up() {
    refused_load_leaves_the_world_alone("disk-garbled", RefusalKind::Unreadable, not_json);
}

#[test]
fn a_newer_format_file_is_refused_as_another_build() {
    a_newer_disk_slot_stays("disk-newer", newer_format);
}

/// A newer version's `checkpoint.json` keeps its name through boots and loads; the first write or
/// discard moves it aside.
fn a_newer_disk_slot_stays(label: &str, spoil: fn(&Path)) {
    let dir = fresh_dir(label);
    persist_a(&dir);
    let file = checkpoint_file(&dir);
    spoil(&file);
    let newer = std::fs::read(&file).unwrap();
    let stays = |engine: &Engine, when: &str| {
        let at = format!("{label}, {when}");
        assert_eq!(std::fs::read(&file).ok().as_ref(), Some(&newer), "{at}");
        assert!(backups(&dir).is_empty(), "{at}");
        let held = checkpoints(engine);
        assert!(held.disk().is_none(), "{at}");
        assert_eq!(held.disk_refusal(), Some(RefusalKind::OtherBuild), "{at}");
        let error = held.disk_error().expect("refused");
        assert_eq!(error.code, code::CHECKPOINT_DISK_LOAD_REFUSED, "{at}");
        let words = "newer version; it was left in place; the next persist or discard moves it \
                     aside first";
        assert!(error.message.contains(words), "{at}: {}", error.message);
    };

    stays(&boot(persisting(&dir, script(&[]))), "first boot");
    let mut engine = boot(persisting(&dir, script(&[])));
    stays(&engine, "second boot");
    ask(&mut engine, |c| c.load_disk());
    assert_eq!(refused_kind(&engine), RefusalKind::OtherBuild, "{label}");
    stays(&engine, "load_disk");

    ask(&mut engine, |c| c.capture("a"));
    ask(&mut engine, |c| c.persist("a"));
    assert_eq!(
        backup_contents(&file),
        std::slice::from_ref(&newer),
        "{label}"
    );
    assert!(checkpoints(&engine).disk_error().is_none(), "{label}");
    assert!(
        checkpoints(&boot(persisting(&dir, script(&[]))))
            .disk()
            .is_some()
    );

    // A discard, of a file that turned newer after a good boot read.
    let dir = fresh_dir(&format!("{label}-discard"));
    persist_a(&dir);
    let file = checkpoint_file(&dir);
    let mut engine = boot(persisting(&dir, script(&[])));
    spoil(&file);
    let newer = std::fs::read(&file).unwrap();
    ask(&mut engine, |c| c.load_disk());
    assert_eq!(std::fs::read(&file).unwrap(), newer, "{label}");
    assert!(checkpoints(&engine).disk().is_none(), "{label}");
    ask(&mut engine, |c| c.discard_disk());
    assert!(!file.exists(), "{label}");
    assert_eq!(backup_contents(&file), [newer], "{label}");
}

fn boot_refuses(label: &str, kind: RefusalKind, fragment: &str, spoil: impl Fn(&Path)) {
    let dir = fresh_dir(label);
    persist_a(&dir);
    boot_refuses_the_file_in(&dir, label, kind, fragment, spoil);
}

fn boot_refuses_the_file_in(
    dir: &Path,
    label: &str,
    kind: RefusalKind,
    fragment: &str,
    spoil: impl Fn(&Path),
) {
    spoil(&checkpoint_file(dir));

    let mut engine = boot(persisting(dir, script(&[])));
    let held = checkpoints(&engine);
    assert!(held.disk().is_none(), "{label}");
    let error = held.disk_error().expect("refused at boot");
    assert_eq!(error.code, code::CHECKPOINT_DISK_LOAD_REFUSED, "{label}");
    assert!(
        error.message.contains(fragment),
        "{label}: {}",
        error.message
    );
    assert_eq!(held.disk_refusal(), Some(kind), "{label}");
    assert!(
        held.last_restore().is_none(),
        "{label}: nothing was restored"
    );
    assert!(!checkpoint_file(dir).exists(), "{label}: renamed away");
    assert_eq!(backups(dir).len(), 1, "{label}");

    let control_dir = fresh_dir(&format!("{label}-control"));
    let mut control = boot(game(&control_dir, 4, script(&[])));
    assert_eq!(
        trace(&mut engine, 3),
        trace(&mut control, 3),
        "{label}: the world is untouched"
    );
}

#[test]
fn a_truncated_file_is_refused_at_boot() {
    boot_refuses(
        "boot-truncated",
        RefusalKind::Unreadable,
        "unreadable",
        |path| {
            let bytes = std::fs::read(path).unwrap();
            std::fs::write(path, &bytes[..bytes.len() / 2]).unwrap();
        },
    );
}

#[test]
fn a_non_json_file_is_refused_at_boot() {
    boot_refuses(
        "boot-garbled",
        RefusalKind::Unreadable,
        "unreadable",
        not_json,
    );
}

#[test]
fn a_foreign_build_is_refused_at_boot() {
    boot_refuses(
        "boot-build",
        RefusalKind::OtherBuild,
        "saved by engine",
        foreign_build,
    );
}

#[test]
fn a_missing_disk_file_is_silent_at_boot() {
    let dir = fresh_dir("boot-missing");
    let engine = boot(persisting(&dir, script(&[])));
    assert!(checkpoints(&engine).disk().is_none());
    assert!(checkpoints(&engine).disk_error().is_none());
    assert!(checkpoints(&engine).disk_refusal().is_none());
    assert!(!checkpoint_file(&dir).exists());
    assert!(!dir.join("save").exists() || backups(&dir).is_empty());
}

#[test]
fn a_missing_disk_file_is_refused_as_unreadable() {
    let dir = fresh_dir("disk-missing");
    let mut engine = boot(persisting(&dir, script(&[(3, Act::LoadDisk)])));
    trace(&mut engine, 6);
    assert_eq!(refused_kind(&engine), RefusalKind::Unreadable);
}

/// A snapshot written before `kind` existed still loads.
#[test]
fn a_snapshot_refusal_without_a_kind_loads_as_other() {
    let dir = fresh_dir("kindless");
    let acts = script(&[(2, Act::Restore("nothing"))]);
    let mut engine = boot(game(&dir, 4, acts.clone()));
    trace(&mut engine, 5);
    let mut snapshot = snapshot_of(&mut engine);
    let last = &mut snapshot["checkpoints"]["last_restore"];
    assert_eq!(last["kind"], "other");
    last.as_object_mut().unwrap().remove("kind");

    let mut other = boot(game(&dir, 4, acts));
    other
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .unwrap();
    assert_eq!(refused_kind(&other), RefusalKind::Other);
}

#[test]
fn a_snapshot_keeps_the_refusal_kind() {
    let dir = fresh_dir("kind-kept");
    let acts = script(&[(2, Act::LoadDisk)]);
    let mut engine = boot(game(&dir, 4, acts.clone()));
    trace(&mut engine, 5);
    let snapshot = snapshot_of(&mut engine);

    let mut other = boot(game(&dir, 4, acts));
    other
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .unwrap();
    assert_eq!(refused_kind(&other), RefusalKind::NoHost);
}

#[test]
fn a_load_while_recording_is_refused_and_the_file_is_kept() {
    let dir = fresh_dir("disk-recording");
    persist_a(&dir);
    let mut engine = boot(persisting(&dir, script(&[(3, Act::LoadDisk)])));
    engine.set_recording(SharedSink::default()).unwrap();
    trace(&mut engine, 6);
    assert!(refused_reason(&engine).contains("recording"));
    assert_eq!(refused_kind(&engine), RefusalKind::Recording);
    assert_eq!(
        checkpoints(&engine).disk_refusal(),
        Some(RefusalKind::Recording)
    );
    assert_eq!(
        checkpoints(&engine).disk_error().map(|d| d.code),
        Some(code::CHECKPOINT_DISK_LOAD_REFUSED)
    );
    assert!(checkpoint_file(&dir).exists(), "the file is kept");
    assert!(backups(&dir).is_empty(), "and not backed up");
    assert!(checkpoints(&engine).disk().is_some());
    assert!(checkpoints(&engine).slots().is_empty());
}

#[test]
fn a_host_that_keeps_no_saves_updates_disk_and_writes_nothing() {
    let dir = fresh_dir("disk-ephemeral");
    let acts = script(&[
        (2, Act::Capture("a")),
        (3, Act::Persist("a")),
        (6, Act::LoadDisk),
    ]);
    let mut engine = boot(game(&dir, 4, acts));
    trace(&mut engine, 5);
    assert_eq!(
        checkpoints(&engine).disk().map(|d| d.name.as_str()),
        Some("a")
    );
    assert!(!checkpoint_file(&dir).exists());
    trace(&mut engine, 3);
    assert!(refused_reason(&engine).contains("keeps no saves"));
    assert_eq!(refused_kind(&engine), RefusalKind::NoHost);
}

#[test]
fn persisting_an_unknown_name_reports_l4200_and_writes_nothing() {
    let dir = fresh_dir("disk-unknown");
    let mut engine = boot(persisting(&dir, script(&[(2, Act::Persist("nope"))])));
    trace(&mut engine, 4);
    assert_eq!(reported(&engine, code::CHECKPOINT_NO_SLOT), 1);
    assert!(!checkpoint_file(&dir).exists());
    assert!(checkpoints(&engine).disk().is_none());
}

#[test]
fn a_disk_load_keeps_the_live_profile() {
    let dir = fresh_dir("disk-profile");
    persist_a(&dir);
    let acts = script(&[(2, Act::Earn), (3, Act::LoadDisk)]);
    let mut engine = boot(persisting(&dir, acts));
    trace(&mut engine, 5);
    let profile = engine.world().resource::<Profile<Save>>().unwrap();
    assert_eq!(
        profile.get().deaths,
        1,
        "the live profile survives a Continue"
    );
}

/// The in-memory (structured) restore against the disk (document) restore of the same capture:
/// the same world after the restore and the same future.
#[test]
fn a_structured_restore_matches_the_document_restore() {
    let (mem_dir, disk_dir) = (fresh_dir("equiv-mem"), fresh_dir("equiv-disk"));
    let mut mem = boot(persisting(
        &mem_dir,
        script(&[(10, Act::Capture("a")), (130, Act::Restore("a"))]),
    ));
    let mut disk = boot(persisting(
        &disk_dir,
        script(&[
            (10, Act::Capture("a")),
            (12, Act::Persist("a")),
            (130, Act::LoadDisk),
        ]),
    ));
    let from_memory = trace(&mut mem, 131 + 120);
    let from_disk = trace(&mut disk, 131 + 120);
    assert!(
        checkpoint_file(&disk_dir).exists(),
        "the disk twin persisted"
    );
    assert_eq!(
        from_memory[130], from_memory[10],
        "the restore is the capture"
    );
    assert_eq!(
        from_memory[130], from_disk[130],
        "same world after the restore"
    );
    assert_eq!(from_memory, from_disk, "same trace, before and after");
}

/// A restored slot is the world as captured, however the live world moved since, and restoring
/// does not consume or alias it.
#[test]
fn a_slot_is_not_aliased_by_the_live_world() {
    let dir = fresh_dir("alias");
    let mut engine = boot(game(
        &dir,
        4,
        script(&[
            (10, Act::Capture("a")),
            (30, Act::Churn),
            (60, Act::Restore("a")),
            (70, Act::Churn),
            (90, Act::Restore("a")),
        ]),
    ));
    let all = trace(&mut engine, 120);
    assert_ne!(all[59], all[10], "the churn moved the live world");
    assert_eq!(all[60], all[10], "first restore");
    assert_ne!(all[89], all[10], "the second churn moved it again");
    assert_eq!(all[90], all[10], "second restore: identical to the first");
    assert_eq!(all[61..70], all[11..20], "and the same future");
}

/// A NaN no longer fails a capture; it fails the disk write, which reports `L4208`, writes nothing
/// and leaves the slot restorable in memory.
#[test]
fn persisting_a_slot_with_a_non_finite_value_reports_l4208_and_the_slot_still_restores() {
    let dir = fresh_dir("nan");
    let mut engine = boot(persisting(
        &dir,
        script(&[
            (2, Act::Poison),
            (4, Act::Capture("a")),
            (6, Act::Persist("a")),
            (10, Act::Restore("a")),
        ]),
    ));
    for _ in 0..12 {
        engine.advance_live();
    }
    assert_eq!(reported(&engine, code::CHECKPOINT_CAPTURE_FAILED), 0);
    assert!(checkpoints(&engine).slot("a").is_some(), "the capture held");
    let error = checkpoints(&engine).disk_error().expect("the write failed");
    assert_eq!(error.code, code::CHECKPOINT_DISK_WRITE_FAILED);
    assert!(error.message.contains("non-finite"), "{}", error.message);
    assert!(!checkpoint_file(&dir).exists(), "nothing was written");
    assert!(checkpoints(&engine).disk().is_none());
    assert_eq!(
        checkpoints(&engine).last_restore(),
        Some(&RestoreOutcome::Restored {
            name: "a".to_string(),
            frame: FrameIndex::new(5),
        }),
        "the slot restores in memory"
    );
}

// ---- the wire verbs (`checkpoint.*`) ----

fn named(name: &str) -> ludion_protocol::command::CheckpointNameParams {
    ludion_protocol::command::CheckpointNameParams { name: name.into() }
}

fn step(ticks: u64) -> Command {
    Command::SimStep(ludion_protocol::command::SimStepParams { ticks, hash: false })
}

fn wire_slots(engine: &mut Engine, command: Command) -> Vec<(String, u64)> {
    match engine.execute(command).unwrap().body {
        ResponseBody::Checkpoints { slots, .. } => {
            slots.into_iter().map(|s| (s.name, s.frame)).collect()
        }
        other => panic!("expected checkpoints, got {other:?}"),
    }
}

#[test]
fn the_wire_verbs_capture_restore_and_discard_through_the_drain_code() {
    let dir = fresh_dir("wire");
    let mut engine = boot(game(&dir, 2, script(&[])));
    let captured = hash(&engine);
    assert_eq!(
        wire_slots(&mut engine, Command::CheckpointCapture(named("a"))),
        [("a".to_string(), 0)]
    );
    engine.execute(step(7)).unwrap();
    assert_ne!(hash(&engine), captured);
    let reply = engine
        .execute(Command::CheckpointRestore(named("a")))
        .unwrap();
    assert_eq!(reply.frame.as_u64(), 7, "the frame does not move back");
    assert_eq!(hash(&engine), captured, "the world is the capture");
    match reply.body {
        ResponseBody::Checkpoints {
            slots,
            last_restore:
                Some(ludion_protocol::response::CheckpointRestore::Restored { name, frame }),
            ..
        } => {
            assert_eq!(slots.len(), 1);
            assert_eq!((name.as_str(), frame), ("a", 0));
        }
        other => panic!("expected a restored outcome, got {other:?}"),
    }
    match engine.execute(Command::CheckpointList).unwrap().body {
        ResponseBody::Checkpoints { last_restore, .. } => assert!(last_restore.is_some()),
        other => panic!("expected checkpoints, got {other:?}"),
    }
    assert_eq!(
        wire_slots(&mut engine, Command::CheckpointDiscard(named("nothing"))).len(),
        1,
        "an unknown discard is not an error"
    );
    assert!(wire_slots(&mut engine, Command::CheckpointDiscard(named("a"))).is_empty());
}

#[test]
fn the_wire_verbs_refuse_with_the_drain_diagnostics() {
    let dir = fresh_dir("wire-refuse");
    let mut engine = boot(game(&dir, 1, script(&[])));
    let err = |engine: &mut Engine, command| engine.execute(command).unwrap_err().code;
    assert_eq!(
        err(&mut engine, Command::CheckpointRestore(named("nothing"))),
        code::CHECKPOINT_NO_SLOT
    );
    assert_eq!(
        err(&mut engine, Command::CheckpointCapture(named("bad name"))),
        code::CHECKPOINT_NAME_INVALID
    );
    assert_eq!(
        err(&mut engine, Command::CheckpointRestore(named(""))),
        code::CHECKPOINT_NAME_INVALID
    );
    engine
        .execute(Command::CheckpointCapture(named("one")))
        .unwrap();
    assert_eq!(
        err(&mut engine, Command::CheckpointCapture(named("two"))),
        code::CHECKPOINT_SLOTS_FULL
    );
    match engine.execute(Command::CheckpointList).unwrap().body {
        ResponseBody::Checkpoints {
            last_restore: Some(CheckpointRestore::Refused { name, kind, .. }),
            ..
        } => {
            assert_eq!(name, "nothing");
            assert_eq!(kind, CheckpointRefusal::Other);
        }
        other => panic!("expected a refused outcome, got {other:?}"),
    }
}

#[test]
fn the_wire_verbs_need_an_engine_with_checkpoints() {
    let mut engine = Engine::new();
    engine
        .load_inline_scene("format: 1\nentities: []\n")
        .unwrap();
    for command in [
        Command::CheckpointList,
        Command::CheckpointCapture(named("a")),
        Command::CheckpointRestore(named("a")),
        Command::CheckpointDiscard(named("a")),
    ] {
        assert_eq!(
            engine.execute(command).unwrap_err().code,
            code::CHECKPOINTS_NOT_ENABLED
        );
    }
}

#[test]
fn a_wire_capture_and_restore_session_replays_to_the_same_trace() {
    let dir = fresh_dir("wire-replay");
    let sink = SharedSink::default();
    let mut engine = boot(game(&dir, 2, script(&[])));
    engine.set_recording(sink.clone()).unwrap();
    let live = ludion_engine::drive_hashes(
        &mut engine,
        vec![
            step(5),
            Command::CheckpointCapture(named("a")),
            step(20),
            Command::CheckpointRestore(named("a")),
            step(20),
            Command::CheckpointDiscard(named("a")),
            step(3),
        ],
    )
    .unwrap();
    engine.stop_recording().unwrap();
    let bytes = sink.0.lock().unwrap().clone();
    let replayed = replay_hashes_with(game(&dir, 2, script(&[])), &bytes, &dir).unwrap();
    assert_eq!(replayed, live);
}

/// Persists slot `name` onto a disk slot that was refused and not backed up, then again once the
/// backup can be made. `engine`'s script persists once before `ticks` and once in the 8 after.
fn persists_only_after_the_backup(dir: &Path, engine: &mut Engine, ticks: usize, backup: &Path) {
    let file = checkpoint_file(dir);
    let old = std::fs::read(&file).unwrap();
    trace(engine, ticks);
    assert_eq!(std::fs::read(&file).unwrap(), old, "no backup, no write");
    assert_eq!(
        checkpoints(engine).disk_error().map(|d| d.code),
        Some(code::CHECKPOINT_DISK_WRITE_FAILED)
    );

    std::fs::remove_dir(backup).unwrap();
    trace(engine, 8);
    assert_eq!(std::fs::read(backup).unwrap(), old);
    assert_ne!(std::fs::read(&file).unwrap(), old, "the new save");
    assert!(checkpoints(engine).disk_error().is_none());
}

#[test]
fn a_persist_over_a_disk_slot_refused_at_boot_waits_for_its_backup() {
    let dir = fresh_dir("disk-boot-blocked");
    std::fs::create_dir_all(dir.join("save")).unwrap();
    not_json(&checkpoint_file(&dir));
    let backup = block_backup(&checkpoint_file(&dir));

    let acts = script(&[
        (3, Act::Capture("a")),
        (5, Act::Persist("a")),
        (12, Act::Persist("a")),
    ]);
    let mut engine = boot(persisting(&dir, acts));
    persists_only_after_the_backup(&dir, &mut engine, 8, &backup);
}

#[test]
fn a_persist_over_a_disk_slot_refused_at_load_waits_for_its_backup() {
    let dir = fresh_dir("disk-load-blocked");
    persist_a(&dir);

    let acts = script(&[
        (3, Act::LoadDisk),
        (5, Act::Capture("b")),
        (7, Act::Persist("b")),
        (14, Act::Persist("b")),
    ]);
    let mut engine = boot(persisting(&dir, acts));
    not_json(&checkpoint_file(&dir));
    let backup = block_backup(&checkpoint_file(&dir));
    trace(&mut engine, 5);
    assert_eq!(refused_kind(&engine), RefusalKind::Unreadable);
    persists_only_after_the_backup(&dir, &mut engine, 5, &backup);
}

#[cfg(unix)]
#[test]
fn a_disk_slot_that_cannot_be_read_is_moved_aside_and_saving_goes_on() {
    use super::player_profile::{assert_backed_up, write_locked};
    let dir = fresh_dir("disk-locked");
    let file = checkpoint_file(&dir);
    write_locked(&file, b"the old run");

    let acts = script(&[(3, Act::Capture("a")), (5, Act::Persist("a"))]);
    let mut engine = boot(persisting(&dir, acts));
    trace(&mut engine, 8);

    assert!(checkpoints(&engine).disk_error().is_none());
    assert_backed_up(&file, b"the old run");
    assert!(file.exists(), "the new save");
}

#[test]
fn a_persist_that_cannot_be_written_moves_nothing() {
    use super::player_profile::{block_temps, temp_files, unblock_temps};
    let dir = fresh_dir("disk-unwritable");
    std::fs::create_dir_all(dir.join("save")).unwrap();
    let file = checkpoint_file(&dir);
    not_json(&file);
    let old = std::fs::read(&file).unwrap();
    let backup = block_backup(&file);

    let acts = script(&[
        (3, Act::Capture("a")),
        (5, Act::Persist("a")),
        (12, Act::Persist("a")),
    ]);
    let mut engine = boot(persisting(&dir, acts));
    std::fs::remove_dir(&backup).unwrap();
    block_temps(&file);
    trace(&mut engine, 8);
    assert_eq!(std::fs::read(&file).unwrap(), old, "still in place");
    assert!(backups(&dir).is_empty(), "nothing moved");
    let error = checkpoints(&engine).disk_error().expect("the failed write");
    assert_eq!(error.code, code::CHECKPOINT_DISK_WRITE_FAILED);
    let help = error.help.as_deref().unwrap();
    assert!(!help.contains(".bak."), "{help}");
    assert_eq!(temp_files(&file), Vec::<String>::new());

    unblock_temps(&file);
    trace(&mut engine, 8);
    assert_eq!(std::fs::read(&backup).unwrap(), old);
    assert!(checkpoints(&engine).disk_error().is_none());
}

#[test]
fn discard_disk_keeps_a_refused_disk_slot_until_it_is_backed_up() {
    let dir = fresh_dir("disk-discard-blocked");
    std::fs::create_dir_all(dir.join("save")).unwrap();
    let file = checkpoint_file(&dir);
    not_json(&file);
    let old = std::fs::read(&file).unwrap();
    let backup = block_backup(&file);

    let acts = script(&[(3, Act::DiscardDisk), (8, Act::DiscardDisk)]);
    let mut engine = boot(persisting(&dir, acts));
    trace(&mut engine, 6);
    assert_eq!(std::fs::read(&file).unwrap(), old, "the only copy");
    let error = checkpoints(&engine)
        .disk_error()
        .expect("the refusal to delete");
    assert_eq!(error.code, code::CHECKPOINT_DISK_WRITE_FAILED);
    let help = error.help.as_deref().unwrap();
    assert!(help.contains(&backup.display().to_string()), "{help}");

    std::fs::remove_dir(&backup).unwrap();
    trace(&mut engine, 6);
    assert_eq!(std::fs::read(&backup).unwrap(), old);
    assert!(!file.exists());
    assert!(checkpoints(&engine).disk_error().is_none());
}

#[cfg(unix)]
#[test]
fn a_disk_slot_that_cannot_be_read_stays_where_it_is_until_it_can() {
    use super::player_profile::{backups_of, unlock, write_locked};
    let dir = fresh_dir("disk-locked-load");
    persist_a(&dir);
    let file = checkpoint_file(&dir);
    let old = std::fs::read(&file).unwrap();
    write_locked(&file, &old);
    if std::fs::read(&file).is_ok() {
        return; // root reads it all the same
    }

    let acts = script(&[(3, Act::LoadDisk), (8, Act::LoadDisk)]);
    let mut engine = boot(persisting(&dir, acts));
    trace(&mut engine, 5);
    assert!(file.exists(), "nothing moves at boot or at load");
    assert_eq!(backups_of(&file), Vec::<String>::new());
    assert_eq!(refused_kind(&engine), RefusalKind::Unreadable);
    let reason = refused_reason(&engine);
    assert!(reason.contains("left in place"), "{reason}");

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
    assert_eq!(std::fs::read(&file).unwrap(), old);
    assert_eq!(backups_of(&file), Vec::<String>::new());
}

#[test]
fn a_refused_disk_slot_names_its_backup() {
    let dir = fresh_dir("disk-named-backup");
    std::fs::create_dir_all(dir.join("save")).unwrap();
    not_json(&checkpoint_file(&dir));
    let engine = boot(persisting(&dir, script(&[])));
    let kept = backups(&dir);
    assert_eq!(kept.len(), 1, "{kept:?}");
    let error = checkpoints(&engine).disk_error().expect("the refusal");
    let help = error.help.as_deref().unwrap();
    assert!(help.contains(&kept[0]), "{help}");
}

// --- A replayed scene load carries its scene path ----------------------------------------------

fn load(engine: &mut Engine, path: &str) -> bool {
    engine
        .execute(Command::SceneLoad(SceneLoadParams { path: path.into() }))
        .is_ok()
}

fn capture_over_the_wire(engine: &mut Engine) {
    engine
        .execute(Command::CheckpointCapture(CheckpointNameParams {
            name: "a".into(),
        }))
        .unwrap();
}

/// A replay samples a frame once the commands at its boundary have run.
fn settle(engine: &mut Engine, trace: &mut Trace) {
    *trace.last_mut().unwrap() = sample(engine);
}

fn tick(engine: &mut Engine, live: &mut Trace, n: usize) {
    for _ in 0..n {
        engine.advance_live();
        live.push(sample(engine));
    }
}

/// Records `drive` over the hub, running `acts` in the game, and returns the live trace and the
/// file.
fn record_drive(
    dir: &Path,
    acts: &Script,
    drive: impl FnOnce(&mut Engine, &mut Trace),
) -> (Trace, Vec<u8>) {
    let sink = SharedSink::default();
    let mut engine = boot(game(dir, 4, acts.clone()));
    engine.set_recording(sink.clone()).unwrap();
    let mut live = vec![sample(&mut engine)];
    drive(&mut engine, &mut live);
    engine.stop_recording().unwrap();
    let bytes = sink.0.lock().unwrap().clone();
    (live, bytes)
}

fn assert_replays(dir: &Path, acts: &Script, live: &Trace, bytes: &[u8]) {
    let replayed = replay_hashes_with(game(dir, 4, acts.clone()), bytes, dir).unwrap();
    assert_eq!(&replayed, live);
}

#[test]
fn a_wire_capture_after_a_recorded_load_replays_to_the_live_hashes() {
    let dir = fresh_dir("load-wire");
    let acts = script(&[]);
    let (live, bytes) = record_drive(&dir, &acts, |engine, live| {
        tick(engine, live, 2);
        assert!(load(engine, "next.yaml"));
        settle(engine, live);
        tick(engine, live, 3);
        capture_over_the_wire(engine);
        settle(engine, live);
        tick(engine, live, 3);
    });
    assert_replays(&dir, &acts, &live, &bytes);
}

#[test]
fn a_game_capture_after_a_recorded_load_replays_to_the_live_hashes() {
    let dir = fresh_dir("load-game");
    let acts = script(&[(5, Act::Capture("a"))]);
    let (live, bytes) = record_drive(&dir, &acts, |engine, live| {
        tick(engine, live, 2);
        assert!(load(engine, "next.yaml"));
        settle(engine, live);
        tick(engine, live, 8);
    });
    assert_replays(&dir, &acts, &live, &bytes);
}

#[test]
fn a_loaded_subfolder_path_replays_as_it_was_given() {
    let dir = fresh_dir("load-subfolder");
    std::fs::create_dir(dir.join("levels")).unwrap();
    std::fs::write(dir.join("levels/two.yaml"), NEXT).unwrap();
    let acts = script(&[(5, Act::Capture("a"))]);
    let (live, bytes) = record_drive(&dir, &acts, |engine, live| {
        tick(engine, live, 2);
        assert!(load(engine, "levels/two.yaml"));
        settle(engine, live);
        tick(engine, live, 8);
    });
    // The record alone carries the load.
    std::fs::remove_dir_all(dir.join("levels")).unwrap();
    assert_replays(&dir, &acts, &live, &bytes);
}

#[test]
fn a_refused_load_leaves_the_replayed_path_as_it_was() {
    let dir = fresh_dir("load-refused");
    std::fs::write(dir.join("broken.yaml"), "format: 1\nentities: [\n").unwrap();
    let acts = script(&[(5, Act::Capture("a"))]);
    let (live, bytes) = record_drive(&dir, &acts, |engine, live| {
        tick(engine, live, 2);
        assert!(load(engine, "next.yaml"));
        settle(engine, live);
        assert!(!load(engine, "broken.yaml"));
        assert!(!load(engine, "missing.yaml"));
        tick(engine, live, 8);
    });
    assert_replays(&dir, &acts, &live, &bytes);
}

#[test]
fn a_capture_after_an_inline_load_replays_without_a_path() {
    let dir = fresh_dir("load-inline");
    let acts = script(&[(5, Act::Capture("a"))]);
    let (live, bytes) = record_drive(&dir, &acts, |engine, live| tick(engine, live, 8));
    assert_replays(&dir, &acts, &live, &bytes);
}

/// Restores the keyframe at frame 0 and drives the records after it, returning the samples from
/// there on.
fn seek_and_drive(dir: &Path, acts: &Script, bytes: &[u8]) -> Trace {
    let mut records: Vec<_> = ReplayReader::new(bytes)
        .unwrap()
        .records()
        .unwrap()
        .into_iter()
        .collect();
    let at = records
        .iter()
        .rposition(|r| matches!(r, ReplayRecord::Keyframe { frame, .. } if frame.as_u64() == 0))
        .expect("the keyframe");
    let rest = records.split_off(at + 1);
    let Some(ReplayRecord::Keyframe { snapshot, .. }) = records.pop() else {
        unreachable!("the last record is the keyframe");
    };
    let mut engine = boot(game(dir, 4, acts.clone()));
    engine
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .unwrap();
    let mut trace = vec![sample(&mut engine)];
    for record in rest {
        match record {
            ReplayRecord::SceneLoad { path, .. } => {
                assert!(load(&mut engine, &path));
                settle(&mut engine, &mut trace);
            }
            ReplayRecord::Command {
                command: Command::SimStep(step),
                ..
            } => {
                for _ in 0..step.ticks {
                    engine.advance_live();
                    trace.push(sample(&mut engine));
                }
            }
            ReplayRecord::Command { command, .. } => {
                engine.execute(command).unwrap();
                settle(&mut engine, &mut trace);
            }
            _ => {}
        }
    }
    trace
}

#[test]
fn a_seek_from_before_a_load_reaches_the_live_hashes_past_a_capture() {
    let dir = fresh_dir("load-seek-before");
    let acts = script(&[(5, Act::Capture("a"))]);
    let (live, bytes) = record_drive(&dir, &acts, |engine, live| {
        tick(engine, live, 2);
        assert!(load(engine, "next.yaml"));
        settle(engine, live);
        tick(engine, live, 8);
    });
    let sought = seek_and_drive(&dir, &acts, &bytes);
    assert_eq!(sought, live);
}

// --- A disk slot that appears after the start ---------------------------------------------------

/// The bytes of a disk slot another session wrote.
fn another_sessions_slot(name: &str) -> Vec<u8> {
    let dir = fresh_dir(name);
    persist_a(&dir);
    std::fs::read(checkpoint_file(&dir)).unwrap()
}

fn arrive(dir: &Path, bytes: &[u8]) {
    std::fs::create_dir_all(dir.join("save")).unwrap();
    std::fs::write(checkpoint_file(dir), bytes).unwrap();
}

#[test]
fn a_disk_slot_that_appears_after_the_start_is_backed_up_before_a_persist() {
    let old = another_sessions_slot("late-source");
    let dir = fresh_dir("disk-late");
    let acts = script(&[(3, Act::Capture("b")), (5, Act::Persist("b"))]);
    let mut engine = boot(persisting(&dir, acts));
    arrive(&dir, &old);

    trace(&mut engine, 8);
    assert_eq!(
        backup_contents(&checkpoint_file(&dir)),
        std::slice::from_ref(&old)
    );
    assert_ne!(std::fs::read(checkpoint_file(&dir)).unwrap(), old);
}

#[test]
fn a_disk_slot_that_appears_after_the_start_is_backed_up_by_a_discard() {
    let old = another_sessions_slot("late-discard-source");
    let dir = fresh_dir("disk-late-discard");
    let mut engine = boot(persisting(&dir, script(&[(3, Act::DiscardDisk)])));
    arrive(&dir, &old);

    trace(&mut engine, 6);
    assert_eq!(backup_contents(&checkpoint_file(&dir)), [old]);
    assert!(!checkpoint_file(&dir).exists());
}

#[test]
fn a_disk_slot_written_after_a_discard_is_backed_up_before_a_persist() {
    let old = another_sessions_slot("late-after-discard-source");
    let dir = fresh_dir("disk-late-after-discard");
    let acts = script(&[
        (2, Act::Capture("b")),
        (3, Act::Persist("b")),
        (5, Act::DiscardDisk),
        (9, Act::Persist("b")),
    ]);
    let mut engine = boot(persisting(&dir, acts));
    trace(&mut engine, 7);
    assert!(!checkpoint_file(&dir).exists());
    arrive(&dir, &old);

    trace(&mut engine, 5);
    assert_eq!(backup_contents(&checkpoint_file(&dir)), [old]);
}

#[test]
fn a_disk_slot_that_appears_after_a_load_found_none_is_backed_up() {
    let old = another_sessions_slot("late-after-load-source");
    let dir = fresh_dir("disk-late-after-load");
    let acts = script(&[
        (2, Act::Capture("b")),
        (3, Act::Persist("b")),
        (7, Act::LoadDisk),
        (11, Act::Persist("b")),
    ]);
    let mut engine = boot(persisting(&dir, acts));
    trace(&mut engine, 5);
    std::fs::remove_file(checkpoint_file(&dir)).unwrap();
    trace(&mut engine, 4);
    arrive(&dir, &old);

    trace(&mut engine, 5);
    assert_eq!(backup_contents(&checkpoint_file(&dir)), [old]);
}

#[test]
fn a_disk_slot_that_appears_after_a_bad_one_was_moved_aside_is_backed_up() {
    let old = another_sessions_slot("late-after-reset-source");
    let dir = fresh_dir("disk-late-after-reset");
    std::fs::create_dir_all(dir.join("save")).unwrap();
    not_json(&checkpoint_file(&dir));
    let bad = std::fs::read(checkpoint_file(&dir)).unwrap();
    let acts = script(&[(3, Act::Capture("b")), (5, Act::Persist("b"))]);
    let mut engine = boot(persisting(&dir, acts));
    assert!(!checkpoint_file(&dir).exists(), "moved aside");
    arrive(&dir, &old);

    trace(&mut engine, 8);
    let mut both = [bad, old];
    both.sort();
    assert_eq!(backup_contents(&checkpoint_file(&dir)), both);
}

#[test]
fn a_disk_slot_that_appears_after_a_failed_first_persist_is_backed_up() {
    use super::player_profile::{block_temps, unblock_temps};
    let old = another_sessions_slot("late-after-failure-source");
    let dir = fresh_dir("disk-late-after-failure");
    let acts = script(&[
        (3, Act::Capture("b")),
        (5, Act::Persist("b")),
        (12, Act::Persist("b")),
    ]);
    let mut engine = boot(persisting(&dir, acts));
    block_temps(&checkpoint_file(&dir));
    trace(&mut engine, 8);
    assert!(checkpoints(&engine).disk_error().is_some());
    unblock_temps(&checkpoint_file(&dir));
    arrive(&dir, &old);

    trace(&mut engine, 8);
    assert_eq!(backup_contents(&checkpoint_file(&dir)), [old]);
}

#[test]
fn a_first_start_makes_no_backup_of_its_own_disk_slot() {
    let dir = fresh_dir("disk-late-own");
    let acts = script(&[
        (3, Act::Capture("a")),
        (5, Act::Persist("a")),
        (7, Act::Persist("a")),
        (12, Act::Capture("a")),
        (14, Act::Persist("a")),
    ]);
    let mut engine = boot(persisting(&dir, acts));
    trace(&mut engine, 10);
    engine.load_inline_scene(NEXT).unwrap();
    trace(&mut engine, 10);
    assert!(checkpoints(&engine).disk_error().is_none());
    assert!(backups(&dir).is_empty());
}

#[test]
fn two_engines_on_one_empty_folder_move_the_disk_slot_a_bounded_number_of_times() {
    let dir = fresh_dir("disk-late-two");
    let mut a = boot(persisting(&dir, script(&[])));
    let mut b = boot(persisting(&dir, script(&[])));
    // Apart by a tick, so no two captures are of the same frame.
    trace(&mut b, 1);
    let save = |engine: &mut Engine| {
        ask(engine, |c| c.capture("a"));
        persist_again(engine);
    };
    for _ in 0..3 {
        save(&mut a);
        save(&mut b);
    }
    // One for the file that arrived under `b`, then one replaced file for each.
    assert_eq!(backups(&dir).len(), 3);
    let left: Value =
        serde_json::from_slice(&std::fs::read(checkpoint_file(&dir)).unwrap()).unwrap();
    assert_eq!(
        left["frame"],
        b.frame().as_u64() - 1,
        "the last writer stands"
    );
}

/// Makes `request` of the checkpoints and ticks once, so the frame boundary drains it.
pub(super) fn ask(engine: &mut Engine, request: impl FnOnce(&mut Checkpoints)) {
    request(engine.world_mut().resource_mut::<Checkpoints>().unwrap());
    engine.advance_live();
}

fn persist_again(engine: &mut Engine) {
    ask(engine, |c| c.persist("a"));
}

#[test]
fn a_disk_slot_replaced_after_the_load_or_our_write_is_kept_once() {
    for saved_first in [false, true] {
        let dir = fresh_dir(&format!("disk-replaced-{saved_first}"));
        if !saved_first {
            persist_a(&dir);
        }
        let mut engine = boot(persisting(&dir, script(&[])));
        ask(&mut engine, |c| c.capture("a"));
        if saved_first {
            persist_again(&mut engine);
            persist_again(&mut engine);
            assert!(backups(&dir).is_empty());
        }
        keeps_one_replaced_file(&checkpoint_file(&dir), &mut || persist_again(&mut engine));
    }
}

#[test]
fn discarding_a_replaced_disk_slot_keeps_it() {
    let dir = fresh_dir("disk-replaced-discard");
    persist_a(&dir);
    let mut engine = boot(persisting(&dir, script(&[])));
    std::fs::write(checkpoint_file(&dir), b"synced in").unwrap();
    ask(&mut engine, Checkpoints::discard_disk);
    assert!(!checkpoint_file(&dir).exists());
    assert_eq!(
        backup_contents(&checkpoint_file(&dir)),
        [b"synced in".to_vec()]
    );
}

#[cfg(windows)]
#[test]
fn a_start_waits_out_a_short_lock_on_the_disk_slot() {
    use super::player_profile::{BRIEFLY, hold};
    let dir = fresh_dir("disk-held-briefly");
    persist_a(&dir);
    let holder = hold(&checkpoint_file(&dir), BRIEFLY);
    let engine = boot(persisting(&dir, script(&[])));
    holder.join().unwrap();
    assert!(checkpoints(&engine).disk().is_some(), "read at boot");
    assert!(checkpoints(&engine).disk_error().is_none());
    assert!(backups(&dir).is_empty());
}

#[test]
fn a_continue_slot_missing_a_texture_is_refused_kept_and_backed_up_first() {
    let dir = fresh_dir("disk-missing");
    std::fs::write(dir.join("hero.png"), "stands in").unwrap();
    let mut engine = persisting(&dir, script(&[])).build().expect("boots");
    engine
        .load_inline_scene(
            "format: 1\nname: hub\nseed: 5\nentities:\n  - name: hero\n    components:\n      \
             Transform: {}\n      Sprite:\n        texture: hero.png\n",
        )
        .unwrap();
    ask(&mut engine, |c| c.capture("a"));
    ask(&mut engine, |c| c.persist("a"));
    let old = std::fs::read(checkpoint_file(&dir)).unwrap();

    std::fs::remove_file(dir.join("hero.png")).unwrap();
    ask(&mut engine, |c| c.load_disk());
    assert_eq!(refused_kind(&engine), RefusalKind::MissingFiles);
    assert!(refused_reason(&engine).contains("hero.png"));
    assert_eq!(
        checkpoints(&engine).disk_refusal(),
        Some(RefusalKind::MissingFiles)
    );
    assert!(checkpoints(&engine).disk().is_some(), "still on offer");
    assert_eq!(std::fs::read(checkpoint_file(&dir)).unwrap(), old);
    assert!(backups(&dir).is_empty());

    persist_again(&mut engine);
    let kept = backups(&dir);
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_eq!(std::fs::read(dir.join("save").join(&kept[0])).unwrap(), old);
}

#[test]
fn a_continue_slot_nobody_loaded_is_backed_up_only_when_it_lacks_a_file() {
    for (label, gone, restored) in [
        ("lacks", true, false),
        ("whole", false, false),
        ("restored", true, true),
    ] {
        for discard in [false, true] {
            let label = format!("disk-unloaded-{label}-{discard}");
            let dir = fresh_dir(&label);
            std::fs::write(dir.join("hero.png"), "stands in").unwrap();
            let boot_hero = || {
                let mut engine = persisting(&dir, script(&[])).build().expect("boots");
                engine
                    .load_inline_scene(
                        "format: 1\nname: hub\nseed: 5\nentities:\n  - name: hero\n    \
                         components:\n      Transform: {}\n      Sprite:\n        \
                         texture: hero.png\n",
                    )
                    .unwrap();
                engine
            };
            let mut first = boot_hero();
            ask(&mut first, |c| c.capture("a"));
            ask(&mut first, |c| c.persist("a"));
            drop(first);
            let old = std::fs::read(checkpoint_file(&dir)).unwrap();
            if gone {
                std::fs::remove_file(dir.join("hero.png")).unwrap();
            }
            let mut engine = boot_hero();
            if restored {
                std::fs::write(dir.join("hero.png"), "stands in").unwrap();
            }
            ask(&mut engine, |c| c.capture("a"));
            if discard {
                ask(&mut engine, |c| c.discard_disk());
            } else {
                ask(&mut engine, |c| c.persist("a"));
            }
            assert!(checkpoints(&engine).disk_error().is_none(), "{label}");
            let kept = backups(&dir);
            if gone && !restored {
                assert_eq!(kept.len(), 1, "{label}: {kept:?}");
                assert_eq!(std::fs::read(dir.join("save").join(&kept[0])).unwrap(), old);
            } else {
                assert!(kept.is_empty(), "{label}: {kept:?}");
            }
        }
    }
}

#[test]
fn a_continue_slot_with_no_list_asks_only_for_required_files() {
    const SEQUENCE: &str = "format: 1\nkind: sequence\nlength_ticks: 1000\ntracks: {}\n";
    let dir = fresh_dir("disk-no-list");
    std::fs::write(dir.join("hero.png"), "stands in").unwrap();
    std::fs::write(dir.join("intro.yaml"), SEQUENCE).unwrap();
    let boot_cut = || {
        let mut engine = persisting(&dir, script(&[]))
            .sequences()
            .build()
            .expect("boots");
        engine
            .load_inline_scene(
                "format: 1\nname: hub\nseed: 5\nentities:\n  - name: hero\n    components:\n      \
                 Transform: {}\n      Sprite:\n        texture: hero.png\n      \
                 SequencePlayer:\n        sequence: intro.yaml\n",
            )
            .unwrap();
        engine
    };
    let mut first = boot_cut();
    ask(&mut first, |c| c.capture("a"));
    ask(&mut first, |c| c.persist("a"));
    drop(first);
    let text = std::fs::read_to_string(checkpoint_file(&dir)).unwrap();
    let held = r#""missing_files":[],"#;
    assert!(text.contains(held), "{text}");
    // An older build's form: no `head_hash` either.
    let mut old = text.replacen(held, "", 1);
    let start = old.find(r#""head_hash":""#).expect("a head hash");
    let end = start + old[start..].find(r#"","#).unwrap() + 2;
    old.replace_range(start..end, "");
    std::fs::write(checkpoint_file(&dir), &old).unwrap();

    std::fs::remove_file(dir.join("hero.png")).unwrap();
    let mut engine = boot_cut();
    ask(&mut engine, |c| c.load_disk());
    assert!(matches!(
        checkpoints(&engine).last_restore(),
        Some(RestoreOutcome::Restored { .. })
    ));

    let mut engine = boot_cut();
    std::fs::remove_file(dir.join("intro.yaml")).unwrap();
    ask(&mut engine, |c| c.load_disk());
    assert_eq!(refused_kind(&engine), RefusalKind::MissingFiles);
    assert_eq!(std::fs::read_to_string(checkpoint_file(&dir)).unwrap(), old);
    assert!(backups(&dir).is_empty());
}

/// [`record_drive`] for a session whose level was loaded from the file `path` before arming.
fn record_loaded(
    dir: &Path,
    path: &str,
    acts: &Script,
    drive: impl FnOnce(&mut Engine, &mut Trace),
) -> (Trace, Vec<u8>) {
    let sink = SharedSink::default();
    let mut engine = boot(game(dir, 4, acts.clone()));
    assert!(load(&mut engine, path), "{path}");
    engine.set_recording(sink.clone()).unwrap();
    let mut live = vec![sample(&mut engine)];
    drive(&mut engine, &mut live);
    engine.stop_recording().unwrap();
    let bytes = sink.0.lock().unwrap().clone();
    (live, bytes)
}

fn scene_path_entry(bytes: &[u8]) -> Option<String> {
    let reader = ReplayReader::new(bytes).unwrap();
    reader.header().save_docs.get("scene-path").cloned()
}

fn wire_capture_mid_run(engine: &mut Engine, live: &mut Trace) {
    tick(engine, live, 3);
    capture_over_the_wire(engine);
    settle(engine, live);
    tick(engine, live, 5);
}

#[test]
fn a_capture_in_a_level_loaded_before_arming_replays_to_the_live_hashes() {
    let dir = fresh_dir("armed-loaded");
    let by_game = script(&[(5, Act::Capture("a"))]);
    let (live, bytes) = record_loaded(&dir, "next.yaml", &by_game, |engine, live| {
        tick(engine, live, 10);
    });
    assert_replays(&dir, &by_game, &live, &bytes);

    let none = script(&[]);
    let (live, bytes) = record_loaded(&dir, "next.yaml", &none, wire_capture_mid_run);
    assert_replays(&dir, &none, &live, &bytes);
}

#[test]
fn a_restore_and_a_restart_in_a_level_loaded_before_arming_replay() {
    let dir = fresh_dir("armed-restart");
    let acts = script(&[
        (5, Act::Capture("a")),
        (9, Act::Restore("a")),
        (14, Act::Restart),
        (18, Act::Capture("b")),
    ]);
    let (live, bytes) = record_loaded(&dir, "next.yaml", &acts, |engine, live| {
        tick(engine, live, 24);
    });
    assert_replays(&dir, &acts, &live, &bytes);
}

#[test]
fn a_level_path_is_carried_as_the_session_spells_it_with_forward_slashes() {
    let dir = fresh_dir("armed-spelling");
    std::fs::create_dir(dir.join("levels")).unwrap();
    std::fs::write(dir.join("levels/b.yaml"), NEXT).unwrap();
    let acts = script(&[(5, Act::Capture("a"))]);
    for (given, carried) in [
        ("next.yaml", "next.yaml"),
        ("levels\\b.yaml", "levels/b.yaml"),
    ] {
        // A host where `\` does not separate folders refuses the last one.
        if !load(&mut boot(game(&dir, 4, acts.clone())), given) {
            assert!(given.contains('\\'), "{given}");
            continue;
        }
        let (live, bytes) = record_loaded(&dir, given, &acts, |engine, live| {
            tick(engine, live, 10);
        });
        assert_eq!(
            scene_path_entry(&bytes).as_deref(),
            Some(carried),
            "{given}"
        );
        assert_replays(&dir, &acts, &live, &bytes);
    }
}

#[test]
fn a_carried_level_path_is_never_opened() {
    let dir = fresh_dir("armed-unread");
    let acts = script(&[(5, Act::Capture("a")), (9, Act::Restart)]);
    let (live, bytes) = record_loaded(&dir, "next.yaml", &acts, |engine, live| {
        tick(engine, live, 14);
    });
    std::fs::remove_file(dir.join("next.yaml")).unwrap();
    assert_replays(&dir, &acts, &live, &bytes);
}

#[test]
fn an_inline_scene_carries_no_level_path() {
    let dir = fresh_dir("armed-inline");
    let (_, bytes) = record_drive(&dir, &script(&[]), |engine, live| tick(engine, live, 2));
    let reader = ReplayReader::new(&bytes).unwrap();
    assert!(reader.header().save_docs.is_empty());
}

/// The keyframe a recording writes as it arms, in the level loaded from `next.yaml`.
fn arm_keyframe(dir: &Path) -> Value {
    let none = script(&[]);
    let (_, bytes) = record_loaded(dir, "next.yaml", &none, |engine, live| {
        tick(engine, live, 2);
    });
    let reader = ReplayReader::new(&bytes).unwrap();
    let seek = reader.seek(FrameIndex::ZERO).unwrap();
    seek.keyframe.expect("the arm keyframe").1
}

#[test]
fn a_capture_after_restoring_a_keyframe_hashes_as_in_the_run_it_came_from() {
    let dir = fresh_dir("keyframe-path");
    let captured = |engine: &mut Engine| {
        capture_over_the_wire(engine);
        full_hash(engine)
    };
    let mut live = boot(game(&dir, 4, script(&[])));
    assert!(load(&mut live, "next.yaml"));
    let expected = captured(&mut live);

    let mut restored = boot(game(&dir, 4, script(&[])));
    restored
        .execute(Command::EngineRestore(EngineRestoreParams {
            snapshot: arm_keyframe(&dir),
        }))
        .unwrap();
    assert_eq!(captured(&mut restored), expected);
}

#[test]
fn only_a_keyframe_carries_the_level_path() {
    let dir = fresh_dir("keyframe-only");
    assert_eq!(arm_keyframe(&dir)["scene_path"], "next.yaml");
    let mut engine = boot(game(&dir, 4, script(&[])));
    assert!(load(&mut engine, "next.yaml"));
    capture_over_the_wire(&mut engine);
    let ResponseBody::Snapshot { snapshot } = engine.execute(Command::EngineSnapshot).unwrap().body
    else {
        panic!("a snapshot");
    };
    assert!(snapshot.get("scene_path").is_none());
    let slot = &snapshot["checkpoints"]["slots"][0]["slot"];
    assert!(slot.get("entities").is_some() && slot.get("scene_path").is_none());
}

/// Content broken after the boot: a collider's mesh, and a document the save does not name.
pub(super) const BROKEN_CONTENT: [(&str, &str, &str); 2] = [
    (FLOOR, BROKEN_MESH, MESH_SAYS),
    (INTRO, BROKEN_SEQUENCE, SEQUENCE_SAYS),
];

/// A persisting boot of a world that stands on [`FLOOR`], with sequences registered.
pub(super) fn floor_game(dir: &Path) -> Engine {
    write_needed(dir, FLOOR);
    write_needed(dir, INTRO);
    let mut engine = persisting(dir, script(&[]))
        .sequences()
        .build()
        .expect("boots");
    engine
        .load_inline_scene(&format!(
            "format: 1\nname: hub\nseed: 5\nphysics:\n  space: free\nentities:\n{MESH_FLOOR}"
        ))
        .unwrap();
    engine
}

#[test]
fn a_continue_slot_beside_broken_content_is_refused_and_kept_until_it_is_repaired() {
    for (file, broken, says) in BROKEN_CONTENT {
        let dir = fresh_dir(&format!("disk-broken-{}", broken.len()));
        let mut engine = floor_game(&dir);
        ask(&mut engine, |c| c.capture("a"));
        ask(&mut engine, |c| c.persist("a"));
        let old = std::fs::read(checkpoint_file(&dir)).unwrap();

        std::fs::write(dir.join(file), broken).unwrap();
        ask(&mut engine, |c| c.load_disk());
        assert_eq!(refused_kind(&engine), RefusalKind::MissingFiles);
        let reason = refused_reason(&engine);
        assert!(reason.contains(file) && reason.contains(says), "{reason}");
        assert!(checkpoints(&engine).disk().is_some(), "still on offer");
        assert_eq!(std::fs::read(checkpoint_file(&dir)).unwrap(), old);
        assert!(backups(&dir).is_empty());

        write_needed(&dir, file);
        ask(&mut engine, |c| c.load_disk());
        assert!(matches!(
            checkpoints(&engine).last_restore(),
            Some(RestoreOutcome::Restored { .. })
        ));

        std::fs::write(dir.join(file), broken).unwrap();
        ask(&mut engine, |c| c.load_disk());
        persist_again(&mut engine);
        let kept = backups(&dir);
        assert_eq!(kept.len(), 1, "{kept:?}");
        assert_eq!(std::fs::read(dir.join("save").join(&kept[0])).unwrap(), old);
    }
}

/// The floor breaks before the first write over a file nobody tried to load, after it, or never.
/// Only the first keeps a copy, and the write after it keeps nothing more.
#[test]
fn a_write_over_an_unloaded_continue_slot_beside_a_broken_mesh_backs_it_up_once() {
    for breaks in [Some(0), Some(1), None] {
        let dir = fresh_dir(&format!("disk-unloaded-mesh-{breaks:?}"));
        let mut first = floor_game(&dir);
        ask(&mut first, |c| c.capture("a"));
        ask(&mut first, |c| c.persist("a"));
        drop(first);
        let old = std::fs::read(checkpoint_file(&dir)).unwrap();

        let mut engine = floor_game(&dir);
        for write_number in 0..2 {
            if breaks == Some(write_number) {
                std::fs::write(dir.join(FLOOR), BROKEN_MESH).unwrap();
            }
            ask(&mut engine, |c| c.capture("a"));
            persist_again(&mut engine);
        }
        assert!(checkpoints(&engine).disk_error().is_none());
        let kept = backups(&dir);
        if breaks == Some(0) {
            assert_eq!(kept.len(), 1, "{kept:?}");
            assert_eq!(std::fs::read(dir.join("save").join(&kept[0])).unwrap(), old);
        } else {
            assert!(kept.is_empty(), "{breaks:?}: {kept:?}");
        }
    }
}

#[test]
fn a_write_over_an_unloaded_named_file_beside_a_broken_mesh_backs_it_up_once() {
    for breaks in [Some(0), Some(1), None] {
        let dir = fresh_dir(&format!("named-unloaded-mesh-{breaks:?}"));
        let file = dir.join("save/checkpoints/one.json");
        let mut first = floor_game(&dir);
        ask(&mut first, |c| c.persist_file("one", "one"));
        drop(first);
        let old = std::fs::read(&file).unwrap();

        let mut engine = floor_game(&dir);
        for write_number in 0..2 {
            if breaks == Some(write_number) {
                std::fs::write(dir.join(FLOOR), BROKEN_MESH).unwrap();
            }
            engine.advance_live();
            ask(&mut engine, |c| c.persist_file("one", "one"));
        }
        assert!(checkpoints(&engine).disk_error().is_none());
        let kept: Vec<_> = std::fs::read_dir(dir.join("save/checkpoints"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.to_string_lossy().contains("one.json.bak."))
            .map(|path| std::fs::read(path).unwrap())
            .collect();
        if breaks == Some(0) {
            assert_eq!(kept, [old], "one copy");
        } else {
            assert!(kept.is_empty(), "{breaks:?}");
        }
    }
}

/// A guard: restoring from memory reads no content.
#[test]
fn a_held_slot_restores_beside_a_broken_mesh() {
    let dir = fresh_dir("disk-broken-held");
    let mut engine = floor_game(&dir);
    ask(&mut engine, |c| c.capture("held"));
    std::fs::write(dir.join(FLOOR), BROKEN_MESH).unwrap();
    ask(&mut engine, |c| c.restore("held"));
    assert!(matches!(
        checkpoints(&engine).last_restore(),
        Some(RestoreOutcome::Restored { .. })
    ));
}

#[test]
fn a_good_load_from_disk_reads_the_documents_once() {
    let dir = fresh_dir("disk-walks");
    let walks = Arc::new(AtomicUsize::new(0));
    let mut engine = boot(counting_walks(
        persisting(&dir, script(&[])).sequences(),
        &walks,
    ));
    ask(&mut engine, |c| c.capture("a"));
    ask(&mut engine, |c| c.persist("a"));
    ask(&mut engine, |c| c.persist_file("one", "one"));
    for load in [Checkpoints::load_disk as fn(&mut Checkpoints), |c| {
        c.load_file("one")
    }] {
        let before = walks.load(Ordering::SeqCst);
        ask(&mut engine, load);
        assert!(matches!(
            checkpoints(&engine).last_restore(),
            Some(RestoreOutcome::Restored { .. })
        ));
        assert_eq!(walks.load(Ordering::SeqCst) - before, 1);
    }
}

/// A load from disk that a broken document stops says so alone; a damaged save and a restore from
/// memory report the failed restore as before.
#[test]
fn only_a_load_from_disk_blames_the_content() {
    let dir = fresh_dir("disk-blame");
    let mut engine = floor_game(&dir);
    ask(&mut engine, |c| c.capture("a"));
    ask(&mut engine, |c| c.persist("a"));
    std::fs::write(dir.join(INTRO), BROKEN_SEQUENCE).unwrap();
    ask(&mut engine, |c| c.load_disk());
    assert_eq!(refused_kind(&engine), RefusalKind::MissingFiles);
    assert_eq!(reported(&engine, code::CHECKPOINT_RESTORE_FAILED), 0);
    assert_eq!(
        checkpoints(&engine).disk_error().map(|d| d.code),
        Some(code::CHECKPOINT_DISK_LOAD_REFUSED)
    );

    let dir = fresh_dir("memory-blame");
    let mut engine = floor_game(&dir);
    ask(&mut engine, |c| c.capture("a"));
    std::fs::write(dir.join(INTRO), BROKEN_SEQUENCE).unwrap();
    ask(&mut engine, |c| c.restore("a"));
    assert_eq!(refused_kind(&engine), RefusalKind::Other);
    assert_eq!(reported(&engine, code::CHECKPOINT_RESTORE_FAILED), 1);

    let dir = fresh_dir("damaged-blame");
    let mut engine = floor_game(&dir);
    ask(&mut engine, |c| c.capture("a"));
    ask(&mut engine, |c| c.persist("a"));
    edit_slot(&checkpoint_file(&dir), |slot| slot["format"] = json!(99));
    ask(&mut engine, |c| c.load_disk());
    assert_eq!(refused_kind(&engine), RefusalKind::Unreadable);
    assert_eq!(reported(&engine, code::CHECKPOINT_RESTORE_FAILED), 1);
    assert_eq!(
        checkpoints(&engine).disk_error().map(|d| d.code),
        Some(code::CHECKPOINT_DISK_LOAD_REFUSED)
    );
}

// --- A same-build restore that would lose a key --------------------------------------------------

fn saved_rack() -> LosingRack {
    LosingRack {
        weapons: vec![held("bow", Some(1)), held("axe", None)],
    }
}

fn set_rack(engine: &mut Engine, weapons: &[Held]) {
    let ids: Vec<_> = engine.world().entities().collect();
    for id in ids {
        if let Ok(Some(rack)) = engine.world_mut().get_mut::<LosingRack>(id) {
            rack.weapons = weapons.to_vec();
        }
    }
}

/// A slot captured in this session is copied typed and runs no loader; one that came with a restored
/// snapshot is a document, read again by `restore`.
#[test]
fn a_held_slot_whose_longer_list_lost_a_level_is_refused_and_stays_held() {
    let dir = fresh_dir("held-lost-level");
    let mut source = boot_rack(
        game(&dir, 4, script(&[(2, Act::Capture("a"))])),
        saved_rack(),
    );
    trace(&mut source, 4);
    let snapshot = snapshot_of(&mut source);
    let mut engine = boot_rack(
        game(&dir, 4, script(&[(8, Act::Restore("a"))])),
        saved_rack(),
    );
    engine
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .unwrap();
    let sentinel = [held("spear", Some(3))];
    set_rack(&mut engine, &sentinel);
    trace(&mut engine, 6);

    assert_eq!(refused_kind(&engine), RefusalKind::Other);
    let reason = refused_reason(&engine);
    assert!(reason.contains("weapons[].level"), "{reason}");
    assert_eq!(reported(&engine, code::CHECKPOINT_RESTORE_FAILED), 1);
    assert_eq!(rack::<LosingRack>(&engine).weapons, sentinel);
    let slots = checkpoints(&engine).slots();
    assert_eq!(slots.len(), 1);
    assert_eq!(slots[0].name, "a");
}

#[test]
fn a_disk_slot_whose_longer_list_lost_a_level_is_refused_and_backed_up() {
    let dir = fresh_dir("disk-lost-level");
    let acts = script(&[(2, Act::Capture("a")), (4, Act::Persist("a"))]);
    trace(&mut boot_rack(persisting(&dir, acts), saved_rack()), 6);
    let file = checkpoint_file(&dir);
    let written = std::fs::read(&file).unwrap();

    let sentinel = [held("spear", Some(3))];
    let mut engine = boot_rack(persisting(&dir, script(&[])), saved_rack());
    set_rack(&mut engine, &sentinel);
    ask(&mut engine, |c| c.load_disk());

    assert_eq!(refused_kind(&engine), RefusalKind::Unreadable);
    let reason = refused_reason(&engine);
    assert!(reason.contains("weapons[].level"), "{reason}");
    assert_eq!(rack::<LosingRack>(&engine).weapons, sentinel);
    assert!(checkpoints(&engine).slots().is_empty());
    assert!(checkpoints(&engine).disk().is_none());
    assert!(!file.exists());
    assert_eq!(backup_contents(&file), [written]);
}
