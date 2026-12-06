//! A checkpoint restore keeps the departing `Nav` while the statics (shape, pose and layers), layer
//! table and nav config it was sampled under are unchanged, and falls back to a fresh one otherwise.
//! Every carried continuation equals the real fresh path's: the same restore with a static far off
//! the grid added to the departing world, so the statics differ and the fresh `Nav` inherits the
//! departed grids.

use std::path::{Path, PathBuf};

use ludion_engine::{
    CheckpointConfig, Checkpoints, Engine, EngineBuilder, Nav, NavConfig, RestoreOutcome,
    SceneSwitch, Transform, nav_update,
};
use ludion_nav::{NEIGHBORS, NavGrid, NodeId};
use ludion_spatial::Collider;

use crate::nav::{
    Block, add_wall, assert_same, block, built, config, crowd, grid, mover, nav, ramp_room, scene,
    seq, steering_builder, trace, wall,
};

fn builder() -> EngineBuilder {
    steering_builder()
        .nav(config())
        .checkpoints(CheckpointConfig::default())
        .system("mover", mover)
}

fn engine_with(scene: &str) -> Engine {
    let mut engine = builder().build().expect("boots");
    engine.load_inline_scene(scene).unwrap();
    engine
}

fn crowd_engine() -> Engine {
    engine_with(&crowd(&ramp_room()))
}

fn checkpoints(engine: &mut Engine) -> &mut Checkpoints {
    engine
        .world_mut()
        .resource_mut::<Checkpoints>()
        .expect("checkpoints are enabled")
}

fn restored_frame(engine: &mut Engine) -> Option<u64> {
    match checkpoints(engine).last_restore() {
        Some(RestoreOutcome::Restored { name, frame }) if name == "cp" => Some(frame.as_u64()),
        _ => None,
    }
}

/// Restores slot `cp` and ticks once to apply it; asserts the outcome is a new restore.
fn restore(engine: &mut Engine) {
    let previous = restored_frame(engine);
    checkpoints(engine).restore("cp");
    engine.advance_live();
    let now = restored_frame(engine).expect("the checkpoint restore ran");
    assert!(
        previous.is_none_or(|previous| now > previous),
        "the restore outcome is a new one"
    );
}

fn capture(engine: &mut Engine) {
    checkpoints(engine).capture("cp");
    engine.advance_live();
}

fn full_rebuild(engine: &mut Engine) {
    engine
        .world_mut()
        .resource_mut::<Nav>()
        .unwrap()
        .request_full_rebuild();
}

/// A static far outside the nav grid: it changes the departing world's statics, not its grid.
fn far_wall(engine: &mut Engine) {
    add_wall(engine, [-1000.0, 1.5, -1000.0]);
}

/// Runs one scenario twice, once carried and once with a forced fresh `Nav` (which still inherits
/// the departed grids), and asserts the carry keeps the nav, the fresh path does not, and every
/// continuation matches: the two paths' and the uninterrupted run's. Each run: build, `warm` ticks,
/// a full rebuild (so the nav has sampled at least twice), `at_capture`, capture, `ticks` ticks,
/// `between`, one more tick (with the far wall in the fresh run), restore, `ticks` ticks.
/// Returns the carried run's engine.
pub(crate) fn assert_carry_matches_fresh(
    build: impl Fn() -> Engine,
    warm: usize,
    ticks: usize,
    at_capture: impl Fn(&mut Engine),
    between: impl Fn(&mut Engine),
) -> Engine {
    let run = |fresh: bool| {
        let mut engine = build();
        trace(&mut engine, warm);
        full_rebuild(&mut engine);
        trace(&mut engine, 1);
        assert!(nav(&engine).rebuilds() >= 2, "the nav has sampled twice");
        at_capture(&mut engine);
        capture(&mut engine);
        let uninterrupted = trace(&mut engine, ticks);
        between(&mut engine);
        if fresh {
            far_wall(&mut engine);
        }
        trace(&mut engine, 1);
        let rebuilds = nav(&engine).rebuilds();
        restore(&mut engine);
        if fresh {
            assert!(nav(&engine).rebuilds() <= 1, "the fresh run re-sampled");
        } else {
            assert_eq!(nav(&engine).rebuilds(), rebuilds, "the nav was carried");
        }
        let after = trace(&mut engine, ticks);
        (engine, uninterrupted, after)
    };
    let (engine, uninterrupted, carried) = run(false);
    let (_, uninterrupted_fresh, fresh) = run(true);
    assert_eq!(
        uninterrupted, uninterrupted_fresh,
        "the runs agree up to the restore"
    );
    if let Some(tick) = carried.iter().zip(&fresh).position(|(a, b)| a != b) {
        panic!("carried and fresh continuations first differ at tick {tick}");
    }
    if let Some(tick) = carried.iter().zip(&uninterrupted).position(|(a, b)| a != b) {
        panic!("the carried continuation first leaves the uninterrupted run at tick {tick}");
    }
    engine
}

#[test]
fn a_checkpoint_restore_keeps_an_unchanged_nav() {
    let mut engine = crowd_engine();
    trace(&mut engine, 10);
    full_rebuild(&mut engine);
    trace(&mut engine, 2);
    let rebuilds = nav(&engine).rebuilds();
    assert_eq!(rebuilds, 2, "a fresh nav has sampled once");
    let before = grid(&engine).clone();

    capture(&mut engine);
    let after_capture = trace(&mut engine, 8);
    restore(&mut engine);
    assert_eq!(nav(&engine).rebuilds(), rebuilds, "the nav was carried");
    let after_restore = trace(&mut engine, 8);
    assert_eq!(nav(&engine).rebuilds(), rebuilds, "no re-sample after it");
    assert_same(grid(&engine), &before);
    assert_eq!(after_restore, after_capture);
}

#[test]
fn a_carried_nav_steers_as_a_fresh_one() {
    assert_carry_matches_fresh(crowd_engine, 10, 140, |_| {}, |_| {});
}

/// The movable static used by the change tests: the second collider by id, a ramp-room block.
fn a_block(engine: &mut Engine) -> ludion_core::ids::EntityId {
    let mut ids: Vec<_> = engine
        .world_mut()
        .query_ids::<(&Collider,)>()
        .map(|(id, _)| id)
        .collect();
    ids.sort();
    ids[1]
}

fn shift_block(engine: &mut Engine, dz: f32) {
    let id = a_block(engine);
    engine
        .world_mut()
        .get_mut::<Transform>(id)
        .unwrap()
        .unwrap()
        .translation[2] += dz;
}

#[test]
fn a_static_moved_and_moved_back_carries() {
    let engine = assert_carry_matches_fresh(
        crowd_engine,
        10,
        60,
        |_| {},
        |engine| {
            shift_block(engine, 3.0);
            trace(engine, 2);
            shift_block(engine, -3.0);
            trace(engine, 2);
        },
    );
    assert_same(grid(&engine), &built(config(), &ramp_room()));
}

#[test]
fn a_checkpoint_restore_rebuilds_nav_after_a_static_appeared() {
    let mut engine = engine_with(&scene(&ramp_room()));
    trace(&mut engine, 4);
    capture(&mut engine);
    let after_capture = trace(&mut engine, 4);
    add_wall(&mut engine, [10.5, 1.5, 12.0]);
    trace(&mut engine, 2);
    let mut walled = ramp_room();
    walled.push(wall([10.5, 1.5, 12.0]));
    assert_same(grid(&engine), &built(config(), &walled));
    restore(&mut engine);
    let after_restore = trace(&mut engine, 4);
    assert_same(grid(&engine), &built(config(), &ramp_room()));
    assert_eq!(
        after_restore, after_capture,
        "the continuation is unchanged"
    );
}

#[test]
fn a_checkpoint_restore_rebuilds_nav_after_a_static_moved() {
    let mut engine = engine_with(&scene(&ramp_room()));
    trace(&mut engine, 4);
    capture(&mut engine);
    shift_block(&mut engine, 3.0);
    trace(&mut engine, 2);
    let moved = grid(&engine).clone();
    restore(&mut engine);
    trace(&mut engine, 1);
    assert_same(grid(&engine), &built(config(), &ramp_room()));
    assert!(
        differs(&moved, grid(&engine)),
        "the moved block changed the grid"
    );
}

#[test]
fn a_checkpoint_restore_drops_a_runtime_config_change() {
    let mut engine = crowd_engine();
    trace(&mut engine, 4);
    capture(&mut engine);
    let other = NavConfig {
        flow_radius: config().flow_radius + 4.0,
        ..config()
    };
    engine
        .world_mut()
        .resource_mut::<Nav>()
        .unwrap()
        .set_config(other)
        .unwrap();
    trace(&mut engine, 2);
    restore(&mut engine);
    assert_eq!(nav(&engine).config(), &config());
}

#[test]
fn a_scene_load_still_starts_a_nav_with_no_grid() {
    let mut engine = crowd_engine();
    trace(&mut engine, 4);
    assert!(nav(&engine).grid().is_some());
    engine.load_inline_scene(&crowd(&ramp_room())).unwrap();
    assert!(nav(&engine).grid().is_none(), "a load starts fresh");
}

// --- The shape edit the fingerprint could not see -------------------------------------------------

fn differs(a: &NavGrid, b: &NavGrid) -> bool {
    a.node_count() != b.node_count()
        || (0..a.node_count() as u32).map(NodeId).any(|n| {
            a.node_pos(n) != b.node_pos(n)
                || (0..NEIGHBORS.len()).any(|d| a.link(n, d) != b.link(n, d))
        })
}

/// A 3 m pillar on the low floor: a box, or a cylinder of the same bounds, pose and place in the
/// entity order — the same collider handle either way.
const PILLAR: [f32; 3] = [5.0, 1.5, 5.0];

fn box_blocks() -> Vec<Block> {
    let mut blocks = ramp_room();
    blocks.push(block(PILLAR, [1.5; 3]));
    blocks
}

fn cylinder_entity() -> String {
    let mut out =
        "  - name: b3\n    components:\n      Transform:\n        translation:\n".to_string();
    out += &seq(PILLAR, 10);
    out += "      Collider:\n        shape:\n          cylinder:\n            half_height: 1.5\n            radius: 1.5\n        body: static\n";
    out
}

/// The crowd scene with the pillar a box (`cylinder == false`) or a cylinder; `extra` entities follow.
fn pillar_crowd(cylinder: bool, extra: &str) -> String {
    let base = scene(&ramp_room());
    let crowd = crowd(&ramp_room());
    let agents = crowd
        .strip_prefix(&base)
        .expect("the crowd extends the scene");
    let pillar = if cylinder {
        cylinder_entity()
    } else {
        scene(&box_blocks())
            .strip_prefix(&base)
            .unwrap()
            .to_string()
    };
    format!("{base}{pillar}{agents}{extra}")
}

fn cylinder_grid() -> NavGrid {
    let mut engine = Engine::builder()
        .nav(config())
        .system("nav_update", nav_update)
        .build()
        .unwrap();
    engine
        .load_inline_scene(&(scene(&ramp_room()) + &cylinder_entity()))
        .unwrap();
    trace(&mut engine, 2);
    grid(&engine).clone()
}

/// Both the disk and the switch repro need the shapes to sample differently, or they prove nothing.
fn assert_the_shapes_sample_differently() {
    assert!(
        differs(&built(config(), &box_blocks()), &cylinder_grid()),
        "a box and a cylinder pillar must give different grids"
    );
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "ludion-nav-checkpoint-{}-{name}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn persisting(dir: &Path, scene: &str) -> Engine {
    let mut engine = builder()
        .project_root(dir)
        .persist_profile()
        .build()
        .expect("boots");
    engine.load_inline_scene(scene).unwrap();
    engine
}

/// Boots on `scene`, captures `cp`, persists it and drops the engine.
fn persist_cp(dir: &Path, scene: &str) {
    let mut engine = persisting(dir, scene);
    trace(&mut engine, 10);
    capture(&mut engine);
    checkpoints(&mut engine).persist("cp");
    trace(&mut engine, 3);
    assert!(dir.join("save/checkpoint.json").exists());
}

fn load_disk(engine: &mut Engine) {
    checkpoints(engine).load_disk();
    engine.advance_live();
}

#[test]
fn a_disk_slot_of_an_unchanged_scene_carries() {
    let dir = scratch("disk-carry");
    let scene = crowd(&ramp_room());
    persist_cp(&dir, &scene);

    // `fresh` adds the far wall, so the same load takes the real fresh path; both tick alike.
    let run = |fresh: bool| {
        let mut engine = persisting(&dir, &scene);
        trace(&mut engine, 10);
        full_rebuild(&mut engine);
        trace(&mut engine, 1);
        if fresh {
            far_wall(&mut engine);
        }
        trace(&mut engine, 1);
        let rebuilds = nav(&engine).rebuilds();
        load_disk(&mut engine);
        if fresh {
            assert!(nav(&engine).rebuilds() <= 1, "the fresh load re-sampled");
        } else {
            assert_eq!(nav(&engine).rebuilds(), rebuilds, "the disk slot carried");
        }
        trace(&mut engine, 60)
    };
    let carried = run(false);
    let fresh = run(true);
    if let Some(tick) = carried.iter().zip(&fresh).position(|(a, b)| a != b) {
        panic!("carried and fresh disk loads first differ at tick {tick}");
    }
}

#[test]
fn a_disk_slot_with_an_edited_shape_rebuilds_the_nav() {
    assert_the_shapes_sample_differently();
    let dir = scratch("disk-shape");
    persist_cp(&dir, &pillar_crowd(false, ""));

    let mut engine = persisting(&dir, &pillar_crowd(true, ""));
    trace(&mut engine, 4);
    full_rebuild(&mut engine);
    trace(&mut engine, 1);
    assert!(nav(&engine).rebuilds() >= 2, "a carry would keep the count");
    load_disk(&mut engine);
    assert!(nav(&engine).rebuilds() <= 1, "the nav was not carried");
    trace(&mut engine, 2);
    assert_same(grid(&engine), &built(config(), &box_blocks()));
}

/// `persisting`, with the game-registered `carry_resource::<Nav>()` a recommended setup adds.
fn persisting_with_carrier(dir: &Path, scene: &str) -> Engine {
    let mut engine = builder()
        .carry_resource::<Nav>()
        .project_root(dir)
        .persist_profile()
        .build()
        .expect("boots");
    engine.load_inline_scene(scene).unwrap();
    engine
}

#[test]
fn a_nav_carrier_does_not_bypass_the_gate_on_an_edited_disk_slot() {
    assert_the_shapes_sample_differently();
    let dir = scratch("carrier-shape");
    persist_cp(&dir, &pillar_crowd(false, ""));

    let mut engine = persisting_with_carrier(&dir, &pillar_crowd(true, ""));
    trace(&mut engine, 4);
    full_rebuild(&mut engine);
    trace(&mut engine, 1);
    assert!(nav(&engine).rebuilds() >= 2, "a carry would keep the count");
    load_disk(&mut engine);
    assert!(nav(&engine).rebuilds() <= 1, "the nav was not carried");
    trace(&mut engine, 2);
    assert_same(grid(&engine), &built(config(), &box_blocks()));
}

#[test]
fn a_nav_carrier_still_carries_an_unchanged_scene() {
    let dir = scratch("carrier-carry");
    let scene = crowd(&ramp_room());
    persist_cp(&dir, &scene);

    let mut engine = persisting_with_carrier(&dir, &scene);
    trace(&mut engine, 10);
    full_rebuild(&mut engine);
    trace(&mut engine, 2);
    let rebuilds = nav(&engine).rebuilds();
    load_disk(&mut engine);
    assert_eq!(nav(&engine).rebuilds(), rebuilds, "the disk slot carried");
}

#[test]
fn an_in_memory_slot_restored_after_a_switch_to_an_edited_scene_rebuilds_the_nav() {
    assert_the_shapes_sample_differently();
    let dir = scratch("switch-shape");
    // The entry marker a switch needs, after the entities the shape test compares.
    let gate = "  - name: gate\n    components:\n      Transform:\n        translation:\n          - 4.0\n          - 0.0\n          - 0.0\n";
    std::fs::write(dir.join("next.yaml"), pillar_crowd(true, gate)).unwrap();

    let mut engine = builder().project_root(&dir).build().expect("boots");
    engine.load_inline_scene(&pillar_crowd(false, "")).unwrap();
    trace(&mut engine, 6);
    capture(&mut engine);
    trace(&mut engine, 2);

    engine
        .world_mut()
        .resource_mut::<SceneSwitch>()
        .unwrap()
        .request("next.yaml".to_string(), "gate".to_string(), Vec::new());
    trace(&mut engine, 4);
    full_rebuild(&mut engine);
    trace(&mut engine, 1);
    assert!(nav(&engine).rebuilds() >= 2, "a carry would keep the count");
    assert!(differs(grid(&engine), &built(config(), &box_blocks())));

    restore(&mut engine);
    assert!(nav(&engine).rebuilds() <= 1, "the nav was not carried");
    trace(&mut engine, 2);
    assert_same(grid(&engine), &built(config(), &box_blocks()));
}
