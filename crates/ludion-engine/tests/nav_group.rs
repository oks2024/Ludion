//! `nav_group_step` plans one coarse route per `NavGroup` unit and walks it window by window with a
//! virtual anchor: around a wall, across the other bridge when one is blocked, onto a rebuilt map,
//! not at all to an unreachable goal (`L4402`). Traces match across thread counts and a mid-route
//! snapshot/restore; a world without `NavGroup` builds no coarse layer. At a chokepoint, units of
//! one side take turns by direction, train the same way, narrow to a block and reform after.
//!
//! Units are spawned in code on a 64 x 64 m floor in 16-cell sectors, windows two sectors wide; the
//! schedule is `spatial3d_rebuild` → `nav_update` → `nav_group_step` → `formation_step` →
//! `nav_steer` → the nav tests' `mover`.

use ludion_ai::{Group, GroupMember};
use ludion_core::codes::code;
use ludion_core::ids::EntityId;
use ludion_core::par;
use ludion_ecs::World;
use ludion_engine::components::{
    FormationCustom, FormationLayout, GroupRouteStatus, NavBlocker, NavBlockerShape, NavGroup,
    NavGroupRoute,
};
use ludion_engine::{
    CheckpointConfig, Engine, Nav, NavAgent, NavConfig, Transform, TransformHierarchy, formation,
    formation_slot_world, formation_step, nav_group_step, nav_steer, nav_update,
};
use ludion_nav::SectorGraph;
use ludion_protocol::Command;
use ludion_protocol::command::EngineRestoreParams;
use ludion_spatial::{Body, Collider, Shape, spatial3d};

use crate::formation::{formation_of, reported};
use crate::nav::{Block, block, mover, scene, snapshot_of, trace};

const SECTOR_CELLS: u32 = 16;

/// Fast enough that a cross-map route takes a few hundred ticks.
const SPEED: f32 = 20.0;

fn floor() -> Block {
    block([32.0, -0.5, 32.0], [32.0, 0.5, 32.0])
}

/// A 2 m tall wall over `x0..x1`, `z0..z1`.
fn wall(x0: f32, z0: f32, x1: f32, z1: f32) -> Block {
    block(
        [0.5 * (x0 + x1), 1.0, 0.5 * (z0 + z1)],
        [0.5 * (x1 - x0), 1.0, 0.5 * (z1 - z0)],
    )
}

pub(crate) fn config() -> NavConfig {
    NavConfig {
        y_min: -2.0,
        y_max: 8.0,
        sector_cells: SECTOR_CELLS,
        group_window_sectors: 2,
        ..NavConfig::default()
    }
}

fn builder() -> ludion_engine::EngineBuilder {
    builder_with(config())
}

fn builder_with(nav: NavConfig) -> ludion_engine::EngineBuilder {
    Engine::builder()
        .components(formation::register)
        .nav(nav)
        .checkpoints(CheckpointConfig::default())
        .system(
            "spatial3d_rebuild",
            spatial3d::rebuild::<Transform, TransformHierarchy>,
        )
        .system("nav_update", nav_update)
}

fn engine_with(blocks: &[Block]) -> Engine {
    engine_with_nav(blocks, config())
}

fn engine_with_nav(blocks: &[Block], nav: NavConfig) -> Engine {
    let mut engine = builder_with(nav)
        .system("nav_group_step", nav_group_step)
        .system("formation_step", formation_step)
        .system("nav_steer", nav_steer)
        .system("mover", mover)
        .build()
        .expect("boots");
    engine.load_inline_scene(&scene(blocks)).unwrap();
    engine
}

fn spawn_unit(world: &mut World, at: [f32; 3], goal: [f32; 3]) -> EntityId {
    let unit = world.spawn();
    world
        .insert(
            unit,
            Transform {
                translation: at,
                ..Transform::default()
            },
        )
        .unwrap();
    let group: NavGroup =
        serde_json::from_value(serde_json::json!({ "goal": { "at": goal }, "speed": SPEED }))
            .unwrap();
    assert_eq!(group.goal.at, Some(goal));
    world.insert(unit, group).unwrap();
    unit
}

fn spawn_static(world: &mut World, at: [f32; 3], half_extents: [f32; 3]) -> EntityId {
    let id = world.spawn();
    world
        .insert(
            id,
            Transform {
                translation: at,
                ..Transform::default()
            },
        )
        .unwrap();
    world
        .insert(
            id,
            Collider {
                shape: Shape::Box { half_extents },
                body: Body::new_static(),
                layer: None,
                sensor: false,
            },
        )
        .unwrap();
    id
}

pub(crate) fn spawn_blocker(world: &mut World, at: [f32; 3], half_extents: [f32; 3]) -> EntityId {
    let id = world.spawn();
    world
        .insert(
            id,
            Transform {
                translation: at,
                ..Transform::default()
            },
        )
        .unwrap();
    world
        .insert(
            id,
            NavBlocker {
                shape: NavBlockerShape::Box { half_extents },
                ..NavBlocker::default()
            },
        )
        .unwrap();
    id
}

pub(crate) fn route(engine: &Engine, unit: EntityId) -> NavGroupRoute {
    engine
        .world()
        .get::<NavGroupRoute>(unit)
        .unwrap()
        .cloned()
        .expect("the unit has a route")
}

pub(crate) fn nav(engine: &Engine) -> &Nav {
    engine.world().resource::<Nav>().unwrap()
}

/// Ticks until the unit's route is `arrived` (at most `limit`), calling `each` after every tick.
pub(crate) fn walk_until_arrived(
    engine: &mut Engine,
    unit: EntityId,
    limit: usize,
    mut each: impl FnMut(&mut Engine, &NavGroupRoute),
) -> bool {
    for _ in 0..limit {
        engine.advance_live();
        let Some(now) = engine.world().get::<NavGroupRoute>(unit).unwrap().cloned() else {
            continue;
        };
        if now.status == GroupRouteStatus::Arrived {
            return true;
        }
        each(engine, &now);
    }
    false
}

pub(crate) fn planar(a: [f32; 3], b: [f32; 3]) -> f32 {
    let (dx, dz) = (a[0] - b[0], a[2] - b[2]);
    ludion_core::math::sqrt(dx * dx + dz * dz)
}

/// A wall over `x 0..44` at `z 31..33`: the way north runs around its east end.
fn walled() -> Vec<Block> {
    vec![floor(), wall(0.0, 31.0, 44.0, 33.0)]
}

#[test]
fn a_unit_routes_around_a_wall_with_one_plan_and_several_windows() {
    let mut engine = engine_with(&walled());
    let goal = [8.0, 0.0, 56.0];
    let unit = spawn_unit(engine.world_mut(), [8.0, 0.0, 8.0], goal);
    let mut east_of_wall = false;
    let arrived = walk_until_arrived(&mut engine, unit, 1200, |_, r| {
        if (31.0..=33.0).contains(&r.anchor[2]) {
            assert!(
                r.anchor[0] > 44.0,
                "the anchor passes the wall's east end: {r:?}"
            );
            east_of_wall = true;
        }
    });
    assert!(arrived, "the unit arrives: {:?}", route(&engine, unit));
    assert!(east_of_wall);
    let done = route(&engine, unit);
    assert!(planar(done.anchor, goal) < 0.75, "{:?}", done.anchor);
    assert!(done.final_window && done.portals.is_empty());
    assert_eq!(nav(&engine).group_plans(), 1, "one coarse search");
    assert!(
        nav(&engine).group_windows() >= 2,
        "{} windows",
        nav(&engine).group_windows()
    );
    assert!(nav(&engine).sector_graph("").is_some());
}

/// A wall across the map at `z 31..33` with two 4 m gaps, bridges at `x = 16` and `x = 48`.
fn river() -> Vec<Block> {
    vec![
        floor(),
        wall(0.0, 31.0, 14.0, 33.0),
        wall(18.0, 31.0, 46.0, 33.0),
        wall(50.0, 31.0, 64.0, 33.0),
    ]
}

#[test]
fn a_blocked_bridge_replans_across_the_other() {
    let mut engine = engine_with(&river());
    let unit = spawn_unit(engine.world_mut(), [16.0, 0.0, 8.0], [16.0, 0.0, 56.0]);
    let mut blocked = false;
    let mut crossed_east = false;
    let arrived = walk_until_arrived(&mut engine, unit, 1500, |engine, r| {
        if !blocked && r.anchor[2] >= 24.0 {
            assert!(r.anchor[0] < 20.0, "heading for the near bridge: {r:?}");
            spawn_blocker(engine.world_mut(), [16.0, 0.5, 32.0], [2.5, 1.5, 1.5]);
            blocked = true;
        }
        if (30.0..=34.0).contains(&r.anchor[2]) {
            assert!(r.anchor[0] > 44.0, "crosses the far bridge: {r:?}");
            crossed_east = true;
        }
    });
    assert!(blocked && crossed_east);
    assert!(arrived, "the unit arrives: {:?}", route(&engine, unit));
    assert_eq!(
        nav(&engine).group_plans(),
        2,
        "one replan for the closed bridge"
    );
}

#[test]
fn a_full_rebuild_onto_another_map_reroutes_the_unit() {
    let mut engine = engine_with(&[floor()]);
    let unit = spawn_unit(engine.world_mut(), [32.0, 0.0, 8.0], [32.0, 0.0, 56.0]);
    let mut changed = false;
    let mut requested = false;
    let rebuilds_before = std::cell::Cell::new(0);
    let arrived = walk_until_arrived(&mut engine, unit, 1500, |engine, r| {
        if !changed && r.anchor[2] >= 16.0 {
            // A wall over x 10..54 at z 39..41 the straight route runs into.
            spawn_static(engine.world_mut(), [32.0, 1.0, 40.0], [22.0, 1.0, 1.0]);
            changed = true;
        } else if changed && !requested {
            rebuilds_before.set(nav(engine).rebuilds());
            engine
                .world_mut()
                .resource_mut::<Nav>()
                .unwrap()
                .request_full_rebuild();
            requested = true;
        }
        if (39.0..=41.0).contains(&r.anchor[2]) {
            assert!(
                r.anchor[0] < 10.0 || r.anchor[0] > 54.0,
                "the anchor goes around the new wall: {r:?}"
            );
        }
    });
    assert!(requested);
    assert!(nav(&engine).rebuilds() > rebuilds_before.get());
    assert!(arrived, "the unit arrives: {:?}", route(&engine, unit));
    assert_eq!(nav(&engine).group_plans(), 2, "one replan onto the new map");
}

#[test]
fn an_unreachable_goal_stands_and_reports_once() {
    let mut blocks = vec![floor()];
    // A closed pen around (56, 56).
    blocks.push(wall(48.0, 48.0, 64.0, 50.0));
    blocks.push(wall(48.0, 62.0, 64.0, 64.0));
    blocks.push(wall(48.0, 50.0, 50.0, 62.0));
    blocks.push(wall(62.0, 50.0, 64.0, 62.0));
    let mut engine = engine_with(&blocks);
    let unit = spawn_unit(engine.world_mut(), [8.0, 0.0, 8.0], [56.0, 0.0, 56.0]);
    for _ in 0..60 {
        engine.advance_live();
    }
    let stood = route(&engine, unit);
    assert_eq!(stood.status, GroupRouteStatus::Unreachable);
    assert_eq!(stood.anchor, [8.0, 0.0, 8.0]);
    assert_eq!(reported(&engine, code::NAV_GROUP_UNREACHABLE), 1);
    assert_eq!(
        nav(&engine).group_plans(),
        1,
        "no replan while the goal stays"
    );
}

#[test]
fn a_goal_off_the_grid_plans_once_and_reports_once() {
    let mut engine = engine_with(&[floor()]);
    let unit = spawn_unit(engine.world_mut(), [8.0, 0.0, 8.0], [90.0, 0.0, 8.0]);
    for _ in 0..20 {
        engine.advance_live();
    }
    assert_eq!(route(&engine, unit).status, GroupRouteStatus::Unreachable);
    assert_eq!(
        nav(&engine).group_plans(),
        1,
        "no replan while the goal stays off the grid"
    );
    assert_eq!(reported(&engine, code::NAV_GROUP_UNREACHABLE), 1);
}

fn two_units() -> (Engine, Vec<EntityId>) {
    let mut engine = engine_with(&walled());
    let world = engine.world_mut();
    let units = vec![
        spawn_unit(world, [8.0, 0.0, 8.0], [8.0, 0.0, 56.0]),
        spawn_unit(world, [24.0, 0.0, 4.0], [56.0, 0.0, 60.0]),
    ];
    (engine, units)
}

#[test]
fn group_routes_are_the_same_at_any_thread_count_and_across_a_restore() {
    let one = par::with_threads(1, || trace(&mut two_units().0, 240));
    let two = par::with_threads(2, || trace(&mut two_units().0, 240));
    let eight = par::with_threads(8, || trace(&mut two_units().0, 240));
    assert_eq!(one, two);
    assert_eq!(one, eight);

    let (mut first, units) = two_units();
    trace(&mut first, 60);
    for &unit in &units {
        assert_eq!(
            route(&first, unit).status,
            GroupRouteStatus::Following,
            "mid-route at the snapshot"
        );
    }
    let snapshot = snapshot_of(&mut first);
    let (mut resumed, _) = two_units();
    resumed
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .unwrap();
    assert_eq!(
        trace(&mut resumed, 180),
        one[60..],
        "the restored run matches from tick 61"
    );
}

#[test]
fn an_arrival_turn_beside_a_wall_traces_the_same_at_1_and_8_threads() {
    // Through arrival and 300 ticks of the turn.
    let run = || {
        let (mut engine, unit, _) = beside_a_wall(wall_ahead(), 180.0);
        let mut hashes = Vec::new();
        let mut arrived = 0;
        while arrived < 300 {
            hashes.extend(trace(&mut engine, 1));
            if has_route(&engine, unit) && status(&engine, unit) == GroupRouteStatus::Arrived {
                arrived += 1;
            }
            assert!(hashes.len() < 3300, "the unit arrives");
        }
        assert_eq!(formation_state(&engine, unit).heading_deg, 180.0);
        hashes
    };
    assert_eq!(par::with_threads(1, run), par::with_threads(8, run));
}

#[test]
fn a_carried_nav_keeps_its_coarse_layer_and_routes_as_a_fresh_one() {
    let coarse = std::cell::Cell::new(0);
    let engine = crate::nav_checkpoint::assert_carry_matches_fresh(
        || two_units().0,
        40,
        120,
        |engine| coarse.set(nav(engine).coarse_builds()),
        |_| {},
    );
    assert!(coarse.get() > 0, "the units built a coarse layer");
    assert_eq!(
        nav(&engine).coarse_builds(),
        coarse.get(),
        "the carried restore kept the coarse layer"
    );
}

/// How a restore of `two_units` at tick 60 is staged.
#[derive(Clone, Copy)]
enum RestoreInto {
    /// The same engine, run on to tick 240 first.
    SameEngine,
    /// The same engine, with a blocker spawned after the snapshot so the departing grid differs.
    SameEngineGridChanged,
    /// A freshly booted engine.
    FreshEngine,
}

/// Restores `two_units` at tick 60 as `into` says, then returns the coarse builds after the first
/// restored tick and the 180-tick trace from tick 61.
fn restored_trace(into: RestoreInto) -> (u64, Vec<u64>) {
    let (mut first, _) = two_units();
    trace(&mut first, 60);
    let snapshot = snapshot_of(&mut first);
    let mut target = match into {
        RestoreInto::SameEngine => {
            trace(&mut first, 180);
            first
        }
        RestoreInto::SameEngineGridChanged => {
            spawn_blocker(first.world_mut(), [40.0, 0.5, 12.0], [3.0, 1.5, 3.0]);
            trace(&mut first, 180);
            assert!(nav(&first).grid().unwrap().has_overlay());
            first
        }
        RestoreInto::FreshEngine => two_units().0,
    };
    target
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .unwrap();
    let mut hashes = trace(&mut target, 1);
    let builds = nav(&target).coarse_builds();
    hashes.extend(trace(&mut target, 179));
    (builds, hashes)
}

/// At 1 and 8 threads, a restore staged as `into` builds `builds` coarse layers on its first tick and
/// then matches the uninterrupted run from tick 61.
fn check_restore(into: RestoreInto, builds: u64) {
    for threads in [1, 8] {
        par::with_threads(threads, || {
            let uninterrupted = trace(&mut two_units().0, 240);
            let (built, hashes) = restored_trace(into);
            assert_eq!(built, builds, "coarse builds at {threads} threads");
            assert_eq!(
                hashes,
                uninterrupted[60..],
                "the restored run matches from tick 61 at {threads} threads"
            );
        });
    }
}

#[test]
fn a_restore_on_the_same_engine_reuses_the_coarse_layer() {
    check_restore(RestoreInto::SameEngine, 0);
}

#[test]
fn a_restore_onto_a_changed_grid_builds_the_coarse_layer() {
    check_restore(RestoreInto::SameEngineGridChanged, 1);
}

#[test]
fn a_restore_into_a_fresh_engine_builds_the_coarse_layer() {
    check_restore(RestoreInto::FreshEngine, 1);
}

/// A departing layer that stopped updating when its last `NavGroup` left is stale even where the grid
/// came back to the snapshot's content, so the restore builds afresh.
#[test]
fn a_restore_builds_the_coarse_layer_when_the_departing_one_missed_updates() {
    par::with_threads(1, || {
        let uninterrupted = trace(&mut two_units().0, 240);
        let (mut first, units) = two_units();
        trace(&mut first, 60);
        let snapshot = snapshot_of(&mut first);
        for unit in units {
            first.world_mut().despawn(unit).unwrap();
        }
        let blocker = spawn_blocker(first.world_mut(), [40.0, 0.5, 12.0], [3.0, 1.5, 3.0]);
        trace(&mut first, 3);
        assert!(nav(&first).grid().unwrap().has_overlay());
        first.world_mut().despawn(blocker).unwrap();
        trace(&mut first, 3);
        assert!(
            !nav(&first).grid().unwrap().has_overlay(),
            "the grid content is back to the snapshot's"
        );
        first
            .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
            .unwrap();
        let mut hashes = trace(&mut first, 1);
        assert_eq!(
            nav(&first).coarse_builds(),
            1,
            "the stale layer is not adopted"
        );
        hashes.extend(trace(&mut first, 179));
        assert_eq!(
            hashes,
            uninterrupted[60..],
            "the restored run matches from tick 61"
        );
    });
}

#[test]
fn formations_without_a_nav_group_build_no_coarse_layer() {
    let mut engine = engine_with(&[floor()]);
    let world = engine.world_mut();
    let unit = world.spawn();
    world
        .insert(
            unit,
            Transform {
                translation: [32.0, 0.0, 32.0],
                ..Transform::default()
            },
        )
        .unwrap();
    world.insert(unit, Group::default()).unwrap();
    world
        .insert(
            unit,
            formation_of(FormationLayout::Custom(FormationCustom {
                offsets: vec![[0.0, 0.0]],
            })),
        )
        .unwrap();
    let member = world.spawn();
    world
        .insert(
            member,
            Transform {
                translation: [30.0, 0.0, 30.0],
                ..Transform::default()
            },
        )
        .unwrap();
    world
        .insert(
            member,
            GroupMember {
                group: Some(unit),
                role: 0,
            },
        )
        .unwrap();
    world.insert(member, NavAgent::default()).unwrap();
    for _ in 0..10 {
        engine.advance_live();
    }
    assert!(nav(&engine).grid().is_some());
    assert_eq!(nav(&engine).group_plans(), 0);
    assert!(nav(&engine).sector_graph("").is_none());
}

#[test]
fn a_nav_group_with_the_step_never_run_reports_l1773() {
    let mut engine = builder().build().expect("boots");
    engine.load_inline_scene(&scene(&[floor()])).unwrap();
    spawn_unit(engine.world_mut(), [8.0, 0.0, 8.0], [56.0, 0.0, 8.0]);
    for _ in 0..5 {
        engine.advance_live();
    }
    assert_eq!(reported(&engine, code::FORMATION_STEP_NOT_RUN), 1);
}

#[test]
fn a_region_rebuild_and_a_blocker_change_in_one_tick_leave_the_layer_as_a_fresh_build() {
    let mut engine = engine_with(&[floor()]);
    spawn_unit(engine.world_mut(), [8.0, 0.0, 8.0], [8.0, 0.0, 12.0]);
    for _ in 0..3 {
        engine.advance_live();
    }
    // The static enters the grid on the tick after the one it is spawned before; the blocker
    // enters on that same tick.
    spawn_static(engine.world_mut(), [40.0, 1.0, 40.0], [2.0, 1.0, 6.0]);
    engine.advance_live();
    let stamp = nav(&engine).grid().unwrap().stamp();
    spawn_blocker(engine.world_mut(), [20.0, 0.5, 44.0], [3.0, 1.5, 3.0]);
    engine.advance_live();
    let nav = nav(&engine);
    let grid = nav.grid().unwrap();
    assert_ne!(grid.stamp(), stamp, "the grid changed this tick");
    assert!(grid.has_overlay());
    assert_eq!(
        nav.sector_graph("").unwrap(),
        &SectorGraph::build(grid, SECTOR_CELLS),
        "the updated graph equals a fresh build on the final grid"
    );
}

// ---- Pacing, moving goals, blockers and the formation on the anchor ----

pub(crate) fn member_agent(speed: f32) -> NavAgent {
    NavAgent {
        speed,
        arrive_radius: 0.1,
        neighbor_layers: 2,
        avoidance: Some(ludion_engine::NavAvoidance::default()),
        ..NavAgent::default()
    }
}

/// A unit with a `Formation`, a `Group`, a `NavGroup` from `group` JSON, and `members` members
/// (all at `speed`) scattered just behind it.
pub(crate) fn spawn_formed(
    world: &mut World,
    at: [f32; 3],
    formation: ludion_engine::components::Formation,
    group: serde_json::Value,
    members: usize,
    speed: f32,
) -> (EntityId, Vec<EntityId>) {
    let unit = world.spawn();
    world
        .insert(
            unit,
            Transform {
                translation: at,
                ..Transform::default()
            },
        )
        .unwrap();
    world.insert(unit, Group::default()).unwrap();
    world.insert(unit, formation).unwrap();
    world
        .insert(unit, serde_json::from_value::<NavGroup>(group).unwrap())
        .unwrap();
    let ids = (0..members)
        .map(|i| {
            let id = world.spawn();
            let p = [
                at[0] - 3.0 + (i % 5) as f32 * 1.5,
                0.0,
                at[2] - 2.0 - (i / 5) as f32 * 1.5,
            ];
            world
                .insert(
                    id,
                    Transform {
                        translation: p,
                        ..Transform::default()
                    },
                )
                .unwrap();
            world
                .insert(
                    id,
                    GroupMember {
                        group: Some(unit),
                        role: 0,
                    },
                )
                .unwrap();
            world
                .insert(
                    id,
                    ludion_spatial::SpatialVolume {
                        layers: 2,
                        ..ludion_spatial::SpatialVolume::default()
                    },
                )
                .unwrap();
            world.insert(id, member_agent(speed)).unwrap();
            id
        })
        .collect();
    (unit, ids)
}

pub(crate) fn position(engine: &Engine, id: EntityId) -> [f32; 3] {
    engine
        .world()
        .get::<Transform>(id)
        .unwrap()
        .unwrap()
        .translation
}

pub(crate) fn slot(engine: &Engine, id: EntityId) -> ludion_engine::components::FormationSlot {
    engine
        .world()
        .get::<ludion_engine::components::FormationSlot>(id)
        .unwrap()
        .cloned()
        .unwrap()
}

#[test]
fn a_formed_unit_routes_around_a_wall_and_settles_facing_its_goal_facing() {
    let mut engine = engine_with(&[floor(), wall(0.0, 31.0, 24.0, 33.0)]);
    let goal = [10.0, 0.0, 48.0];
    let (unit, members) = spawn_formed(
        engine.world_mut(),
        [10.0, 0.0, 14.0],
        crate::formation::block(5),
        serde_json::json!({ "goal": { "at": goal }, "speed": 3.0, "facing_deg": 90.0 }),
        25,
        4.0,
    );
    assert!(walk_until_arrived(&mut engine, unit, 3000, |_, _| {}));
    assert!(planar(route(&engine, unit).anchor, goal) < 0.75);
    let stood = held_centroid(&engine, unit);
    for _ in 0..400 {
        engine.advance_live();
    }
    let done = route(&engine, unit);
    assert!(planar(done.anchor, goal) < 0.75);
    assert_eq!(done.heading_deg, 90.0);
    let state = formation_state(&engine, unit);
    assert!(
        planar(done.anchor, state.origin) < 1e-3,
        "the anchor is the turned frame's front-centre"
    );
    assert_centroid_behind(&engine, unit, 90.0);
    assert_eq!(state.heading_deg, 90.0, "the slot frame faces facing_deg");
    for &m in &members {
        let s = slot(&engine, m);
        assert_eq!(
            s.status,
            ludion_engine::components::SlotStatus::InSlot,
            "{m:?}"
        );
        assert!(
            planar(position(&engine, m), s.at) < 0.5,
            "{m:?} on its slot"
        );
        // A 5×5 block's corner is hypot(2.4, 2.8) from the centre it turned about.
        assert!(
            planar(s.at, stood) < ludion_core::math::sqrt(2.4 * 2.4 + 2.8 * 2.8) + 0.1,
            "{m:?}'s slot is within the block turned at the goal"
        );
    }
}

/// The entity `goal_walker` moves +x at 4 m/s while x < 56.
struct Walked(EntityId);

fn goal_walker(world: &mut World, ctx: &ludion_ecs::SystemCtx) {
    let Some(&Walked(id)) = world.resource::<Walked>() else {
        return;
    };
    if let Ok(Some(t)) = world.get_mut::<Transform>(id)
        && t.translation[0] < 56.0
    {
        t.translation[0] = (t.translation[0] + 4.0 * ctx.dt).min(56.0);
    }
}

#[test]
fn a_moving_goal_entity_is_followed_with_a_plan_per_region_change() {
    let mut engine = builder()
        .system("goal_walker", goal_walker)
        .system("nav_group_step", nav_group_step)
        .build()
        .expect("boots");
    engine.load_inline_scene(&scene(&[floor()])).unwrap();
    let world = engine.world_mut();
    let target = world.spawn();
    world
        .insert(
            target,
            Transform {
                translation: [8.0, 0.0, 40.0],
                ..Transform::default()
            },
        )
        .unwrap();
    world.insert_resource(Walked(target));
    let unit = world.spawn();
    world
        .insert(
            unit,
            Transform {
                translation: [8.0, 0.0, 8.0],
                ..Transform::default()
            },
        )
        .unwrap();
    let group = serde_json::json!({
        "goal": { "entity": { "index": target.index(), "generation": target.generation() } },
        "speed": 8.0,
        "stop_distance": 3.0,
    });
    world
        .insert(unit, serde_json::from_value::<NavGroup>(group).unwrap())
        .unwrap();
    let ticks = 1200;
    for _ in 0..ticks {
        engine.advance_live();
    }
    let done = route(&engine, unit);
    assert_eq!(done.status, GroupRouteStatus::Arrived);
    assert!(
        planar(done.anchor, position(&engine, target)) <= 3.0 + 1.0,
        "{:?}",
        done.anchor
    );
    // The goal crosses from sector column 0 into 1, 2 and 3: three `goal_moved` replans.
    assert_eq!(nav(&engine).group_plans(), 4);
}

#[test]
fn cohesion_holds_the_anchor_until_its_timeout_and_a_restore_keeps_the_countdown() {
    let start = |engine: &mut Engine| {
        let (unit, members) = spawn_formed(
            engine.world_mut(),
            [32.0, 0.0, 16.0],
            formation_of(FormationLayout::Custom(FormationCustom {
                offsets: vec![[-1.5, 0.0], [1.5, 0.0], [-1.5, -1.5], [1.5, -1.5]],
            })),
            serde_json::json!({
                "goal": { "at": [32.0, 0.0, 56.0] },
                "speed": 3.0,
                "cohesion": 1.0,
                "cohesion_timeout_s": 2.0,
            }),
            4,
            4.0,
        );
        // One member is pinned far from its slot.
        let pinned = members[0];
        let world = engine.world_mut();
        world.get_mut::<NavAgent>(pinned).unwrap().unwrap().speed = 0.0;
        world
            .get_mut::<Transform>(pinned)
            .unwrap()
            .unwrap()
            .translation = [20.0, 0.0, 4.0];
        unit
    };
    let mut engine = engine_with(&[floor()]);
    let unit = start(&mut engine);
    let mut waited_from = None;
    let mut released = None;
    for tick in 0..400 {
        engine.advance_live();
        let Some(r) = engine.world().get::<NavGroupRoute>(unit).unwrap().cloned() else {
            continue;
        };
        if waited_from.is_none() && r.waiting_since.is_some() {
            waited_from = Some((tick, r.anchor));
        }
        if let Some((_, held)) = waited_from
            && released.is_none()
            && r.anchor != held
        {
            released = Some(tick);
        }
    }
    let (from, _) = waited_from.expect("the anchor waits for the pinned member");
    let released = released.expect("the anchor moves after the timeout");
    assert_eq!(released - from, 120, "2 s at 60 Hz");

    let fresh = || {
        let mut engine = engine_with(&[floor()]);
        start(&mut engine);
        engine
    };
    let whole = trace(&mut fresh(), from + 200);
    let mut first = fresh();
    trace(&mut first, from + 60);
    let snapshot = snapshot_of(&mut first);
    let mut resumed = fresh();
    resumed
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .unwrap();
    assert_eq!(
        trace(&mut resumed, 140),
        whole[from + 60..],
        "the restored wait releases on the same tick"
    );
}

#[test]
fn a_despawned_goal_entity_stands_the_unit_and_reports_once() {
    let mut engine = engine_with(&[floor()]);
    let world = engine.world_mut();
    let target = world.spawn();
    world
        .insert(
            target,
            Transform {
                translation: [40.0, 0.0, 40.0],
                ..Transform::default()
            },
        )
        .unwrap();
    let unit = world.spawn();
    world
        .insert(
            unit,
            Transform {
                translation: [8.0, 0.0, 8.0],
                ..Transform::default()
            },
        )
        .unwrap();
    let group = serde_json::json!({
        "goal": { "entity": { "index": target.index(), "generation": target.generation() } },
    });
    world
        .insert(unit, serde_json::from_value::<NavGroup>(group).unwrap())
        .unwrap();
    for _ in 0..10 {
        engine.advance_live();
    }
    assert_eq!(route(&engine, unit).status, GroupRouteStatus::Following);
    engine.world_mut().despawn(target).unwrap();
    for _ in 0..20 {
        engine.advance_live();
    }
    let stood = route(&engine, unit);
    assert_eq!(stood.status, GroupRouteStatus::Unreachable);
    assert!(stood.waypoints.is_empty());
    assert_eq!(reported(&engine, code::NAV_GROUP_GOAL_LOST), 1);

    // A new goal entity in the same region, another cell: the unit plans again and arrives.
    let world = engine.world_mut();
    let next = world.spawn();
    world
        .insert(
            next,
            Transform {
                translation: [44.0, 0.0, 44.0],
                ..Transform::default()
            },
        )
        .unwrap();
    world
        .get_mut::<NavGroup>(unit)
        .unwrap()
        .unwrap()
        .goal
        .entity = Some(next);
    let plans = nav(&engine).group_plans();
    assert!(walk_until_arrived(&mut engine, unit, 1500, |_, _| {}));
    assert_eq!(nav(&engine).group_plans(), plans + 1);
    assert_eq!(reported(&engine, code::NAV_GROUP_GOAL_LOST), 1);
}

#[test]
fn an_interact_blocker_stops_the_anchor_until_it_is_disabled() {
    let mut engine = engine_with(&[
        floor(),
        wall(0.0, 31.0, 30.0, 33.0),
        wall(34.0, 31.0, 64.0, 33.0),
    ]);
    let door = spawn_blocker(engine.world_mut(), [32.0, 0.5, 32.0], [2.0, 1.5, 1.0]);
    engine
        .world_mut()
        .get_mut::<NavBlocker>(door)
        .unwrap()
        .unwrap()
        .mode = ludion_engine::components::NavBlockerMode::Interact;
    let unit = spawn_unit(engine.world_mut(), [32.0, 0.0, 8.0], [32.0, 0.0, 56.0]);
    let mut waited = 0;
    for _ in 0..300 {
        engine.advance_live();
        if engine
            .world()
            .get::<NavGroupRoute>(unit)
            .unwrap()
            .is_some_and(|r| r.status == GroupRouteStatus::AtBlocker)
        {
            waited += 1;
        }
    }
    let stopped = route(&engine, unit);
    assert_eq!(stopped.status, GroupRouteStatus::AtBlocker);
    assert_eq!(stopped.blocker, Some(door));
    assert!(
        stopped.anchor[2] < 31.0,
        "it stops before the door: {stopped:?}"
    );
    assert!(waited > 30);
    engine
        .world_mut()
        .get_mut::<NavBlocker>(door)
        .unwrap()
        .unwrap()
        .enabled = false;
    assert!(walk_until_arrived(&mut engine, unit, 600, |_, r| {
        assert_eq!(r.blocker, None, "the stop is released: {r:?}");
    }));
}

fn formed_units() -> Engine {
    let mut engine = engine_with(&walled());
    let world = engine.world_mut();
    spawn_formed(
        world,
        [8.0, 0.0, 10.0],
        crate::formation::block(3),
        serde_json::json!({ "goal": { "at": [8.0, 0.0, 56.0] }, "speed": 3.0 }),
        9,
        4.0,
    );
    spawn_formed(
        world,
        [30.0, 0.0, 12.0],
        crate::formation::block(3),
        serde_json::json!({ "goal": { "at": [56.0, 0.0, 56.0] }, "speed": 3.0 }),
        9,
        4.0,
    );
    engine
}

#[test]
fn formed_group_routes_are_the_same_at_any_thread_count_and_across_a_restore() {
    let one = par::with_threads(1, || trace(&mut formed_units(), 240));
    let two = par::with_threads(2, || trace(&mut formed_units(), 240));
    let eight = par::with_threads(8, || trace(&mut formed_units(), 240));
    assert_eq!(one, two);
    assert_eq!(one, eight);
    let mut first = formed_units();
    trace(&mut first, 90);
    let snapshot = snapshot_of(&mut first);
    let mut resumed = formed_units();
    resumed
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .unwrap();
    assert_eq!(trace(&mut resumed, 150), one[90..]);
}

fn has_route(engine: &Engine, unit: EntityId) -> bool {
    engine.world().get::<NavGroupRoute>(unit).unwrap().is_some()
}

/// Whether `p` is the position of the node under it.
fn on_a_node(engine: &Engine, p: [f32; 3]) -> bool {
    let grid = nav(engine).grid().expect("a grid");
    grid.node_at(p).map(|n| grid.node_pos(n)) == Some(p)
}

#[test]
fn a_unit_off_the_grid_nodes_plans_once_and_starts_on_a_node() {
    // The floor leaves column x 0..1 empty.
    let mut engine = engine_with(&[block([32.5, -0.5, 32.0], [31.5, 0.5, 32.0])]);
    let world = engine.world_mut();
    let units = [
        spawn_unit(world, [0.5, 0.0, 8.0], [0.5, 0.0, 56.0]),
        spawn_unit(world, [20.0, 3.0, 8.0], [20.0, 0.0, 56.0]),
        spawn_unit(world, [40.0, -0.5, 8.0], [40.0, 0.0, 56.0]),
    ];
    let mut ticks = 0;
    while !units.iter().all(|&u| has_route(&engine, u)) {
        engine.advance_live();
        ticks += 1;
        assert!(ticks < 5, "the units plan");
    }
    for &unit in &units {
        let r = route(&engine, unit);
        assert!(on_a_node(&engine, r.waypoints[0]), "{r:?}");
        assert_eq!(r.anchor[1], 0.0, "the anchor starts on the floor: {r:?}");
    }
    for _ in ticks..30 {
        engine.advance_live();
    }
    assert_eq!(nav(&engine).group_plans(), 3, "one plan each");
    for &unit in &units {
        let r = route(&engine, unit);
        assert_eq!(r.status, GroupRouteStatus::Following, "{r:?}");
        assert!(r.planning_since.is_none());
    }
}

/// Flips every `NavGroup` point goal between `z = 8` and `z = 56`: another region each tick.
fn goal_flipper(world: &mut World, _: &ludion_ecs::SystemCtx) {
    let ids: Vec<EntityId> = world
        .query_ids::<(&NavGroup,)>()
        .map(|(id, _)| id)
        .collect();
    for id in ids {
        if let Ok(Some(group)) = world.get_mut::<NavGroup>(id)
            && let Some(at) = &mut group.goal.at
        {
            at[2] = if at[2] < 32.0 { 56.0 } else { 8.0 };
        }
    }
}

/// Four units whose goals change region every tick, under a budget of one plan per tick.
fn starved_units() -> (Engine, Vec<EntityId>) {
    let mut engine = Engine::builder()
        .components(formation::register)
        .nav(NavConfig {
            max_group_plans_per_tick: 1,
            ..config()
        })
        .system(
            "spatial3d_rebuild",
            spatial3d::rebuild::<Transform, TransformHierarchy>,
        )
        .system("nav_update", nav_update)
        .system("goal_flipper", goal_flipper)
        .system("nav_group_step", nav_group_step)
        .build()
        .expect("boots");
    engine.load_inline_scene(&scene(&[floor()])).unwrap();
    let world = engine.world_mut();
    let units = (0..4)
        .map(|k| spawn_unit(world, [8.0 + 12.0 * k as f32, 0.0, 32.0], [8.0, 0.0, 8.0]))
        .collect();
    (engine, units)
}

#[test]
fn the_plan_budget_serves_the_oldest_waiter_first() {
    let (mut engine, units) = starved_units();
    while !units.iter().all(|&u| has_route(&engine, u)) {
        engine.advance_live();
    }
    let mut served: Vec<Vec<EntityId>> = Vec::new();
    for _ in 0..40 {
        engine.advance_live();
        served.push(
            units
                .iter()
                .copied()
                .filter(|&u| {
                    let r = route(&engine, u);
                    r.status == GroupRouteStatus::Following && r.planning_since.is_none()
                })
                .collect(),
        );
    }
    assert!(
        served.iter().all(|s| s.len() == 1),
        "one plan a tick: {served:?}"
    );
    for window in served.windows(units.len()) {
        for unit in &units {
            assert!(
                window.iter().any(|s| s.contains(unit)),
                "{unit:?} waits more than {} ticks: {served:?}",
                units.len()
            );
        }
    }
    assert!(nav(&engine).group_plans() >= 40);
}

#[test]
fn the_plan_wait_order_survives_a_restore() {
    let continuous = trace(&mut starved_units().0, 40);
    let (mut first, units) = starved_units();
    trace(&mut first, 10);
    let waiting = units
        .iter()
        .filter(|&&u| route(&first, u).planning_since.is_some())
        .count();
    assert!(waiting >= 2, "{waiting} units wait at the snapshot");
    let snapshot = snapshot_of(&mut first);
    let (mut resumed, _) = starved_units();
    resumed
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .unwrap();
    assert_eq!(
        trace(&mut resumed, 30),
        continuous[10..],
        "the restored run serves in the same order"
    );
}

// ---- Trail, trail seek and rejoin routes ----

use ludion_engine::components::{FormationSlot, FormationState, NavGoal, SlotStatus};

/// The planar length of `trail + [anchor]`.
fn trail_length(r: &NavGroupRoute) -> f32 {
    let points: Vec<[f32; 3]> = r.trail.iter().copied().chain([r.anchor]).collect();
    points.windows(2).map(|w| planar(w[0], w[1])).sum()
}

fn slot_depth(engine: &Engine, unit: EntityId) -> f32 {
    let state = engine
        .world()
        .get::<FormationState>(unit)
        .unwrap()
        .cloned()
        .unwrap();
    let (lo, hi) = state
        .slots
        .iter()
        .fold((f32::MAX, f32::MIN), |(lo, hi), r| {
            (lo.min(r.offset[1]), hi.max(r.offset[1]))
        });
    hi - lo
}

fn teleport(engine: &mut Engine, id: EntityId, to: [f32; 3]) {
    engine
        .world_mut()
        .get_mut::<Transform>(id)
        .unwrap()
        .unwrap()
        .translation = to;
}

/// Ticks until every member is `in_slot` on its slot (at most `limit`); calls `each` per tick.
fn settle(
    engine: &mut Engine,
    members: &[EntityId],
    limit: usize,
    mut each: impl FnMut(&Engine),
) -> bool {
    for _ in 0..limit {
        engine.advance_live();
        each(engine);
        if members.iter().all(|&m| {
            let s = slot(engine, m);
            s.status == SlotStatus::InSlot && planar(position(engine, m), s.at) < 0.5
        }) {
            return true;
        }
    }
    false
}

/// A block of `x 16..64`, `z 0..40` the route from the south-west turns east around.
fn corner() -> Vec<Block> {
    vec![floor(), wall(16.0, 0.0, 64.0, 40.0)]
}

#[test]
fn a_column_round_a_corner_keeps_its_trail_and_its_rear_follows_it() {
    let mut engine = engine_with(&corner());
    let goal = [52.0, 0.0, 52.0];
    let (unit, members) = spawn_formed(
        engine.world_mut(),
        [8.0, 0.0, 16.0],
        crate::formation::block(5),
        serde_json::json!({ "goal": { "at": goal }, "speed": 3.0 }),
        50,
        4.0,
    );
    let mut walked = 0.0f32;
    let mut last: Option<[f32; 3]> = None;
    let mut trailed = false;
    let mut checked = 0;
    let arrived = walk_until_arrived(&mut engine, unit, 4000, |engine, r| {
        let grid = nav(engine).grid().unwrap();
        for &m in &members {
            let p = position(engine, m);
            let on_grid = grid.node_at(p).is_some()
                || grid
                    .cell_of(p)
                    .is_some_and(|(i, j)| !grid.column_nodes(i, j).is_empty());
            assert!(on_grid, "{m:?} stands on a cell without a node at {p:?}");
            trailed |= slot(engine, m).status == SlotStatus::Trail;
        }
        walked += last.map_or(0.0, |l| planar(l, r.anchor));
        last = Some(r.anchor);
        let depth = slot_depth(engine, unit);
        if walked >= depth {
            assert!(
                trail_length(r) >= depth,
                "the trail is {} m behind the anchor, the column {depth} m deep: {r:?}",
                trail_length(r)
            );
            checked += 1;
        }
    });
    assert!(arrived, "{:?}", route(&engine, unit));
    assert!(checked > 100);
    assert!(trailed, "a rear member follows the trail at the corner");
    assert!(settle(&mut engine, &members, 1200, |_| {}));
}

pub(crate) fn assert_frame_on_anchor(state: &FormationState, r: &NavGroupRoute) {
    assert!(
        planar(state.origin, r.anchor) < 0.01,
        "the slot frame is at {:?} heading {}, its route anchor at {:?} heading {}",
        state.origin,
        state.heading_deg,
        r.anchor,
        r.heading_deg
    );
}

#[test]
fn a_routed_block_turns_round_a_corner_about_its_front_centre() {
    let mut engine = engine_with(&corner());
    let (unit, members) = spawn_formed(
        engine.world_mut(),
        [8.0, 0.0, 16.0],
        crate::formation::block(5),
        serde_json::json!({ "goal": { "at": [52.0, 0.0, 52.0] }, "speed": 3.0 }),
        20,
        4.0,
    );
    let mut first: Option<f32> = None;
    let mut turned = 0.0f32;
    let arrived = walk_until_arrived(&mut engine, unit, 4000, |engine, r| {
        let state = formation_state(engine, unit);
        if state.layout.is_some() {
            assert_frame_on_anchor(&state, r);
        }
        let from = *first.get_or_insert(r.heading_deg);
        let change = (r.heading_deg - from).rem_euclid(360.0);
        turned = turned.max(change.min(360.0 - change));
    });
    assert!(arrived, "{:?}", route(&engine, unit));
    assert!(turned > 60.0, "the route bent only {turned} degrees");
    assert!(settle(&mut engine, &members, 1200, |_| {}));
}

/// The world centroid of the slots a member holds.
fn held_centroid(engine: &Engine, unit: EntityId) -> [f32; 3] {
    let held: Vec<[f32; 3]> = formation_state(engine, unit)
        .slots
        .iter()
        .enumerate()
        .filter(|(_, r)| r.member.is_some())
        .map(|(s, _)| formation_slot_world(engine.world(), unit, s as u32).unwrap())
        .collect();
    let sum = held
        .iter()
        .fold([0.0f32; 3], |a, p| [a[0] + p[0], a[1] + p[1], a[2] + p[2]]);
    sum.map(|v| v / held.len() as f32)
}

fn turns_where_it_arrived_and_marches_on(facing: f32) {
    let mut engine = engine_with(&[floor()]);
    let (unit, members) = spawn_formed(
        engine.world_mut(),
        [10.0, 0.0, 14.0],
        crate::formation::block(5),
        serde_json::json!({
            "goal": { "at": [10.0, 0.0, 40.0] },
            "speed": 3.0,
            "facing_deg": facing,
        }),
        25,
        4.0,
    );
    assert!(walk_until_arrived(&mut engine, unit, 3000, |_, _| {}));
    for _ in 0..400 {
        engine.advance_live();
    }
    assert!(settle(&mut engine, &members, 1200, |_| {}));
    let state = formation_state(&engine, unit);
    assert_eq!(state.heading_deg, facing);
    let done = route(&engine, unit);
    // The march ends with the frame on its anchor, and the turn leaves the anchor on its goal.
    assert!(
        planar(done.anchor, state.origin) < 1e-3,
        "the route anchor is at {:?}, the turned frame's front-centre at {:?}",
        done.anchor,
        state.origin
    );
    assert!(
        planar(done.anchor, [10.0, 0.0, 40.0]) < 0.75,
        "the anchor is at {:?}",
        done.anchor
    );
    assert_centroid_behind(&engine, unit, facing);

    engine
        .world_mut()
        .get_mut::<NavGroup>(unit)
        .unwrap()
        .unwrap()
        .goal
        .at = Some([40.0, 0.0, 40.0]);
    let left = (0..60).any(|_| {
        engine.advance_live();
        status(&engine, unit) != GroupRouteStatus::Arrived
    });
    assert!(left, "{:?}", route(&engine, unit));
    assert_frame_on_anchor(&formation_state(&engine, unit), &route(&engine, unit));
    let arrived = walk_until_arrived(&mut engine, unit, 3000, |engine, r| {
        assert_frame_on_anchor(&formation_state(engine, unit), r);
    });
    assert!(arrived, "{:?}", route(&engine, unit));
}

#[test]
fn an_arrived_unit_turns_in_place_and_marches_on_from_its_front_centre() {
    turns_where_it_arrived_and_marches_on(90.0);
}

#[test]
fn an_arrived_unit_about_faces_and_marches_on_from_its_front_centre() {
    turns_where_it_arrived_and_marches_on(180.0);
}

/// Where a unit's anchor and members stood on the last tick checked.
pub(crate) struct Pace {
    tick: usize,
    anchor: [f32; 3],
    members: Vec<[f32; 3]>,
}

impl Pace {
    pub(crate) fn of(engine: &Engine, unit: EntityId, members: &[EntityId]) -> Self {
        Pace {
            tick: 0,
            anchor: route(engine, unit).anchor,
            members: members.iter().map(|&m| position(engine, m)).collect(),
        }
    }

    /// Call once after every tick: asserts that neither the anchor nor a member jumped.
    pub(crate) fn check(&mut self, engine: &Engine, unit: EntityId, members: &[EntityId]) {
        let r = route(engine, unit);
        let now: Vec<[f32; 3]> = members.iter().map(|&m| position(engine, m)).collect();
        self.tick += 1;
        assert_walked(self.tick, &[self.anchor], std::slice::from_ref(&r));
        // `spawn_formed`'s members steer at 4 m/s.
        assert_members_walked(self.tick, &self.members, &now, 4.0 / 60.0);
        self.anchor = r.anchor;
        self.members = now;
    }
}

/// 400 ticks, then until the members settle, with the anchor and the members walking; `each` sees
/// every tick.
pub(crate) fn turn_and_settle(
    engine: &mut Engine,
    unit: EntityId,
    members: &[EntityId],
    mut each: impl FnMut(&Engine),
) {
    let mut pace = Pace::of(engine, unit, members);
    for _ in 0..400 {
        engine.advance_live();
        pace.check(engine, unit, members);
        each(engine);
    }
    assert!(settle(engine, members, 1200, |engine| {
        pace.check(engine, unit, members);
        each(engine);
    }));
}

/// The held block of a 5×5 `block(5)` stands half its 5.6 m depth behind the anchor.
fn assert_centroid_behind(engine: &Engine, unit: EntityId, facing: f32) {
    let anchor = route(engine, unit).anchor;
    let centroid = held_centroid(engine, unit);
    let (sin, cos) = ludion_core::math::sin_cos(facing.to_radians());
    let (dx, dz) = (centroid[0] - anchor[0], centroid[2] - anchor[2]);
    let (along, lateral) = (dx * sin + dz * cos, dx * cos - dz * sin);
    assert!(
        (-3.3..=-2.3).contains(&along) && lateral.abs() < 0.5,
        "the block's centre is {along} m along and {lateral} m beside heading {facing} \
         from its anchor {anchor:?}"
    );
}

fn arrives_and_turns_on_its_goal(facing: f32) {
    let mut engine = engine_with(&[floor()]);
    let goal = [10.0, 0.0, 40.0];
    let (unit, members) = spawn_formed(
        engine.world_mut(),
        [10.0, 0.0, 14.0],
        crate::formation::block(5),
        serde_json::json!({ "goal": { "at": goal }, "speed": 3.0, "facing_deg": facing }),
        25,
        4.0,
    );
    assert!(walk_until_arrived(&mut engine, unit, 3000, |_, _| {}));
    turn_and_settle(&mut engine, unit, &members, |_| {});
    let done = route(&engine, unit);
    let state = formation_state(&engine, unit);
    assert!(
        planar(done.anchor, goal) < 0.75,
        "the anchor is at {:?}, its goal at {goal:?}",
        done.anchor
    );
    assert_frame_on_anchor(&state, &done);
    assert_eq!(state.heading_deg, facing);
    assert_centroid_behind(&engine, unit, facing);
}

#[test]
fn an_arrived_unit_turns_90_on_its_goal() {
    arrives_and_turns_on_its_goal(90.0);
}

#[test]
fn an_arrived_unit_about_faces_on_its_goal() {
    arrives_and_turns_on_its_goal(180.0);
}

#[test]
fn a_unit_ordered_to_retreat_25_m_lands_25_m_back() {
    let mut engine = engine_with(&[floor()]);
    let (unit, members) = spawn_formed(
        engine.world_mut(),
        [10.0, 0.0, 14.0],
        crate::formation::block(5),
        serde_json::json!({
            "goal": { "at": [10.0, 0.0, 40.0] },
            "speed": 3.0,
            "facing_deg": 0.0,
        }),
        25,
        4.0,
    );
    assert!(walk_until_arrived(&mut engine, unit, 3000, |_, _| {}));
    assert!(settle(&mut engine, &members, 1200, |_| {}));
    let a0 = route(&engine, unit).anchor;
    let goal = [a0[0], 0.0, a0[2] - 25.0];
    engine
        .world_mut()
        .get_mut::<NavGroup>(unit)
        .unwrap()
        .unwrap()
        .goal
        .at = Some(goal);

    let mut turned = 0.0f32;
    let mut turn = |engine: &Engine| {
        let heading = formation_state(engine, unit).heading_deg.rem_euclid(360.0);
        turned = turned.max(heading.min(360.0 - heading));
    };
    let mut pace = Pace::of(&engine, unit, &members);
    let (mut left, mut arrived) = (false, false);
    for _ in 0..3000 {
        engine.advance_live();
        pace.check(&engine, unit, &members);
        turn(&engine);
        let standing = status(&engine, unit) == GroupRouteStatus::Arrived;
        left |= !standing;
        arrived = left && standing;
        if arrived {
            break;
        }
    }
    assert!(arrived, "{:?}", route(&engine, unit));
    turn_and_settle(&mut engine, unit, &members, turn);

    assert!(turned > 135.0, "the march never about-faced: {turned}");
    let done = route(&engine, unit);
    let state = formation_state(&engine, unit);
    assert!(
        (planar(a0, done.anchor) - 25.0).abs() < 0.75,
        "the unit fell back {} m",
        planar(a0, done.anchor)
    );
    assert!(
        planar(done.anchor, goal) < 0.75,
        "the anchor is at {:?}, its goal at {goal:?}",
        done.anchor
    );
    assert_eq!(state.heading_deg, 0.0);
    assert_frame_on_anchor(&state, &done);
    let centroid = held_centroid(&engine, unit);
    assert!(
        centroid[2] < done.anchor[2] - 2.0,
        "the block's centre {centroid:?} is not behind its front {:?}",
        done.anchor
    );
}

/// A block marching north to `[32, 0, 40]`, beside `wall`, with `facing` to take there.
fn beside_a_wall(wall: Block, facing: f32) -> (Engine, EntityId, Vec<EntityId>) {
    beside_walls([wall], facing)
}

fn beside_walls(
    walls: impl IntoIterator<Item = Block>,
    facing: f32,
) -> (Engine, EntityId, Vec<EntityId>) {
    let blocks: Vec<Block> = [floor()].into_iter().chain(walls).collect();
    let mut engine = engine_with(&blocks);
    let (unit, members) = spawn_formed(
        engine.world_mut(),
        [32.0, 0.0, 14.0],
        crate::formation::block(5),
        serde_json::json!({
            "goal": { "at": [32.0, 0.0, 40.0] },
            "speed": 3.0,
            "facing_deg": facing,
        }),
        25,
        4.0,
    );
    (engine, unit, members)
}

/// A wall where an about-face on the anchor would lay the block.
fn wall_ahead() -> Block {
    wall(26.0, 41.5, 38.0, 43.5)
}

fn turns_beside_a_wall(wall: Block, facing: f32) {
    let (mut engine, unit, members) = beside_a_wall(wall, facing);
    assert!(walk_until_arrived(&mut engine, unit, 3000, |_, _| {}));
    assert_slots_walkable(&engine, unit);
    turn_and_settle(&mut engine, unit, &members, |engine| {
        assert_slots_walkable(engine, unit);
    });
    let done = route(&engine, unit);
    let state = formation_state(&engine, unit);
    assert!(
        planar(done.anchor, [32.0, 0.0, 40.0]) < 0.75,
        "the anchor is at {:?}",
        done.anchor
    );
    assert_eq!(state.heading_deg, facing);
    // Only a turn with no room on the anchor leaves the frame off it.
    assert!(
        planar(state.origin, done.anchor) > 1.0,
        "the frame is at {:?}, on its anchor {:?}",
        state.origin,
        done.anchor
    );
    for &m in &members {
        assert_eq!(slot(&engine, m).status, SlotStatus::InSlot, "{m:?}");
    }
}

#[test]
fn an_arrived_about_face_beside_a_wall_keeps_its_slots_walkable() {
    turns_beside_a_wall(wall_ahead(), 180.0);
}

#[test]
fn an_arrived_turn_beside_a_wall_keeps_its_slots_walkable() {
    turns_beside_a_wall(wall(37.5, 30.0, 39.5, 46.0), 270.0);
}

#[test]
fn an_offset_frame_after_a_wall_fallback_resyncs_as_it_marches_on() {
    // The wall the arrival turn has no room beside, then a 9 m gap north of it: wide enough to be no
    // chokepoint, narrow enough that a block carrying the fallback's offset clips its west edge.
    let (mut engine, unit, members) = beside_walls(
        [
            wall(37.5, 30.0, 39.5, 46.0),
            wall(0.0, 52.0, 28.0, 54.0),
            wall(37.0, 52.0, 64.0, 54.0),
        ],
        270.0,
    );
    assert!(walk_until_arrived(&mut engine, unit, 3000, |_, _| {}));
    turn_and_settle(&mut engine, unit, &members, |engine| {
        assert_slots_walkable(engine, unit);
    });
    let stood = formation_state(&engine, unit);
    assert!(planar(stood.origin, route(&engine, unit).anchor) > 1.0);
    retarget(&mut engine, unit, [32.0, 0.0, 62.0]);

    let mut pace = Pace::of(&engine, unit, &members);
    let (mut left, mut arrived) = (false, false);
    let mut closed_at: Option<f32> = None;
    let mut off = planar(stood.origin, route(&engine, unit).anchor);
    for _ in 0..3000 {
        engine.advance_live();
        pace.check(&engine, unit, &members);
        assert_slots_walkable(&engine, unit);
        let r = route(&engine, unit);
        let was = off;
        off = planar(formation_state(&engine, unit).origin, r.anchor);
        // This march is `Moving` from its first step: the trail starts far behind the anchor.
        if r.status == GroupRouteStatus::Following {
            assert!(
                off <= was + 1e-4,
                "the offset grows from {was} to {off}: {r:?}"
            );
        }
        if off < 0.01 {
            closed_at.get_or_insert(r.anchor[2]);
        }
        let standing = r.status == GroupRouteStatus::Arrived;
        left |= !standing;
        arrived = left && standing;
        if arrived {
            break;
        }
    }
    assert!(arrived, "{:?}", route(&engine, unit));
    assert!(
        closed_at.is_some_and(|z| z < 52.0),
        "the frame reaches its anchor at z = {closed_at:?}"
    );
}

#[test]
fn a_deep_block_turning_beside_a_pillar_never_crosses_it() {
    // 80 members, 45 m deep. The rear file spacing is 2 degrees of arc about the anchor, and the
    // one-cell pillar lies on that arc between two headings 2 degrees apart, clear of both poses.
    // A 96 m floor, so the turn about the block's centre stays on it too.
    let mut engine = engine_over(
        &[
            block([48.0, -0.5, 32.0], [48.0, 0.5, 32.0]),
            wall(15.0, 54.0, 16.0, 55.0),
        ],
        96,
        64,
    );
    let mut formation = crate::formation::block(5);
    formation.spacing = [1.5714, 3.0];
    let (unit, members) = spawn_formed(
        engine.world_mut(),
        [60.5, 0.0, 48.5],
        formation,
        serde_json::json!({
            "goal": { "at": [60.5, 0.0, 58.5] },
            "speed": 3.0,
            "facing_deg": 90.0,
        }),
        80,
        4.0,
    );
    assert!(walk_until_arrived(&mut engine, unit, 3000, |_, _| {}));
    assert_slots_walkable(&engine, unit);
    turn_and_settle(&mut engine, unit, &members, |engine| {
        assert_slots_walkable(engine, unit);
    });
    assert_eq!(formation_state(&engine, unit).heading_deg, 90.0);
}

#[test]
fn an_arrival_turn_tests_each_heading_it_takes() {
    // The deep block turns 90.375 degrees at 0.75 a tick. The one-cell pillar is clipped by headings
    // the block takes (22.5 degrees and on) and by none counted back from the final one.
    let mut engine = engine_over(
        &[
            block([48.0, -0.5, 32.0], [48.0, 0.5, 32.0]),
            wall(44.0, 23.0, 45.0, 24.0),
        ],
        96,
        64,
    );
    let mut formation = crate::formation::block(5);
    formation.spacing = [1.5714, 3.0];
    let (unit, members) = spawn_formed(
        engine.world_mut(),
        [60.5, 0.0, 48.5],
        formation,
        serde_json::json!({
            "goal": { "at": [60.5, 0.0, 58.5] },
            "speed": 3.0,
            "facing_deg": 90.375,
        }),
        80,
        4.0,
    );
    assert!(walk_until_arrived(&mut engine, unit, 3000, |_, _| {}));
    let mut on_anchor_ticks = 0;
    turn_and_settle(&mut engine, unit, &members, |engine| {
        let state = formation_state(engine, unit);
        if planar(state.origin, route(engine, unit).anchor) < 0.01 {
            on_anchor_ticks += u32::from(state.heading_deg > 0.0);
        } else {
            assert_eq!(
                on_anchor_ticks, 0,
                "the turn switches pivots at heading {}",
                state.heading_deg
            );
        }
    });
    assert_eq!(formation_state(&engine, unit).heading_deg, 90.375);
}

/// No slot of `unit` stands on a node an `interact` blocker stops at.
fn assert_slots_off_stops(engine: &Engine, unit: EntityId) {
    let grid = nav(engine).grid().unwrap();
    for s in 0..formation_state(engine, unit).slots.len() {
        let p = formation_slot_world(engine.world(), unit, s as u32).unwrap();
        assert!(
            grid.node_at(p).and_then(|n| grid.stop_tag(n)).is_none(),
            "slot {s} at {p:?} stands in a closed door: {:?}",
            route(engine, unit)
        );
    }
}

#[test]
fn an_arrival_turn_never_sweeps_through_an_interact_door() {
    let mut engine = engine_with(&[floor()]);
    // On the rear corner's way round the anchor from south to east of it.
    let door = spawn_blocker(engine.world_mut(), [36.5, 0.5, 35.5], [0.4, 1.5, 0.4]);
    engine
        .world_mut()
        .get_mut::<NavBlocker>(door)
        .unwrap()
        .unwrap()
        .mode = ludion_engine::components::NavBlockerMode::Interact;
    let (unit, members) = spawn_formed(
        engine.world_mut(),
        [32.0, 0.0, 14.0],
        crate::formation::block(5),
        serde_json::json!({
            "goal": { "at": [32.0, 0.0, 40.0] },
            "speed": 3.0,
            "facing_deg": 270.0,
        }),
        25,
        4.0,
    );
    assert!(walk_until_arrived(&mut engine, unit, 3000, |_, _| {}));
    let grid = nav(&engine).grid().unwrap();
    let under = grid.node_at([36.5, 0.0, 35.5]).unwrap();
    assert!(grid.stop_tag(under).is_some(), "the door marks no stop");
    assert_slots_off_stops(&engine, unit);
    turn_and_settle(&mut engine, unit, &members, |engine| {
        assert_slots_off_stops(engine, unit);
    });
    assert_eq!(formation_state(&engine, unit).heading_deg, 270.0);
}

/// Every slot of `unit` has a floor at most one nav step below it.
fn assert_slots_on_floor(engine: &Engine, unit: EntityId) {
    let grid = nav(engine).grid().unwrap();
    for s in 0..formation_state(engine, unit).slots.len() {
        let p = formation_slot_world(engine.world(), unit, s as u32).unwrap();
        assert!(
            grid.node_at(p)
                .is_some_and(|n| p[1] - grid.node_pos(n)[1] <= grid.params().max_step),
            "slot {s} at {p:?} hangs over a drop: {:?}",
            route(engine, unit)
        );
    }
}

#[test]
fn an_arrival_turn_at_a_ledge_keeps_its_slots_on_its_floor() {
    // A 2 m platform over `x 22..37`, with the unit near its east edge: the turn about the anchor
    // hangs the rear ranks over it, the turn about the block's centre stays on it.
    let mut engine = engine_with(&[floor(), block([29.5, 1.0, 27.0], [7.5, 1.0, 21.0])]);
    let (unit, members) = spawn_formed(
        engine.world_mut(),
        [32.0, 2.0, 14.0],
        crate::formation::block(5),
        serde_json::json!({
            "goal": { "at": [32.0, 2.0, 40.0] },
            "speed": 3.0,
            "facing_deg": 270.0,
        }),
        25,
        4.0,
    );
    for &m in &members {
        let p = position(&engine, m);
        teleport(&mut engine, m, [p[0], 2.0, p[2]]);
    }
    assert!(walk_until_arrived(&mut engine, unit, 3000, |_, _| {}));
    assert!((route(&engine, unit).anchor[1] - 2.0).abs() < 0.1);
    assert_slots_on_floor(&engine, unit);
    turn_and_settle(&mut engine, unit, &members, |engine| {
        assert_slots_on_floor(engine, unit);
    });
    assert_eq!(formation_state(&engine, unit).heading_deg, 270.0);
}

/// A 10×10 block arrived on the open floor and turning 90° about its anchor at 45°/s, from the
/// tick it arrives.
fn turning_block() -> (Engine, EntityId, Vec<EntityId>) {
    let mut engine = engine_with(&[floor()]);
    let mut formation = crate::formation::block(10);
    formation.turn.rate_deg_s = 45.0;
    let (unit, members) = spawn_formed(
        engine.world_mut(),
        [32.0, 0.0, 34.0],
        formation,
        serde_json::json!({
            "goal": { "at": [32.0, 0.0, 44.0] },
            "speed": 3.0,
            "facing_deg": 90.0,
        }),
        100,
        4.0,
    );
    assert!(walk_until_arrived(&mut engine, unit, 3000, |_, _| {}));
    (engine, unit, members)
}

fn off_anchor(engine: &Engine, unit: EntityId) -> f32 {
    planar(
        formation_state(engine, unit).origin,
        route(engine, unit).anchor,
    )
}

#[test]
fn an_arrival_turn_restored_mid_turn_continues_the_same_trace() {
    let run = || {
        // Halfway through the 120 ticks of the turn, then on past its end and the members' settle.
        let (split, rest) = (60, 600);
        let (mut live, unit, _) = turning_block();
        trace(&mut live, split);
        let state = formation_state(&live, unit);
        assert!(off_anchor(&live, unit) < 0.01 && state.heading_deg < 90.0);
        let snapshot = snapshot_of(&mut live);
        let whole = trace(&mut live, rest);
        assert!(off_anchor(&live, unit) < 0.01);
        assert_eq!(formation_state(&live, unit).heading_deg, 90.0);

        let mut restored = engine_with(&[floor()]);
        restored
            .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
            .expect("restores");
        assert_eq!(
            trace(&mut restored, rest),
            whole,
            "the restored run matches"
        );
        whole
    };
    assert_eq!(par::with_threads(1, run), par::with_threads(8, run));
}

#[test]
fn a_blocker_dropped_into_a_turns_sweep_stops_the_anchor_pivot() {
    let run = || {
        let (mut engine, unit, _) = turning_block();
        for _ in 0..40 {
            engine.advance_live();
        }
        assert!(off_anchor(&engine, unit) < 0.01);
        assert_slots_walkable(&engine, unit);
        // The leading rear corner, about 14 m from the anchor, passes here at about 70° of the turn;
        // it stands at about 30° now.
        let anchor = route(&engine, unit).anchor;
        let state = formation_state(&engine, unit);
        let corner = state
            .slots
            .iter()
            .map(|s| s.offset)
            .filter(|o| o[0] < 0.0)
            .max_by(|a, b| (a[0] * a[0] + a[1] * a[1]).total_cmp(&(b[0] * b[0] + b[1] * b[1])))
            .unwrap();
        let (sin, cos) = ludion_core::math::sin_cos(70.0f32.to_radians());
        let at = [
            anchor[0] + corner[0] * cos + corner[1] * sin,
            0.5,
            anchor[2] - corner[0] * sin + corner[1] * cos,
        ];
        for s in 0..state.slots.len() {
            let p = formation_slot_world(engine.world(), unit, s as u32).unwrap();
            assert!(
                planar(p, at) > 1.5,
                "slot {s} at {p:?} is on the blocker {at:?}"
            );
        }
        spawn_blocker(engine.world_mut(), at, [0.6, 1.5, 0.6]);
        let mut left = None;
        for tick in 0..200 {
            engine.advance_live();
            assert_slots_walkable(&engine, unit);
            if off_anchor(&engine, unit) > 0.01 {
                left.get_or_insert(tick);
            }
        }
        assert!(
            left.is_some_and(|tick| tick <= 1),
            "the frame leaves its anchor at tick {left:?} after the blocker"
        );
        assert_eq!(formation_state(&engine, unit).heading_deg, 90.0);
        trace(&mut engine, 1)
    };
    assert_eq!(par::with_threads(1, run), par::with_threads(8, run));
}

/// The slots of `unit` a walk of the grid from its anchor does not reach, or that end on a `Stop` or
/// `Block` node.
fn slots_without_room(engine: &Engine, unit: EntityId) -> usize {
    let grid = nav(engine).grid().unwrap();
    let anchor = route(engine, unit).anchor;
    let from = ludion_nav::floor_node(grid, anchor)
        .or_else(|| grid.node_at(anchor))
        .expect("the anchor stands on a floor");
    (0..formation_state(engine, unit).slots.len())
        .filter(|&s| {
            let p = formation_slot_world(engine.world(), unit, s as u32).unwrap();
            !ludion_nav::line_node_from(grid, from, anchor, p).is_some_and(|n| {
                matches!(
                    grid.mark(n),
                    ludion_nav::NodeMark::None | ludion_nav::NodeMark::Cost(_)
                )
            })
        })
        .count()
}

/// Moves the slot frame `by` metres east of where it stands relative to its anchor.
fn shift_frame(engine: &mut Engine, unit: EntityId, by: f32) {
    engine
        .world_mut()
        .get_mut::<FormationState>(unit)
        .unwrap()
        .unwrap()
        .origin[0] += by;
}

#[test]
fn an_offset_block_in_a_corridor_shrinks_its_offset() {
    // A 9 m corridor over `z 20..56`, wide enough to be no span. The frame is written 3 m east of
    // its anchor inside it, which puts the east file in the wall.
    let mut engine = engine_with(&[
        floor(),
        wall(0.0, 20.0, 28.0, 56.0),
        wall(37.0, 20.0, 64.0, 56.0),
    ]);
    let (unit, members) = spawn_formed(
        engine.world_mut(),
        [32.5, 0.0, 10.0],
        crate::formation::block(5),
        // No cohesion gate: members cannot reach the slots in the wall.
        serde_json::json!({
            "goal": { "at": [32.5, 0.0, 60.0] },
            "speed": 3.0,
            "cohesion": 0.0,
        }),
        25,
        4.0,
    );
    for _ in 0..3000 {
        engine.advance_live();
        if has_route(&engine, unit) && route(&engine, unit).anchor[2] >= 28.0 {
            break;
        }
    }
    assert!(
        route(&engine, unit)
            .chokepoints
            .iter()
            .all(|c| c.phase == ChokepointPhase::Ahead)
    );
    shift_frame(&mut engine, unit, 3.0);
    let off = |engine: &Engine| {
        planar(
            formation_state(engine, unit).origin,
            route(engine, unit).anchor,
        )
    };
    let mut was = off(&engine);
    let mut blocked = slots_without_room(&engine, unit);
    assert!(was > 2.9 && blocked >= 1, "{was} m off, {blocked} blocked");

    let mut pace = Pace::of(&engine, unit, &members);
    for tick in 0..300 {
        engine.advance_live();
        pace.check(&engine, unit, &members);
        let now = slots_without_room(&engine, unit);
        assert!(
            now <= blocked,
            "tick {tick}: {now} slots without room, {blocked} before"
        );
        blocked = now;
        if tick == 120 {
            assert!(
                off(&engine) < was,
                "the offset stays {was} m: {:?}",
                route(&engine, unit)
            );
            was = off(&engine);
        }
    }
    assert!(off(&engine) < 0.01, "{} m off the anchor", off(&engine));
}

#[test]
fn an_offset_frame_on_a_span_closes_without_leaving_the_deck() {
    // 8 members in the narrowed column, so the whole block stands on the deck when its frame is written 2.5 m east.
    let mut engine = engine_with(&long_bridges());
    let (unit, members) = crosser(&mut engine, SOUTH, NORTH, five_files(), 8, 0);
    for _ in 0..3000 {
        engine.advance_live();
        if has_route(&engine, unit) && route(&engine, unit).anchor[2] >= 31.0 {
            break;
        }
    }
    assert!(occupies(&route(&engine, unit)).is_some());
    shift_frame(&mut engine, unit, 2.5);
    // Beside the deck, over the water.
    let over_water = |engine: &Engine| {
        (0..formation_state(engine, unit).slots.len())
            .filter(|&s| {
                let p = formation_slot_world(engine.world(), unit, s as u32).unwrap();
                (26.0..=38.0).contains(&p[2]) && !on_west_deck(p)
            })
            .count()
    };
    let off = |engine: &Engine| {
        planar(
            formation_state(engine, unit).origin,
            route(engine, unit).anchor,
        )
    };
    let was = off(&engine);
    let mut wet = over_water(&engine);
    assert!(wet >= 1, "no slot is off the deck");

    let mut pace = Pace::of(&engine, unit, &members);
    let mut on_span = off(&engine);
    for tick in 0..600 {
        engine.advance_live();
        pace.check(&engine, unit, &members);
        let now = over_water(&engine);
        assert!(
            now <= wet,
            "tick {tick}: {now} slots off the deck, {wet} before"
        );
        wet = now;
        if on_west_deck(route(&engine, unit).anchor) {
            on_span = off(&engine);
        }
    }
    assert!(
        on_span < was - 1.0,
        "the offset is {on_span} m at the span's end, {was} m when written"
    );
}

#[test]
fn a_unit_spawned_facing_away_from_its_route_arrives_on_its_goal() {
    let mut engine = engine_with(&[floor()]);
    let goal = [32.0, 0.0, 10.0];
    let (unit, members) = spawn_formed(
        engine.world_mut(),
        [32.0, 0.0, 44.0],
        crate::formation::block(5),
        serde_json::json!({ "goal": { "at": goal }, "speed": 3.0 }),
        25,
        4.0,
    );
    let (mut heading, mut about_faces, mut walked) = (0.0f32, 0, 0);
    let arrived = walk_until_arrived(&mut engine, unit, 3000, |engine, r| {
        let state = formation_state(engine, unit);
        let turn = (state.heading_deg - heading).rem_euclid(360.0);
        heading = state.heading_deg;
        // On the about-face tick the frame leads: the route takes its anchor the tick after.
        if turn.min(360.0 - turn) > 135.0 {
            about_faces += 1;
        } else if r.status == GroupRouteStatus::Following {
            assert_frame_on_anchor(&state, r);
            walked += 1;
        }
    });
    assert!(arrived, "{:?}", route(&engine, unit));
    assert_eq!(about_faces, 1);
    assert!(walked > 100);
    assert!(settle(&mut engine, &members, 1200, |_| {}));
    let done = route(&engine, unit);
    assert!(
        planar(done.anchor, goal) < 0.75,
        "the unit arrives at {:?}, its goal at {goal:?}",
        done.anchor
    );
}

#[test]
fn a_unit_following_a_routed_unit_goes_to_its_anchor_not_its_transform() {
    let mut engine = engine_with(&[floor()]);
    let (a, _) = spawn_formed(
        engine.world_mut(),
        [10.0, 0.0, 10.0],
        crate::formation::block(3),
        serde_json::json!({ "goal": { "at": [10.0, 0.0, 50.0] }, "speed": 3.0 }),
        9,
        4.0,
    );
    let (b, _) = spawn_formed(
        engine.world_mut(),
        [30.0, 0.0, 10.0],
        crate::formation::block(3),
        serde_json::json!({
            "goal": { "entity": { "index": a.index(), "generation": a.generation() } },
            "speed": 3.0,
            "stop_distance": 4.0,
        }),
        9,
        4.0,
    );
    assert!(run_until_arrived(&mut engine, &[a, b], 4000, |_| {}));
    let (leader, follower) = (route(&engine, a).anchor, route(&engine, b).anchor);
    assert!(
        planar(follower, leader) < 4.0 + 1.0,
        "the follower stands at {follower:?}, the unit it follows at {leader:?}"
    );
}

fn assert_slots_walkable(engine: &Engine, unit: EntityId) {
    let grid = nav(engine).grid().unwrap();
    for s in 0..formation_state(engine, unit).slots.len() {
        let p = formation_slot_world(engine.world(), unit, s as u32).unwrap();
        assert!(
            grid.node_at(p)
                .is_some_and(|n| grid.mark(n) != ludion_nav::NodeMark::Block),
            "slot {s} at {p:?} is not walkable: {:?}",
            route(engine, unit)
        );
    }
}

/// Asserts that every slot of `unit` lies less than `limit` metres from walkable ground.
fn assert_slots_overhang_under(engine: &Engine, unit: EntityId, limit: f32) {
    let grid = nav(engine).grid().unwrap();
    let walkable = |p: [f32; 3]| {
        grid.node_at(p)
            .is_some_and(|n| grid.mark(n) != ludion_nav::NodeMark::Block)
    };
    for s in 0..formation_state(engine, unit).slots.len() {
        let p = formation_slot_world(engine.world(), unit, s as u32).unwrap();
        let near = walkable(p)
            || (1..(limit * 100.0) as u32).any(|cm| {
                (0..360).any(|deg| {
                    let (sin, cos) = ludion_core::math::sin_cos((deg as f32).to_radians());
                    let d = cm as f32 * 0.01;
                    walkable([p[0] + d * cos, p[1], p[2] + d * sin])
                })
            });
        assert!(
            near,
            "slot {s} at {p:?} overhangs walkable ground by {limit} m or more: {:?}",
            route(engine, unit)
        );
    }
}

/// Walks `unit`, whose stretch is too short to stand its about-faced block on, until arrived. Asserts
/// that it about-faces exactly once without moving its anchor, that the frame then only closes its
/// offset from the anchor while `following` and that its slots stay walkable from the about-face on;
/// `each` sees every tick.
fn walks_with_one_about_face(
    engine: &mut Engine,
    unit: EntityId,
    mut each: impl FnMut(&mut Engine, &NavGroupRoute),
) {
    let (mut frame, mut route_heading) = (None::<f32>, None::<f32>);
    let mut offset = [0.0f32; 3];
    let mut about_faces = 0;
    let gap = |a: f32, b: f32| {
        let turn = (a - b).rem_euclid(360.0);
        turn.min(360.0 - turn)
    };
    let arrived = walk_until_arrived(engine, unit, 3000, |engine, r| {
        each(engine, r);
        let state = formation_state(engine, unit);
        let turned = frame.is_some_and(|h| gap(state.heading_deg, h) > 135.0);
        frame = Some(state.heading_deg);
        let off = [0, 1, 2].map(|i| state.origin[i] - r.anchor[i]);
        if turned {
            about_faces += 1;
            offset = off;
            assert_eq!(state.anchor, r.anchor, "the about-face moves no anchor");
        } else if about_faces > 0 && r.status == GroupRouteStatus::Following {
            let none = [0.0f32; 3];
            let (was, now) = (planar(offset, none), planar(off, none));
            let aside = (off[0] * offset[2] - off[2] * offset[0]).abs() / was.max(0.01);
            assert!(
                now <= was + 1e-4 && aside < 0.01,
                "the frame's offset from its anchor drifts from {offset:?} to {off:?}: {r:?}"
            );
            offset = off;
        }
        if about_faces > 0 {
            assert_slots_walkable(engine, unit);
            if let Some(h) = route_heading {
                assert!(
                    gap(r.heading_deg, h) <= 135.0,
                    "the route heading jumps from {h} to {}: {r:?}",
                    r.heading_deg
                );
            }
            route_heading = Some(r.heading_deg);
        }
    });
    assert!(arrived, "{:?}", route(engine, unit));
    assert_eq!(about_faces, 1);
}

#[test]
fn a_starting_about_face_stops_at_the_first_waypoint() {
    // The route leaves south past the wall's corner some 3 m on, then turns east.
    let mut engine = engine_with(&[floor(), wall(18.0, 20.0, 44.0, 64.0)]);
    let (unit, members) = spawn_formed(
        engine.world_mut(),
        // West enough that the block starts clear of the wall.
        [15.5, 0.0, 23.0],
        crate::formation::block(5),
        serde_json::json!({ "goal": { "at": [40.0, 0.0, 17.0] }, "speed": 3.0 }),
        25,
        4.0,
    );
    for (i, &m) in members.iter().enumerate() {
        let (file, rank) = ((i % 5) as f32, (i / 5) as f32);
        teleport(&mut engine, m, [15.5 - file * 1.5, 0.0, 21.0 - rank * 1.5]);
    }
    walks_with_one_about_face(&mut engine, unit, |engine, r| {
        let grid = nav(engine).grid().unwrap();
        assert!(
            grid.node_at(r.anchor).is_some(),
            "the anchor is off the walkable grid: {r:?}"
        );
    });
}

/// The west bridge's deck.
fn on_west_deck(p: [f32; 3]) -> bool {
    (13.0..=19.0).contains(&p[0]) && (26.0..=38.0).contains(&p[2])
}

#[test]
fn a_starting_about_face_never_moves_the_anchor_onto_a_held_span() {
    let mut engine = engine_with(&long_bridges());
    let (holder, _) = crosser(&mut engine, NORTH, SOUTH, five_files(), 10, 0);
    let mut ticks = 0;
    while !has_route(&engine, holder) || occupies(&route(&engine, holder)).is_none() {
        engine.advance_live();
        ticks += 1;
        assert!(ticks < 1500, "the holder enters the span");
    }
    let mut formation = crate::formation::formation_of(five_files());
    formation.facing_deg = 180.0;
    // A short setback: the unit starts out walking, not yet asking for the span.
    let (unit, _) = spawn_formed(
        engine.world_mut(),
        [16.0, 0.0, 19.0],
        formation,
        // The goal stops short of NORTH, so the offset the frame keeps stays on the floor.
        serde_json::json!({ "goal": { "at": [16.0, 0.0, 54.0] }, "speed": 3.0, "queue_setback": 1.0 }),
        25,
        4.0,
    );
    // Placed facing south before it has a route, so the route's first step is an about-face.
    let group = engine
        .world_mut()
        .remove::<NavGroup>(unit)
        .unwrap()
        .unwrap();
    engine.advance_live();
    assert_eq!(formation_state(&engine, unit).heading_deg, 180.0);
    engine.world_mut().insert(unit, group).unwrap();
    let mut queued = false;
    walks_with_one_about_face(&mut engine, unit, |engine, r| {
        queued |= r.status == GroupRouteStatus::Queued;
        if let Some(record) = west(r).filter(|c| !c.granted) {
            assert!(
                record.phase == ChokepointPhase::Ahead && !on_west_deck(r.anchor),
                "ungranted, yet on the span: {r:?}"
            );
            assert_slots_walkable(engine, unit);
            for s in 0..formation_state(engine, unit).slots.len() {
                let p = formation_slot_world(engine.world(), unit, s as u32).unwrap();
                // The deck starts at `z = 26`. The about-face's centroid pin overhangs it; closing
                // the offset keeps that under half a metre.
                assert!(
                    !on_west_deck(p) || p[2] <= 26.5,
                    "ungranted, yet slot {s} at {p:?} is over 0.5 m onto the span: {r:?}"
                );
            }
        }
    });
    assert!(queued, "the unit waits for the holder");
    assert!(route(&engine, unit).anchor[2] > 38.0, "the unit crosses");
}

#[test]
fn a_starting_about_face_against_a_wall_keeps_its_slots_walkable() {
    let mut engine = engine_with(&[floor(), wall(20.0, 30.0, 44.0, 32.0)]);
    let (unit, _) = spawn_formed(
        engine.world_mut(),
        [32.5, 0.0, 29.5],
        crate::formation::block(5),
        serde_json::json!({ "goal": { "at": [32.5, 0.0, 28.5] }, "speed": 3.0 }),
        25,
        4.0,
    );
    // Placed facing the wall before it has a route.
    let group = engine
        .world_mut()
        .remove::<NavGroup>(unit)
        .unwrap()
        .unwrap();
    engine.advance_live();
    engine.world_mut().insert(unit, group).unwrap();
    let mut about_faced = false;
    for _ in 0..600 {
        engine.advance_live();
        about_faced |= formation_state(&engine, unit).heading_deg == 180.0;
        if about_faced {
            assert_slots_walkable(&engine, unit);
        }
    }
    assert!(about_faced);
    assert_eq!(status(&engine, unit), GroupRouteStatus::Arrived);
}

#[test]
fn a_starting_about_face_stops_at_the_queue_setback_of_a_held_span() {
    let mut engine = engine_with(&long_bridges());
    let (holder, _) = crosser(&mut engine, NORTH, SOUTH, five_files(), 10, 0);
    let mut ticks = 0;
    while !has_route(&engine, holder) || occupies(&route(&engine, holder)).is_none() {
        engine.advance_live();
        ticks += 1;
        assert!(ticks < 1500, "the holder enters the span");
    }
    let mut formation = crate::formation::formation_of(five_files());
    formation.facing_deg = 180.0;
    // Some 13 m short of the entry, so the about-faced block's front would stand 7.5 m short of it.
    let (unit, _) = spawn_formed(
        engine.world_mut(),
        [16.0, 0.0, 9.5],
        formation,
        serde_json::json!({ "goal": { "at": NORTH }, "speed": 3.0 }),
        25,
        4.0,
    );
    let group = engine
        .world_mut()
        .remove::<NavGroup>(unit)
        .unwrap()
        .unwrap();
    assert_eq!(group.queue_setback, QUEUE_SETBACK);
    engine.advance_live();
    assert_eq!(formation_state(&engine, unit).heading_deg, 180.0);
    engine.world_mut().insert(unit, group).unwrap();
    let (mut about_faced, mut queued) = (false, false);
    let arrived = walk_until_arrived(&mut engine, unit, 3000, |engine, r| {
        about_faced |= formation_state(engine, unit).heading_deg == 0.0;
        queued |= r.status == GroupRouteStatus::Queued;
        if let Some(record) = west(r).filter(|c| !c.granted) {
            let short = planar(r.anchor, record.enter_at);
            assert!(
                short >= QUEUE_SETBACK - 0.05,
                "ungranted, yet {short} m short of the entry: {r:?}"
            );
        }
    });
    assert!(arrived, "{:?}", route(&engine, unit));
    assert!(about_faced && queued);
}

#[test]
fn a_block_crossing_a_bridge_at_an_angle_stays_on_its_anchor_mid_span() {
    let mut engine = engine_with(&long_bridges());
    let (unit, members) = spawn_formed(
        engine.world_mut(),
        // Far enough north that the members spawned behind it stand on the floor.
        [44.0, 0.0, 10.0],
        crate::formation::block(5),
        serde_json::json!({ "goal": { "at": [8.0, 0.0, 60.0] }, "speed": 3.0 }),
        25,
        4.0,
    );
    let mut first: Option<f32> = None;
    let (mut bent, mut worst) = (0.0f32, 0.0f32);
    let (mut spanned, mut narrowed) = (false, false);
    let arrived = walk_until_arrived(&mut engine, unit, 4000, |engine, r| {
        let state = formation_state(engine, unit);
        let off = planar(state.origin, r.anchor);
        if state.layout.is_some() {
            if on_west_deck(r.anchor) {
                assert_slots_walkable(engine, unit);
            } else {
                // A regression bound for the open overhang item, not the contract.
                assert_slots_overhang_under(engine, unit, 1.5);
            }
        }
        narrowed |= r.narrow_files.is_some();
        let from = *first.get_or_insert(r.heading_deg);
        if on_west_deck(r.anchor) {
            spanned = true;
            assert!(off < 0.75, "{off} m off the anchor on the span: {r:?}");
        } else if !spanned {
            let change = (r.heading_deg - from).rem_euclid(360.0);
            bent = bent.max(change.min(360.0 - change));
        }
        if r.status == GroupRouteStatus::Following {
            worst = worst.max(off);
        }
    });
    assert!(arrived, "{:?}", route(&engine, unit));
    assert!(spanned && narrowed);
    assert!(
        bent > 30.0,
        "the route bent only {bent} degrees before the span"
    );
    assert!(worst < 0.75, "the frame strays {worst} m from the anchor");
    assert!(settle(&mut engine, &members, 1200, |_| {}));
}

#[test]
fn a_unit_arrived_on_a_span_turns_without_moving_its_anchor_off_it() {
    let mut engine = engine_with(&long_bridges());
    let (unit, _) = spawn_formed(
        engine.world_mut(),
        SOUTH,
        crate::formation::block(5),
        serde_json::json!({
            "goal": { "at": [16.0, 0.0, 32.0] },
            "speed": 3.0,
            "facing_deg": 90.0,
        }),
        50,
        4.0,
    );
    assert!(walk_until_arrived(&mut engine, unit, 3000, |_, _| {}));
    let phase = occupies(&route(&engine, unit))
        .expect("the unit arrives holding the span")
        .phase;
    for _ in 0..400 {
        engine.advance_live();
        let r = route(&engine, unit);
        assert_eq!(west(&r).map(|c| c.phase), Some(phase), "{r:?}");
        assert!(on_west_deck(r.anchor), "the anchor left the span: {r:?}");
    }
    assert_eq!(formation_state(&engine, unit).heading_deg, 90.0);
}

#[test]
fn a_route_walks_on_when_its_formation_state_goes_stale() {
    let mut engine = engine_with(&[floor()]);
    let start = [32.0, 0.0, 44.0];
    let (unit, _) = spawn_formed(
        engine.world_mut(),
        start,
        crate::formation::block(5),
        serde_json::json!({ "goal": { "at": [32.0, 0.0, 10.0] }, "speed": 3.0 }),
        25,
        4.0,
    );
    engine.advance_live();
    assert!(
        engine
            .world()
            .get::<FormationState>(unit)
            .unwrap()
            .is_some()
    );
    engine.world_mut().remove::<Group>(unit).unwrap();
    for _ in 0..300 {
        engine.advance_live();
    }
    let r = route(&engine, unit);
    assert!(
        planar(r.anchor, start) > 5.0,
        "the unit never leaves: {r:?}"
    );
}

/// A unit routed north along `x = 32` to `z = 40` past a wall at `x 36..38`, `z 16..52`, settled.
fn settled_by_a_wall() -> (Engine, EntityId, Vec<EntityId>) {
    let mut engine = engine_with(&[floor(), wall(36.0, 16.0, 38.0, 52.0)]);
    let (unit, members) = spawn_formed(
        engine.world_mut(),
        [32.0, 0.0, 12.0],
        crate::formation::block(3),
        serde_json::json!({ "goal": { "at": [32.0, 0.0, 40.0] }, "speed": 3.0 }),
        9,
        4.0,
    );
    assert!(walk_until_arrived(&mut engine, unit, 2000, |_, _| {}));
    assert!(settle(&mut engine, &members, 1200, |_| {}));
    (engine, unit, members)
}

#[test]
fn a_member_knocked_behind_a_wall_rejoins_and_returns_to_its_slot() {
    let (mut engine, _, members) = settled_by_a_wall();
    let knocked = members[4];
    teleport(&mut engine, knocked, [41.0, 0.0, 34.0]);
    let mut rejoined = false;
    assert!(settle(&mut engine, &members, 1500, |engine| {
        rejoined |= slot(engine, knocked).status == SlotStatus::Rejoining;
    }));
    assert!(rejoined, "it walked a rejoin route");
    assert_eq!(reported(&engine, code::FORMATION_MEMBER_STRANDED), 0);
}

#[test]
fn a_rejoin_beyond_the_window_rect_goes_through_the_coarse_search() {
    // A wall over x 0..58 at z 28..30: the way round is far east of the member and the unit.
    let mut engine = engine_with(&[floor(), wall(0.0, 28.0, 58.0, 30.0)]);
    let (unit, members) = spawn_formed(
        engine.world_mut(),
        [8.0, 0.0, 6.0],
        crate::formation::block(3),
        serde_json::json!({ "goal": { "at": [8.0, 0.0, 22.0] }, "speed": 3.0 }),
        9,
        4.0,
    );
    assert!(walk_until_arrived(&mut engine, unit, 2000, |_, _| {}));
    assert!(settle(&mut engine, &members, 1200, |_| {}));
    let knocked = members[4];
    teleport(&mut engine, knocked, [8.0, 0.0, 34.0]);
    // The rect around both ends grown by a sector stops at x = 25.
    let mut beyond = false;
    assert!(settle(&mut engine, &members, 3000, |engine| {
        beyond |= slot(engine, knocked).rejoin.iter().any(|p| p[0] > 25.0);
    }));
    assert!(beyond, "the rejoin route reaches past the window rect");
}

#[test]
fn a_member_in_a_walled_pocket_stands_stranded_and_reports_once() {
    let mut blocks = vec![floor(), wall(36.0, 16.0, 38.0, 52.0)];
    blocks.push(wall(48.0, 48.0, 64.0, 50.0));
    blocks.push(wall(48.0, 62.0, 64.0, 64.0));
    blocks.push(wall(48.0, 50.0, 50.0, 62.0));
    blocks.push(wall(62.0, 50.0, 64.0, 62.0));
    let mut engine = engine_with(&blocks);
    let (unit, members) = spawn_formed(
        engine.world_mut(),
        [32.0, 0.0, 12.0],
        crate::formation::block(3),
        serde_json::json!({ "goal": { "at": [32.0, 0.0, 40.0] }, "speed": 3.0 }),
        9,
        4.0,
    );
    assert!(walk_until_arrived(&mut engine, unit, 2000, |_, _| {}));
    let pocketed = members[4];
    teleport(&mut engine, pocketed, [56.0, 0.0, 56.0]);
    for _ in 0..120 {
        engine.advance_live();
    }
    assert_eq!(slot(&engine, pocketed).status, SlotStatus::Stranded);
    assert_eq!(reported(&engine, code::FORMATION_MEMBER_STRANDED), 1);
}

#[test]
fn a_lost_goal_retargeted_in_the_same_cell_plans_again() {
    let mut engine = engine_with(&[floor()]);
    let world = engine.world_mut();
    let spawn_at = |world: &mut World, at: [f32; 3]| {
        let id = world.spawn();
        world
            .insert(
                id,
                Transform {
                    translation: at,
                    ..Transform::default()
                },
            )
            .unwrap();
        id
    };
    let target = spawn_at(world, [40.2, 0.0, 40.2]);
    let unit = spawn_at(world, [8.0, 0.0, 8.0]);
    let group = serde_json::json!({
        "goal": { "entity": { "index": target.index(), "generation": target.generation() } },
    });
    world
        .insert(unit, serde_json::from_value::<NavGroup>(group).unwrap())
        .unwrap();
    for _ in 0..10 {
        engine.advance_live();
    }
    engine.world_mut().despawn(target).unwrap();
    for _ in 0..20 {
        engine.advance_live();
    }
    let stood = route(&engine, unit);
    assert_eq!(stood.status, GroupRouteStatus::Unreachable);
    assert!(stood.goal_lost);
    let next = spawn_at(engine.world_mut(), [40.7, 0.0, 40.7]);
    engine
        .world_mut()
        .get_mut::<NavGroup>(unit)
        .unwrap()
        .unwrap()
        .goal
        .entity = Some(next);
    assert!(walk_until_arrived(&mut engine, unit, 1500, |_, _| {}));
    assert!(!route(&engine, unit).goal_lost);
    assert_eq!(reported(&engine, code::NAV_GROUP_GOAL_LOST), 1);
}

/// Moves every `Formation` unit without a `NavGroup` 1 m along x each tick, back and forth over
/// `x 16..48`, so its slots change cell every tick.
pub(crate) fn unit_shuttle(world: &mut World, _: &ludion_ecs::SystemCtx) {
    let ids: Vec<EntityId> = world
        .query_ids::<(&ludion_engine::components::Formation,)>()
        .map(|(id, _)| id)
        .collect();
    for id in ids {
        if world.has::<NavGroup>(id) {
            continue;
        }
        let t = world.get_mut::<Transform>(id).unwrap().unwrap();
        // The fractional part of z carries the direction: .0 east, .5 west.
        let west = t.translation[2].fract() > 0.25;
        let x = t.translation[0] + if west { -1.0 } else { 1.0 };
        t.translation[0] = x;
        if x >= 48.0 {
            t.translation[2] = t.translation[2].floor() + 0.5;
        } else if x <= 16.0 {
            t.translation[2] = t.translation[2].floor();
        }
    }
}

#[test]
fn goal_routes_are_not_starved_by_member_rejoins() {
    let mut engine = Engine::builder()
        .components(formation::register)
        .nav(NavConfig {
            max_path_requests_per_tick: 8,
            ..config()
        })
        .system(
            "spatial3d_rebuild",
            spatial3d::rebuild::<Transform, TransformHierarchy>,
        )
        .system("nav_update", nav_update)
        .system("unit_shuttle", unit_shuttle)
        .system("formation_step", formation_step)
        .system("nav_steer", nav_steer)
        .system("mover", mover)
        .build()
        .expect("boots");
    // A wall over x 0..60 at z 30..32; the members stand south of it, their slots north.
    engine
        .load_inline_scene(&scene(&[floor(), wall(0.0, 30.0, 60.0, 32.0)]))
        .unwrap();
    let world = engine.world_mut();
    let unit = world.spawn();
    world
        .insert(
            unit,
            Transform {
                translation: [16.0, 0.0, 44.0],
                ..Transform::default()
            },
        )
        .unwrap();
    world.insert(unit, Group::default()).unwrap();
    world.insert(unit, crate::formation::block(6)).unwrap();
    for i in 0..30 {
        let id = world.spawn();
        let at = [
            4.0 + (i % 10) as f32 * 2.0,
            0.0,
            10.0 + (i / 10) as f32 * 2.0,
        ];
        world
            .insert(
                id,
                Transform {
                    translation: at,
                    ..Transform::default()
                },
            )
            .unwrap();
        world
            .insert(
                id,
                GroupMember {
                    group: Some(unit),
                    role: 0,
                },
            )
            .unwrap();
        world.insert(id, member_agent(0.5)).unwrap();
    }
    for _ in 0..10 {
        engine.advance_live();
    }
    let world = engine.world_mut();
    let walkers: Vec<EntityId> = (0..3)
        .map(|k| {
            let id = world.spawn();
            world
                .insert(
                    id,
                    Transform {
                        translation: [40.0 + 4.0 * k as f32, 0.0, 4.0],
                        ..Transform::default()
                    },
                )
                .unwrap();
            world.insert(id, member_agent(4.0)).unwrap();
            world
                .insert(
                    id,
                    NavGoal {
                        at: [40.0 + 4.0 * k as f32, 0.0, 20.0],
                        ..NavGoal::default()
                    },
                )
                .unwrap();
            id
        })
        .collect();
    for _ in 0..2 {
        engine.advance_live();
    }
    for &w in &walkers {
        let r = engine
            .world()
            .get::<ludion_engine::components::NavRoute>(w)
            .unwrap()
            .cloned();
        assert_eq!(
            r.map(|r| r.status),
            Some(ludion_engine::components::NavRouteStatus::Following),
            "{w:?} has a route within 2 ticks"
        );
    }
}

/// The settled unit of [`settled_by_a_wall`] with one member knocked behind the wall.
fn knocked_unit() -> Engine {
    let (mut engine, _, members) = settled_by_a_wall();
    teleport(&mut engine, members[4], [41.0, 0.0, 34.0]);
    engine
}

#[test]
fn rejoins_are_the_same_at_any_thread_count_and_across_a_restore() {
    let one = par::with_threads(1, || trace(&mut knocked_unit(), 120));
    let two = par::with_threads(2, || trace(&mut knocked_unit(), 120));
    let eight = par::with_threads(8, || trace(&mut knocked_unit(), 120));
    assert_eq!(one, two);
    assert_eq!(one, eight);
    let mut first = knocked_unit();
    trace(&mut first, 20);
    assert!(
        first
            .world_mut()
            .query_ids::<(&FormationSlot,)>()
            .any(|(_, (s,))| s.status == SlotStatus::Rejoining),
        "mid-rejoin at the snapshot"
    );
    let snapshot = snapshot_of(&mut first);
    let mut resumed = knocked_unit();
    resumed
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .unwrap();
    assert_eq!(trace(&mut resumed, 100), one[20..]);
}

// ---- Chokepoints: locks, trains, narrowing and reform ----

use ludion_engine::components::{ChokepointPhase, FormationBlock, FormationWedge, RouteChokepoint};
use ludion_engine::formation_gaps;

/// A river over `z 26..38` crossed by two 6 m wide, 12 m long bridges at `x 13..19` and `x 45..51`.
fn long_bridges() -> Vec<Block> {
    vec![
        floor(),
        wall(0.0, 26.0, 13.0, 38.0),
        wall(19.0, 26.0, 45.0, 38.0),
        wall(51.0, 26.0, 64.0, 38.0),
    ]
}

/// The bank side of the west bridge's south and north approaches.
const SOUTH: [f32; 3] = [16.0, 0.0, 6.0];
const NORTH: [f32; 3] = [16.0, 0.0, 60.0];

/// A formed unit of `members` members crossing the long bridges from `at` to `goal`.
fn crosser(
    engine: &mut Engine,
    at: [f32; 3],
    goal: [f32; 3],
    layout: FormationLayout,
    members: usize,
    side: u32,
) -> (EntityId, Vec<EntityId>) {
    spawn_formed(
        engine.world_mut(),
        at,
        crate::formation::formation_of(layout),
        serde_json::json!({ "goal": { "at": goal }, "speed": 3.0, "side": side }),
        members,
        4.0,
    )
}

fn five_files() -> FormationLayout {
    FormationLayout::Block(FormationBlock { files: 5 })
}

/// The route's record of the west bridge (`x` of its id below 32), if any.
fn west(r: &NavGroupRoute) -> Option<&RouteChokepoint> {
    r.chokepoints.iter().find(|c| c.id[0] < 32.0)
}

fn occupies(r: &NavGroupRoute) -> Option<&RouteChokepoint> {
    west(r).filter(|c| c.phase != ChokepointPhase::Ahead)
}

fn status(engine: &Engine, unit: EntityId) -> GroupRouteStatus {
    route(engine, unit).status
}

pub(crate) fn formation_state(engine: &Engine, unit: EntityId) -> FormationState {
    engine
        .world()
        .get::<FormationState>(unit)
        .unwrap()
        .cloned()
        .unwrap()
}

/// Ticks until every unit is `arrived` (at most `limit`), calling `each` after every tick.
pub(crate) fn run_until_arrived(
    engine: &mut Engine,
    units: &[EntityId],
    limit: usize,
    mut each: impl FnMut(&mut Engine),
) -> bool {
    for _ in 0..limit {
        engine.advance_live();
        each(engine);
        if units.iter().all(|&u| {
            engine
                .world()
                .get::<NavGroupRoute>(u)
                .unwrap()
                .is_some_and(|r| r.status == GroupRouteStatus::Arrived)
        }) {
            return true;
        }
    }
    false
}

/// Asserts the route through the west bridge records it as a chokepoint.
fn assert_records_the_bridge(engine: &mut Engine, unit: EntityId) {
    for _ in 0..5 {
        engine.advance_live();
    }
    let r = route(engine, unit);
    let record = west(&r).unwrap_or_else(|| panic!("the route records the west bridge: {r:?}"));
    assert_eq!(record.width, 5.0, "{record:?}");
}

/// Two units of one side meeting at the west bridge from opposite banks.
fn opposite_banks(side_b: u32) -> (Engine, EntityId, EntityId) {
    opposite_banks_on(engine_with(&long_bridges()), side_b)
}

/// [`opposite_banks`] on `engine`, a scene of [`long_bridges`].
fn opposite_banks_on(mut engine: Engine, side_b: u32) -> (Engine, EntityId, EntityId) {
    let (a, _) = crosser(&mut engine, [16.0, 0.0, 10.0], NORTH, five_files(), 10, 0);
    let (b, _) = crosser(
        &mut engine,
        [16.0, 0.0, 62.0],
        SOUTH,
        five_files(),
        10,
        side_b,
    );
    assert_records_the_bridge(&mut engine, a);
    assert_records_the_bridge(&mut engine, b);
    (engine, a, b)
}

#[test]
fn opposite_banks_take_the_bridge_one_direction_at_a_time() {
    let (mut engine, a, b) = opposite_banks(0);
    let mut queued = false;
    let mut nearest = f32::MAX;
    let arrived = run_until_arrived(&mut engine, &[a, b], 8000, |engine| {
        let (ra, rb) = (route(engine, a), route(engine, b));
        if let (Some(ca), Some(cb)) = (occupies(&ra), occupies(&rb)) {
            assert_eq!(
                ca.from_end, cb.from_end,
                "both inside, opposite ways: {ra:?} {rb:?}"
            );
        }
        if rb.status == GroupRouteStatus::Queued {
            queued = true;
            let record = west(&rb).expect("queued for the west bridge");
            let short = planar(rb.anchor, record.enter_at);
            assert!(
                short >= 10.0 - 0.5,
                "queued {short} m short of the entry: {rb:?}"
            );
            nearest = nearest.min(short);
        }
    });
    assert!(queued, "the later unit queues");
    assert!(
        (nearest - 10.0).abs() < 0.5,
        "the queued unit stands about queue_setback short of the entry: {nearest} m"
    );
    assert!(arrived, "{:?} {:?}", route(&engine, a), route(&engine, b));
}

#[test]
fn units_going_the_same_way_train_through() {
    let mut engine = engine_with(&long_bridges());
    let (a, _) = crosser(
        &mut engine,
        [16.0, 0.0, 14.0],
        [16.0, 0.0, 58.0],
        five_files(),
        10,
        0,
    );
    let (b, _) = crosser(
        &mut engine,
        [16.0, 0.0, 6.0],
        [16.0, 0.0, 48.0],
        five_files(),
        10,
        0,
    );
    assert_records_the_bridge(&mut engine, a);
    assert_records_the_bridge(&mut engine, b);
    let mut both = false;
    let arrived = run_until_arrived(&mut engine, &[a, b], 8000, |engine| {
        let (ra, rb) = (route(engine, a), route(engine, b));
        assert_ne!(ra.status, GroupRouteStatus::Queued, "{ra:?}");
        assert_ne!(rb.status, GroupRouteStatus::Queued, "{rb:?}");
        both |= occupies(&ra).is_some() && occupies(&rb).is_some();
    });
    assert!(both, "both units hold the bridge at once");
    assert!(arrived, "{:?} {:?}", route(&engine, a), route(&engine, b));
}

#[test]
fn different_sides_never_queue() {
    let (mut engine, a, b) = opposite_banks(1);
    let (mut a_crossed, mut b_crossed) = (false, false);
    let arrived = run_until_arrived(&mut engine, &[a, b], 8000, |engine| {
        let (ra, rb) = (route(engine, a), route(engine, b));
        assert_ne!(ra.status, GroupRouteStatus::Queued, "{ra:?}");
        assert_ne!(rb.status, GroupRouteStatus::Queued, "{rb:?}");
        a_crossed |= ra.anchor[2] > 38.0;
        b_crossed |= rb.anchor[2] < 26.0;
    });
    assert!(a_crossed && b_crossed, "both anchors cross");
    eprintln!("different sides: both arrived = {arrived}");
}

/// Runs a lone unit over the west bridge, checking its narrowing mid-span and its reform after.
fn narrows_and_reforms(layout: FormationLayout, members: usize) {
    let mut engine = engine_with(&long_bridges());
    let (unit, ids) = crosser(
        &mut engine,
        [16.0, 0.0, 8.0],
        NORTH,
        layout.clone(),
        members,
        0,
    );
    assert_records_the_bridge(&mut engine, unit);
    let mut narrowed = false;
    let mut released = false;
    let arrived = run_until_arrived(&mut engine, &[unit], 6000, |engine| {
        let r = route(engine, unit);
        let state = formation_state(engine, unit);
        if r.chokepoints.is_empty() && narrowed {
            released = true;
        }
        if occupies(&r).is_some_and(|c| c.phase == ChokepointPhase::Inside) {
            assert_eq!(state.width, Some(2), "{r:?}");
            assert_eq!(
                state.layout,
                Some(FormationLayout::Block(FormationBlock { files: 2 }))
            );
            narrowed = true;
        }
    });
    assert!(narrowed && released);
    assert!(arrived, "{:?}", route(&engine, unit));
    assert!(
        settle(&mut engine, &ids, 2000, |_| {}),
        "every member back in its slot"
    );
    let state = formation_state(&engine, unit);
    assert_eq!(state.width, None);
    assert_eq!(state.layout, Some(layout));
}

#[test]
fn a_block_narrows_for_the_bridge_and_reforms_after() {
    narrows_and_reforms(five_files(), 10);
}

#[test]
fn a_wedge_narrows_to_a_block_for_the_bridge_and_reforms_after() {
    narrows_and_reforms(FormationLayout::Wedge(FormationWedge {}), 15);
}

#[test]
fn a_held_gap_survives_the_narrowing() {
    let mut engine = engine_with(&long_bridges());
    let mut f = crate::formation::formation_of(five_files());
    f.fill.paused = true;
    let (unit, ids) = spawn_formed(
        engine.world_mut(),
        [16.0, 0.0, 4.0],
        f,
        serde_json::json!({ "goal": { "at": NORTH }, "speed": 3.0 }),
        10,
        4.0,
    );
    assert_records_the_bridge(&mut engine, unit);
    assert!(
        west(&route(&engine, unit)).is_some_and(|c| c.queued_since.is_none()),
        "before the approach"
    );
    engine.world_mut().remove::<GroupMember>(ids[0]).unwrap();
    engine.advance_live();
    let gaps = formation_gaps(engine.world(), unit);
    assert_eq!(gaps.len(), 1);
    let opened = gaps[0].1;
    let mut narrowed = false;
    for _ in 0..3000 {
        engine.advance_live();
        if formation_state(&engine, unit).width.is_some() {
            narrowed = true;
            let gaps = formation_gaps(engine.world(), unit);
            assert!(
                gaps.iter().any(|g| g.1 == opened),
                "the gap is held: {gaps:?}"
            );
            break;
        }
    }
    assert!(narrowed);
}

/// Runs until `b` is queued while `a` is inside the west bridge.
fn b_queued_behind_a(engine: &mut Engine, a: EntityId, b: EntityId) {
    for _ in 0..4000 {
        engine.advance_live();
        if status(engine, b) == GroupRouteStatus::Queued && occupies(&route(engine, a)).is_some() {
            return;
        }
    }
    panic!(
        "b never queued behind a: {:?} {:?}",
        route(engine, a),
        route(engine, b)
    );
}

#[test]
fn occupancy_beats_an_earlier_stamp() {
    let (mut engine, a, b) = opposite_banks(0);
    b_queued_behind_a(&mut engine, a, b);
    {
        let r = engine
            .world_mut()
            .get_mut::<NavGroupRoute>(b)
            .unwrap()
            .unwrap();
        let record = r.chokepoints.iter_mut().find(|c| c.id[0] < 32.0).unwrap();
        record.queued_since = Some(0);
    }
    let mut released = false;
    for _ in 0..4000 {
        engine.advance_live();
        let held = occupies(&route(&engine, a)).is_some();
        if !held {
            released = true;
            break;
        }
        assert_eq!(
            status(&engine, b),
            GroupRouteStatus::Queued,
            "{:?}",
            route(&engine, b)
        );
        assert_eq!(west(&route(&engine, b)).unwrap().queued_since, Some(0));
    }
    assert!(released, "a releases the bridge");
    assert!(run_until_arrived(&mut engine, &[a, b], 8000, |_| {}));
}

/// A goal on the south bank in another sector than [`SOUTH`]; its route down the bridge keeps to
/// the bridge's centre line, so it records the bridge.
const REPLANNED: [f32; 3] = [24.0, 0.0, 20.0];

#[test]
fn a_replan_keeps_its_queue_place() {
    let (mut engine, a, b) = opposite_banks(0);
    b_queued_behind_a(&mut engine, a, b);
    let stamp = west(&route(&engine, b)).unwrap().queued_since;
    assert!(stamp.is_some());
    let plans = nav(&engine).group_plans();
    engine
        .world_mut()
        .get_mut::<NavGroup>(b)
        .unwrap()
        .unwrap()
        .goal
        .at = Some(REPLANNED);
    engine.advance_live();
    assert_eq!(nav(&engine).group_plans(), plans + 1, "one replan");
    let r = route(&engine, b);
    assert_eq!(r.goal, REPLANNED, "{r:?}");
    assert_eq!(
        west(&r).expect("the route records the bridge").queued_since,
        stamp,
        "{r:?}"
    );
    assert_eq!(r.status, GroupRouteStatus::Queued, "{r:?}");
}

// ---- A bridge closed under the anchor; chokepoint traces ----

/// Walks `unit` north over the west bridge, closes the bridge from half a cell behind the anchor to
/// the north mouth once the anchor is mid-span, and checks the unit backs out and crosses the east
/// bridge with one replan and no `L4402`.
fn reroutes_off_a_closed_bridge(engine: &mut Engine, unit: EntityId) {
    assert_records_the_bridge(engine, unit);
    let mut closed = false;
    let mut checked_records = false;
    let mut east = false;
    let arrived = run_until_arrived(engine, &[unit], 8000, |engine| {
        let r = route(engine, unit);
        if !closed && r.anchor[2] >= 32.0 {
            assert!(r.anchor[0] < 20.0, "on the west bridge: {r:?}");
            let from = r.anchor[2] - 0.5;
            spawn_blocker(
                engine.world_mut(),
                [16.0, 0.5, 0.5 * (from + 38.0)],
                [3.0, 1.5, 0.5 * (38.0 - from)],
            );
            closed = true;
            return;
        }
        if closed {
            let grid = nav(engine).grid().unwrap();
            if let Some(n) = grid.node_at(r.anchor) {
                assert_ne!(
                    grid.mark(n),
                    ludion_nav::NodeMark::Block,
                    "the anchor stands on a blocked node: {r:?}"
                );
            }
            if !checked_records && nav(engine).group_plans() == 2 {
                assert!(
                    r.chokepoints
                        .iter()
                        .all(|c| c.phase == ChokepointPhase::Ahead),
                    "the backed-out route's records start ahead: {r:?}"
                );
                checked_records = true;
            }
            east |= (26.0..=38.0).contains(&r.anchor[2]) && r.anchor[0] > 44.0;
        }
    });
    assert!(closed && checked_records);
    assert!(east, "crosses the east bridge: {:?}", route(engine, unit));
    assert!(arrived, "{:?}", route(engine, unit));
    assert_eq!(nav(engine).group_plans(), 2, "one replan");
    assert_eq!(reported(engine, code::NAV_GROUP_UNREACHABLE), 0);
}

#[test]
fn a_bridge_closed_under_the_anchor_backs_the_unit_out_to_the_other_bridge() {
    let mut engine = engine_with(&long_bridges());
    let (unit, members) = crosser(&mut engine, [16.0, 0.0, 8.0], NORTH, five_files(), 10, 0);
    reroutes_off_a_closed_bridge(&mut engine, unit);
    assert!(
        settle(&mut engine, &members, 2000, |_| {}),
        "every member back in its slot"
    );
}

#[test]
fn a_unit_without_members_backs_out_of_a_closed_bridge_too() {
    let mut engine = engine_with(&long_bridges());
    let unit = spawn_unit(engine.world_mut(), [16.0, 0.0, 8.0], NORTH);
    reroutes_off_a_closed_bridge(&mut engine, unit);
}

/// Per tick: the world hash, and each unit's route status, anchor, chokepoint stamps and phases,
/// and formation width.
pub(crate) fn chokepoint_trace(
    engine: &mut Engine,
    units: &[EntityId],
    ticks: usize,
) -> Vec<String> {
    (0..ticks)
        .map(|_| {
            engine.advance_live();
            let mut line = format!("{}", engine.world_hash().unwrap().as_u64());
            for &u in units {
                let r = route(engine, u);
                let records: Vec<_> = r
                    .chokepoints
                    .iter()
                    .map(|c| (c.queued_since, c.phase))
                    .collect();
                let width = formation_state(engine, u).width;
                line += &format!(" | {:?} {:?} {records:?} {width:?}", r.status, r.anchor);
            }
            line
        })
        .collect()
}

#[test]
fn chokepoint_locks_are_the_same_at_any_thread_count_and_across_a_restore() {
    const TICKS: usize = 900;
    let run = || {
        let (mut engine, a, b) = opposite_banks(0);
        chokepoint_trace(&mut engine, &[a, b], TICKS)
    };
    let one = par::with_threads(1, run);
    assert_eq!(one, par::with_threads(2, run));
    assert_eq!(one, par::with_threads(8, run));

    let (mut first, a, b) = opposite_banks(0);
    let mut at = 0;
    while status(&first, b) != GroupRouteStatus::Queued {
        chokepoint_trace(&mut first, &[a, b], 1);
        at += 1;
        assert!(at < TICKS, "b queues within the trace");
    }
    let snapshot = snapshot_of(&mut first);
    let (mut resumed, ra, rb) = opposite_banks(0);
    assert_eq!((ra, rb), (a, b));
    resumed
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .unwrap();
    assert_eq!(
        status(&resumed, b),
        GroupRouteStatus::Queued,
        "restored while queued"
    );
    assert_eq!(
        chokepoint_trace(&mut resumed, &[a, b], TICKS - at),
        one[at..]
    );
}

// ---- Followers into a held span, and ungranted occupants ----

/// Walks each `NavGroup`'s goal entity north at 2.5 m/s until z 50: a function of its `Transform`.
fn hero_north(world: &mut World, ctx: &ludion_ecs::SystemCtx) {
    let mut heroes: Vec<EntityId> = world
        .query_ids::<(&NavGroup,)>()
        .filter_map(|(_, (g,))| g.goal.entity)
        .collect();
    heroes.sort_unstable();
    heroes.dedup();
    for id in heroes {
        if let Ok(Some(t)) = world.get_mut::<Transform>(id) {
            t.translation[2] = (t.translation[2] + 2.5 * ctx.dt).min(50.0);
        }
    }
}

/// A follower F at `f_at` and its hero at `hero_at` appear once A holds the west bridge southbound;
/// the hero walks north over it. Asserts F never stands on the bridge ungranted, records it before
/// its anchor passes z 26, queues, and that both arrive. Returns the hero's z when F first records
/// the bridge.
fn follow_onto_a_held_bridge(f_at: [f32; 3], hero_at: [f32; 3]) -> f32 {
    let mut engine = builder()
        .system("hero_north", hero_north)
        .system("nav_group_step", nav_group_step)
        .system("formation_step", formation_step)
        .system("nav_steer", nav_steer)
        .system("mover", mover)
        .build()
        .expect("boots");
    engine.load_inline_scene(&scene(&long_bridges())).unwrap();
    let (a, _) = crosser(&mut engine, NORTH, SOUTH, five_files(), 10, 0);
    let mut ticks = 0;
    while !has_route(&engine, a) || occupies(&route(&engine, a)).is_none() {
        engine.advance_live();
        ticks += 1;
        assert!(ticks < 4000, "a enters the bridge: {:?}", route(&engine, a));
    }
    let world = engine.world_mut();
    let hero = world.spawn();
    world
        .insert(
            hero,
            Transform {
                translation: hero_at,
                ..Transform::default()
            },
        )
        .unwrap();
    let group = serde_json::json!({
        "goal": { "entity": { "index": hero.index(), "generation": hero.generation() } },
        "speed": 3.0,
        "stop_distance": 4.0,
        "side": 0,
    });
    let (f, _) = spawn_formed(
        world,
        f_at,
        crate::formation::formation_of(five_files()),
        group,
        10,
        4.0,
    );
    let mut recorded_at: Option<f32> = None;
    let mut queued = false;
    let arrived = run_until_arrived(&mut engine, &[a, f], 8000, |engine| {
        let Some(r) = engine.world().get::<NavGroupRoute>(f).unwrap().cloned() else {
            return;
        };
        if let Some(c) = west(&r) {
            assert!(
                c.phase == ChokepointPhase::Ahead || c.granted,
                "the follower is on the bridge ungranted: {r:?}"
            );
            recorded_at.get_or_insert(position(engine, hero)[2]);
        }
        if r.anchor[2] > 26.0 {
            assert!(
                recorded_at.is_some(),
                "the follower records the bridge before entering: {r:?}"
            );
        }
        queued |= r.status == GroupRouteStatus::Queued;
    });
    assert!(queued, "the follower queues behind the holder");
    assert!(arrived, "{:?} {:?}", route(&engine, a), route(&engine, f));
    recorded_at.expect("the follower records the bridge")
}

/// F starts in the hero's sector (z 16..32, with the deck's south half), so its window is final
/// from the start, and the hero walking onto the deck moves its last leg into the span.
#[test]
fn a_follower_retargeted_onto_the_bridge_records_it() {
    let hero_z = follow_onto_a_held_bridge([16.0, 0.0, 17.0], [16.0, 0.0, 21.0]);
    // A goal just inside the span's mouth already records it.
    assert!(hero_z < 23.0, "recorded with the hero at z {hero_z}");
}

/// F starts a sector behind its hero, so its window ends at a portal while the goal moves every
/// tick: the next window still comes, and F records the bridge before the hero crosses the sector
/// edge at z 32.
#[test]
fn a_follower_behind_a_moving_goal_keeps_advancing_its_windows() {
    let hero_z = follow_onto_a_held_bridge([16.0, 0.0, 4.0], [16.0, 0.0, 18.0]);
    assert!(hero_z < 32.0, "recorded with the hero at z {hero_z}");
}

/// F's first window is final and reaches the hero's sector from its own; once the hero moves, the
/// window toward it is refined without portals and cannot leave F's sector, so F replans the coarse
/// route instead of standing on a one-waypoint window at its anchor.
#[test]
fn a_follower_whose_moved_goal_leaves_its_sector_replans_instead_of_standing() {
    let mut engine = builder()
        .system("hero_north", hero_north)
        .system("nav_group_step", nav_group_step)
        .system("formation_step", formation_step)
        .system("nav_steer", nav_steer)
        .system("mover", mover)
        .build()
        .expect("boots");
    engine.load_inline_scene(&scene(&long_bridges())).unwrap();
    let world = engine.world_mut();
    let hero = world.spawn();
    world
        .insert(
            hero,
            Transform {
                translation: [16.0, 0.0, 18.0],
                ..Transform::default()
            },
        )
        .unwrap();
    let group = serde_json::json!({
        "goal": { "entity": { "index": hero.index(), "generation": hero.generation() } },
        "speed": 3.0,
        "stop_distance": 4.0,
    });
    let (f, _) = spawn_formed(
        world,
        [16.0, 0.0, 4.0],
        crate::formation::formation_of(five_files()),
        group,
        10,
        4.0,
    );
    for _ in 0..60 {
        if has_route(&engine, f) && !route(&engine, f).waypoints.is_empty() {
            break;
        }
        engine.advance_live();
    }
    assert!(route(&engine, f).final_window, "{:?}", route(&engine, f));
    let plans = nav(&engine).group_plans();
    while position(&engine, hero)[2] < 31.0 {
        engine.advance_live();
        let r = route(&engine, f);
        assert!(
            r.final_window || r.waypoints.len() >= 2 || r.status == GroupRouteStatus::Planning,
            "F stands on a one-waypoint window with the hero at z {}: {r:?}",
            position(&engine, hero)[2]
        );
    }
    assert!(
        nav(&engine).group_plans() > plans,
        "the goal leaving the window's reach is a coarse replan"
    );
    assert!(route(&engine, f).anchor[2] > 10.0, "F keeps walking");
}

const FOLLOW_STOP: f32 = 8.0;

/// A follower with `stop_distance` formed on the south bank at z 6 behind a hero at z 14 that
/// `hero_north` walks up the west bridge to z 50. At `FOLLOW_STOP` the hero leads by exactly that,
/// so the faster follower (3 m/s against 2.5) trails it at that distance and enters the span with
/// the hero still on the deck: the closing in on the bridge is P12's alone.
fn follower_behind_a_hero(stop_distance: f32) -> (Engine, EntityId, EntityId) {
    follower_on(
        &long_bridges(),
        stop_distance,
        five_files(),
        10,
        [6.0, 14.0],
    )
}

/// [`follower_behind_a_hero`] on `blocks`, `members` in `layout`, from `[follower_z, hero_z]`.
fn follower_on(
    blocks: &[Block],
    stop_distance: f32,
    layout: FormationLayout,
    members: usize,
    [follower_z, hero_z]: [f32; 2],
) -> (Engine, EntityId, EntityId) {
    let mut engine = builder()
        .system("hero_north", hero_north)
        .system("nav_group_step", nav_group_step)
        .system("formation_step", formation_step)
        .system("nav_steer", nav_steer)
        .system("mover", mover)
        .build()
        .expect("boots");
    engine.load_inline_scene(&scene(blocks)).unwrap();
    let world = engine.world_mut();
    let hero = world.spawn();
    world
        .insert(
            hero,
            Transform {
                translation: [16.0, 0.0, hero_z],
                ..Transform::default()
            },
        )
        .unwrap();
    let group = serde_json::json!({
        "goal": { "entity": { "index": hero.index(), "generation": hero.generation() } },
        "speed": 3.0,
        "stop_distance": stop_distance,
    });
    let at = [16.0, 0.0, follower_z];
    let (f, _) = spawn_formed(world, at, formation_of(layout), group, members, 4.0);
    (engine, f, hero)
}

#[test]
fn a_follower_holding_a_span_closes_on_its_hero_and_waits_after_it() {
    let (mut engine, f, hero) = follower_behind_a_hero(FOLLOW_STOP);
    let (mut held, mut released, mut closest_held) = (false, false, f32::MAX);
    let mut waited = 0;
    let mut last_anchor: Option<[f32; 3]> = None;
    for _ in 0..1500 {
        engine.advance_live();
        let Some(r) = engine.world().get::<NavGroupRoute>(f).unwrap().cloned() else {
            continue;
        };
        let at = position(&engine, hero);
        assert!(
            r.anchor[2] <= at[2] + 1e-3,
            "the follower passes its hero at z {}: {r:?}",
            at[2]
        );
        if occupies(&r).is_some() {
            assert!(!released, "the span is held once");
            held = true;
            closest_held = closest_held.min(planar(r.anchor, at));
        } else if held {
            // The tick that releases the span walked with it held.
            if released
                && planar(r.anchor, at) < FOLLOW_STOP
                && let Some(prev) = last_anchor
            {
                assert_eq!(r.anchor, prev, "the follower waits in place after release");
                waited += 1;
            }
            released = true;
        }
        last_anchor = Some(r.anchor);
    }
    assert!(
        held && released,
        "the follower holds the span, then releases it"
    );
    assert!(
        closest_held < FOLLOW_STOP - 1.0,
        "the follower closes on its hero on the span: {closest_held}"
    );
    assert!(
        waited > 60,
        "the follower waits after release: {waited} ticks"
    );
    assert_eq!(
        position(&engine, hero)[2],
        50.0,
        "the hero reached its stop"
    );

    // A point goal at the hero's stop still arrives `stop_distance` short.
    let mut engine = engine_with(&long_bridges());
    let goal = [16.0, 0.0, 50.0];
    let group = serde_json::json!({
        "goal": { "at": goal }, "speed": 3.0, "stop_distance": FOLLOW_STOP,
    });
    let (unit, _) = spawn_formed(
        engine.world_mut(),
        SOUTH,
        formation_of(five_files()),
        group,
        10,
        4.0,
    );
    assert!(walk_until_arrived(&mut engine, unit, 3000, |_, _| {}));
    let gap = planar(route(&engine, unit).anchor, goal);
    assert!(
        (gap - FOLLOW_STOP).abs() < 0.5,
        "a point goal stops short: {gap}"
    );
}

#[test]
fn a_follower_holding_a_span_is_the_same_at_any_thread_count_and_across_a_restore() {
    let one = par::with_threads(1, || trace(&mut follower_behind_a_hero(FOLLOW_STOP).0, 900));
    let two = par::with_threads(2, || trace(&mut follower_behind_a_hero(FOLLOW_STOP).0, 900));
    let eight = par::with_threads(8, || trace(&mut follower_behind_a_hero(FOLLOW_STOP).0, 900));
    assert_eq!(one, two);
    assert_eq!(one, eight);

    let (mut first, f, _) = follower_behind_a_hero(FOLLOW_STOP);
    let mut at = 0;
    while !has_route(&first, f) || occupies(&route(&first, f)).is_none() {
        first.advance_live();
        at += 1;
        assert!(
            at < 900,
            "the follower enters the span: {:?}",
            route(&first, f)
        );
    }
    let snapshot = snapshot_of(&mut first);
    let mut resumed = follower_behind_a_hero(FOLLOW_STOP).0;
    resumed
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .unwrap();
    assert_eq!(
        trace(&mut resumed, 900 - at),
        one[at..],
        "the restored run matches from the crossing on"
    );
}

/// With `stop_distance` 0 (so P12 changes nothing), the follower's last waypoint follows the hero
/// across the deck and past the exit without a refine; its span record still leaves at the span's
/// far end, so a unit waiting on the north bank is granted only once the follower is off the span.
#[test]
fn a_follower_whose_goal_walks_off_the_span_keeps_its_lock_until_it_clears() {
    let (mut engine, f, hero) = follower_behind_a_hero(0.0);
    let mut held = 0;
    while !has_route(&engine, f) || occupies(&route(&engine, f)).is_none() {
        engine.advance_live();
        held += 1;
        assert!(
            held < 1500,
            "the follower enters the span: {:?}",
            route(&engine, f)
        );
    }
    let (other, _) = crosser(&mut engine, NORTH, SOUTH, five_files(), 10, 0);
    let members = members_of(&mut engine, f);
    let on_span = |p: [f32; 3]| (13.0..=19.0).contains(&p[0]) && (26.0..=38.0).contains(&p[2]);
    let (mut granted, mut holding) = (false, true);
    let arrived = run_until_arrived(&mut engine, &[other], 8000, |engine| {
        let rf = route(engine, f);
        if holding && occupies(&rf).is_none() {
            holding = false;
            assert!(
                !on_span(rf.anchor) && !members.iter().any(|&m| on_span(position(engine, m))),
                "the follower releases the span before its rear leaves it: {rf:?}"
            );
        }
        let Some(r) = engine.world().get::<NavGroupRoute>(other).unwrap().cloned() else {
            return;
        };
        if west(&r).is_some_and(|c| c.granted) {
            granted = true;
            let anchor = route(engine, f).anchor;
            assert!(
                !on_span(anchor) && !members.iter().any(|&m| on_span(position(engine, m))),
                "the far unit is granted with the follower on the span (anchor {anchor:?}, hero \
                 {:?}): {:?}",
                position(engine, hero),
                route(engine, f)
            );
        }
    });
    assert!(
        !holding && granted && arrived,
        "{:?}",
        route(&engine, other)
    );
}

/// The hero stops on the deck once the follower holds the span, so P12 walks the follower up to its
/// goal inside the span; after a pause the hero walks on. The follower keeps its lock until its rear
/// is off the span: a unit waiting on the north bank is never granted while a member is on it.
#[test]
fn a_follower_that_reaches_its_paused_hero_on_the_span_keeps_its_lock_until_it_clears() {
    let (mut engine, f, hero) = follower_behind_a_hero(FOLLOW_STOP);
    let mut ticks = 0;
    while !has_route(&engine, f) || occupies(&route(&engine, f)).is_none() {
        engine.advance_live();
        ticks += 1;
        assert!(
            ticks < 1500,
            "the follower enters the span: {:?}",
            route(&engine, f)
        );
    }
    let pause_z = position(&engine, hero)[2];
    assert!(
        (26.0..38.0).contains(&pause_z),
        "the hero pauses on the deck: {pause_z}"
    );
    let (other, _) = crosser(&mut engine, NORTH, SOUTH, five_files(), 10, 0);
    let members = members_of(&mut engine, f);
    let on_span = |p: [f32; 3]| (13.0..=19.0).contains(&p[0]) && (26.0..=38.0).contains(&p[2]);
    let (mut reached, mut paused_for, mut granted, mut holding) = (false, 0, false, true);
    let arrived = run_until_arrived(&mut engine, &[other], 8000, |engine| {
        let rf = route(engine, f);
        if paused_for < 100 {
            let at = position(engine, hero);
            reached |= planar(rf.anchor, at) < 0.5;
            paused_for += u32::from(reached);
            if let Ok(Some(t)) = engine.world_mut().get_mut::<Transform>(hero) {
                t.translation[2] = pause_z;
            }
        }
        if holding && occupies(&rf).is_none() {
            holding = false;
            assert!(
                reached && paused_for >= 100,
                "the follower releases the span before the hero walks on: {rf:?}"
            );
            assert!(
                !on_span(rf.anchor) && !members.iter().any(|&m| on_span(position(engine, m))),
                "the follower releases the span before its rear leaves it: {rf:?}"
            );
        }
        let Some(r) = engine.world().get::<NavGroupRoute>(other).unwrap().cloned() else {
            return;
        };
        if west(&r).is_some_and(|c| c.granted) {
            granted = true;
            let anchor = route(engine, f).anchor;
            assert!(
                !on_span(anchor) && !members.iter().any(|&m| on_span(position(engine, m))),
                "the far unit is granted with the follower on the span (anchor {anchor:?}, hero \
                 {:?}): {:?}",
                position(engine, hero),
                route(engine, f)
            );
        }
    });
    assert!(reached, "the follower closes on its paused hero");
    assert!(
        !holding && granted && arrived,
        "{:?}",
        route(&engine, other)
    );
}

/// Sets `unit`'s goal to the point `at`.
fn retarget(engine: &mut Engine, unit: EntityId, at: [f32; 3]) {
    let goal = &mut engine
        .world_mut()
        .get_mut::<NavGroup>(unit)
        .unwrap()
        .unwrap()
        .goal;
    goal.at = Some(at);
    goal.entity = None;
}

/// P17 (provisional): a unit whose point goal is on the deck arrives there and keeps the span, so a
/// unit asking for it the other way queues; once the parked unit walks off, the other is granted.
#[test]
fn a_unit_parked_on_a_span_blocks_the_other_way_until_it_leaves() {
    let mut engine = engine_with(&long_bridges());
    let (a, _) = crosser(&mut engine, SOUTH, [16.0, 0.0, 32.0], five_files(), 10, 0);
    assert!(run_until_arrived(&mut engine, &[a], 3000, |_| {}));
    assert_eq!(
        occupies(&route(&engine, a)).map(|c| c.phase),
        Some(ChokepointPhase::Inside),
        "the parked unit stands inside the span: {:?}",
        route(&engine, a)
    );
    let (b, _) = crosser(&mut engine, NORTH, SOUTH, five_files(), 10, 0);
    for _ in 0..900 {
        engine.advance_live();
        let rb = route(&engine, b);
        assert!(
            !west(&rb).is_some_and(|c| c.granted),
            "the far unit is granted past a unit parked on the span: {rb:?}"
        );
    }
    assert_eq!(status(&engine, b), GroupRouteStatus::Queued);
    retarget(&mut engine, a, SOUTH);
    let mut granted = false;
    let arrived = run_until_arrived(&mut engine, &[a, b], 8000, |engine| {
        granted |= engine
            .world()
            .get::<NavGroupRoute>(b)
            .unwrap()
            .is_some_and(|r| west(r).is_some_and(|c| c.granted));
    });
    assert!(granted && arrived, "{:?}", route(&engine, b));
}

/// Two opposite units park just off the west bridge on the far bank, each with its rear on the span,
/// then swap back across: an `arrived` point goal leaving a span does not hold it, so neither waits
/// for the other forever.
#[test]
fn opposite_units_parked_at_either_end_of_a_span_do_not_deadlock() {
    let mut engine = engine_with(&long_bridges());
    let (a, _) = crosser(&mut engine, SOUTH, [16.0, 0.0, 42.0], five_files(), 10, 0);
    let (b, _) = crosser(&mut engine, NORTH, [16.0, 0.0, 22.0], five_files(), 10, 0);
    assert!(
        run_until_arrived(&mut engine, &[a, b], 8000, |_| {}),
        "both park: {:?} {:?}",
        route(&engine, a),
        route(&engine, b)
    );
    // The span's nodes run from z 22.5 to 41.5, past the deck's walls.
    let on_span = |p: [f32; 3]| (13.0..=19.0).contains(&p[0]) && (22.5..=41.5).contains(&p[2]);
    for unit in [a, b] {
        let members = members_of(&mut engine, unit);
        assert!(
            members.iter().any(|&m| on_span(position(&engine, m))),
            "the parked unit's rear is on the span: {:?}",
            members
                .iter()
                .map(|&m| position(&engine, m))
                .collect::<Vec<_>>()
        );
    }
    retarget(&mut engine, a, SOUTH);
    retarget(&mut engine, b, NORTH);
    assert!(
        run_until_arrived(&mut engine, &[a, b], 8000, |_| {}),
        "both cross back: {:?} {:?}",
        route(&engine, a),
        route(&engine, b)
    );
}

/// With `stop_distance` 0, the hero turns back south while its follower is mid-deck, so the moved
/// goal's last leg no longer crosses the span. The follower keeps its lock until it is off the span:
/// a unit waiting on the north bank is never granted the opposite way while a member is on it; a
/// grant while members remain is a southbound share.
#[test]
fn a_follower_whose_hero_turns_back_keeps_its_lock_until_it_clears() {
    let (mut engine, f, hero) = follower_behind_a_hero(0.0);
    let mut ticks = 0;
    while !has_route(&engine, f) || route(&engine, f).anchor[2] < 30.0 {
        engine.advance_live();
        ticks += 1;
        assert!(
            ticks < 1500,
            "the follower walks onto the deck: {:?}",
            route(&engine, f)
        );
    }
    let (other, _) = crosser(&mut engine, NORTH, SOUTH, five_files(), 10, 0);
    let members = members_of(&mut engine, f);
    let on_span = |p: [f32; 3]| (13.0..=19.0).contains(&p[0]) && (26.0..=38.0).contains(&p[2]);
    let mut hero_z = position(&engine, hero)[2];
    let (mut granted, mut holding) = (false, true);
    let arrived = run_until_arrived(&mut engine, &[other], 8000, |engine| {
        hero_z = (hero_z - 2.5 / 60.0).max(10.0);
        let rf = route(engine, f);
        if holding && occupies(&rf).is_none() {
            holding = false;
            assert!(
                !on_span(rf.anchor) && !members.iter().any(|&m| on_span(position(engine, m))),
                "the follower releases the span before its rear leaves it: {rf:?}"
            );
        }
        if let Ok(Some(t)) = engine.world_mut().get_mut::<Transform>(hero) {
            t.translation[2] = hero_z;
        }
        let Some(r) = engine.world().get::<NavGroupRoute>(other).unwrap().cloned() else {
            return;
        };
        if let Some(theirs) = west(&r).filter(|c| c.granted) {
            granted = true;
            let rf = route(engine, f);
            let ours = west(&rf).map(|c| (c.from_end, c.granted));
            let on: Vec<EntityId> = members
                .iter()
                .copied()
                .filter(|&m| on_span(position(engine, m)))
                .collect();
            assert!(
                on.is_empty() || ours == Some((theirs.from_end, true)),
                "the far unit is granted against the follower on the span (anchor {:?}, member z \
                 {:?}, (from_end, granted) {ours:?} against {}): {rf:?}",
                rf.anchor,
                on.iter()
                    .map(|&m| position(engine, m)[2])
                    .collect::<Vec<_>>(),
                theirs.from_end
            );
            // A shared grant is southbound: a member still heading north would meet it head on.
            for &m in &on {
                let v = engine
                    .world()
                    .get::<NavSteering>(m)
                    .unwrap()
                    .expect("a member steers")
                    .velocity;
                assert!(v[2] <= 1e-3, "a member on the span heads north: {v:?}");
            }
        }
    });
    assert!(
        !holding && granted && arrived,
        "{:?}",
        route(&engine, other)
    );
    for _ in 0..600 {
        engine.advance_live();
        if let Ok(Some(t)) = engine.world_mut().get_mut::<Transform>(hero) {
            t.translation[2] = 10.0;
        }
    }
    let gap = planar(route(&engine, f).anchor, position(&engine, hero));
    assert!(
        gap < 1.0,
        "the follower follows its hero back south: {gap} m, {:?}",
        route(&engine, f)
    );
}

/// The follower narrows onto the bridge; its hero parks 3 m past the span's exit (z 41.5) and stays.
/// Arrived behind it, the follower widens and its column clears the span, so a far-bank unit is
/// granted: a parked follower never holds a span through its own narrowing.
#[test]
fn a_follower_parked_behind_its_hero_past_the_exit_releases_the_span() {
    let (mut engine, f, hero) = follower_behind_a_hero(FOLLOW_STOP);
    let park = |engine: &mut Engine| {
        if let Ok(Some(t)) = engine.world_mut().get_mut::<Transform>(hero) {
            t.translation[2] = t.translation[2].min(44.5);
        }
    };
    let mut ticks = 0;
    while !has_route(&engine, f) || occupies(&route(&engine, f)).is_none() {
        engine.advance_live();
        park(&mut engine);
        ticks += 1;
        assert!(ticks < 1500, "the follower enters the span");
    }
    let (other, _) = crosser(&mut engine, NORTH, SOUTH, five_files(), 10, 0);
    let members = members_of(&mut engine, f);
    let on_span = |p: [f32; 3]| (13.0..=19.0).contains(&p[0]) && (22.5..=41.5).contains(&p[2]);
    let (mut narrowed, mut granted) = (false, false);
    let arrived = run_until_arrived(&mut engine, &[other], 4000, |engine| {
        park(engine);
        narrowed |= route(engine, f).narrow_files == Some(2);
        let granted_now = engine
            .world()
            .get::<NavGroupRoute>(other)
            .unwrap()
            .is_some_and(|r| west(r).is_some_and(|c| c.granted));
        if !granted && granted_now {
            granted = true;
            assert!(
                !members.iter().any(|&m| on_span(position(engine, m))),
                "the far unit is granted with a follower member on the span: {:?}",
                route(engine, f)
            );
        }
    });
    assert!(narrowed, "the follower narrows to two files");
    assert_eq!(status(&engine, f), GroupRouteStatus::Arrived);
    assert!(
        arrived,
        "the far unit is never granted: {:?} follower {:?}",
        route(&engine, other),
        route(&engine, f)
    );
}

/// The hero jitters half a metre either side of a point 1.5 m past the span's exit, four ticks each
/// way, for 600 ticks, then walks on. The follower, arriving and reopening behind it, does not flip
/// its narrowing tick to tick, and the far-bank unit is granted once the column is off the span.
#[test]
fn a_follower_behind_a_hero_jittering_past_the_exit_keeps_the_span_until_its_column_clears() {
    let (mut engine, f, hero) = follower_behind_a_hero(FOLLOW_STOP);
    let mut ticks = 0;
    while !has_route(&engine, f) || occupies(&route(&engine, f)).is_none() {
        engine.advance_live();
        ticks += 1;
        assert!(ticks < 1500, "the follower enters the span");
    }
    while position(&engine, hero)[2] < 43.0 {
        engine.advance_live();
        ticks += 1;
        assert!(ticks < 3000, "the hero reaches the jitter point");
    }
    let (other, _) = crosser(&mut engine, NORTH, SOUTH, five_files(), 10, 0);
    let members = members_of(&mut engine, f);
    let on_span = |p: [f32; 3]| (13.0..=19.0).contains(&p[0]) && (22.5..=41.5).contains(&p[2]);
    let (mut tick, mut changes, mut granted) = (0u32, 0u32, false);
    let mut files = route(&engine, f).narrow_files;
    let arrived = run_until_arrived(&mut engine, &[other], 6000, |engine| {
        tick += 1;
        if tick <= 600 {
            let z = if (tick / 4) % 2 == 0 { 43.5 } else { 42.5 };
            if let Ok(Some(t)) = engine.world_mut().get_mut::<Transform>(hero) {
                t.translation[2] = z;
            }
            let now = route(engine, f).narrow_files;
            changes += u32::from(now != files);
            files = now;
        }
        let granted_now = engine
            .world()
            .get::<NavGroupRoute>(other)
            .unwrap()
            .is_some_and(|r| west(r).is_some_and(|c| c.granted));
        if !granted && granted_now {
            granted = true;
            assert!(
                !members.iter().any(|&m| on_span(position(engine, m))),
                "the far unit is granted with a follower member on the span at tick {tick}: {:?} members {:?}",
                route(engine, f),
                members
                    .iter()
                    .map(|&m| position(engine, m))
                    .collect::<Vec<_>>()
            );
        }
    });
    assert!(
        changes <= 2,
        "the follower's narrowing flips {changes} times in 600 ticks"
    );
    assert!(granted && arrived, "{:?}", route(&engine, other));
}

/// Sets `hero`'s z after `hero_north` ran, for a test that drives the hero itself.
fn place_hero(engine: &mut Engine, hero: EntityId, z: f32) {
    if let Ok(Some(t)) = engine.world_mut().get_mut::<Transform>(hero) {
        t.translation[2] = z;
    }
}

/// The follower is on the deck holding the bridge (P12 active) when its hero walks back past it and
/// away to the south bank: the follower turns and follows it there, `stop_distance` short.
#[test]
fn a_follower_on_a_span_turns_and_follows_a_hero_walking_back_past_it() {
    let (mut engine, f, hero) = follower_behind_a_hero(FOLLOW_STOP);
    let mut ticks = 0;
    while !has_route(&engine, f) || route(&engine, f).anchor[2] < 28.0 {
        engine.advance_live();
        ticks += 1;
        assert!(ticks < 1500, "the follower walks onto the deck");
    }
    assert!(
        occupies(&route(&engine, f)).is_some(),
        "the follower holds the span"
    );
    let start = route(&engine, f).anchor[2];
    let mut z = position(&engine, hero)[2];
    for _ in 0..1500 {
        engine.advance_live();
        z = (z - 2.5 / 60.0).max(6.0);
        place_hero(&mut engine, hero, z);
    }
    let r = route(&engine, f);
    let gap = planar(r.anchor, position(&engine, hero));
    assert!(
        r.anchor[2] < start - 10.0 && gap < FOLLOW_STOP + 0.5,
        "the follower follows its hero back south (from z {start}): gap {gap}, {r:?}"
    );
}

/// Two followers of one side behind one hero on the south bank of `blocks`, `members` in `layout`
/// each, at `[front_z, rear_z]` and spawned rear first when `rear_first`; the hero starts 5 m ahead of the
/// front one. Returns (front, rear, hero).
fn two_followers_behind_a_hero(
    blocks: &[Block],
    stop_distance: f32,
    rear_first: bool,
    layout: FormationLayout,
    members: usize,
    [front_z, rear_z]: [f32; 2],
) -> (Engine, EntityId, EntityId, EntityId) {
    let mut engine = builder()
        .system("hero_north", hero_north)
        .system("nav_group_step", nav_group_step)
        .system("formation_step", formation_step)
        .system("nav_steer", nav_steer)
        .system("mover", mover)
        .build()
        .expect("boots");
    engine.load_inline_scene(&scene(blocks)).unwrap();
    let world = engine.world_mut();
    let hero = world.spawn();
    world
        .insert(
            hero,
            Transform {
                translation: [16.0, 0.0, front_z + 5.0],
                ..Transform::default()
            },
        )
        .unwrap();
    let group = serde_json::json!({
        "goal": { "entity": { "index": hero.index(), "generation": hero.generation() } },
        "speed": 3.0,
        "stop_distance": stop_distance,
    });
    let mut spawn = |z| {
        let at = [16.0, 0.0, z];
        spawn_formed(
            world,
            at,
            formation_of(layout.clone()),
            group.clone(),
            members,
            4.0,
        )
        .0
    };
    let (front, rear) = if rear_first {
        let rear = spawn(rear_z);
        (spawn(front_z), rear)
    } else {
        (spawn(front_z), spawn(rear_z))
    };
    (engine, front, rear, hero)
}

/// [`two_followers_behind_a_hero`] with two blocks of 10 in 5 files, at z 9 and z 4.
fn two_small_followers(
    stop_distance: f32,
    rear_first: bool,
) -> (Engine, EntityId, EntityId, EntityId) {
    two_followers_behind_a_hero(
        &long_bridges(),
        stop_distance,
        rear_first,
        five_files(),
        10,
        [9.0, 4.0],
    )
}

/// Just past the long bridges' deck, short of where the span's record turns `leaving` on its own.
const PARK: f32 = 39.6;

/// Walks the hero to z `park`, past the bridge, until both followers have reached it, still holding
/// the span. Up to [`PARK`] each turned unit's new record is still ahead of it; past that it is
/// `inside`.
fn park_followers(engine: &mut Engine, units: [EntityId; 2], hero: EntityId, park: f32) {
    let waiting = |engine: &Engine, u: EntityId| {
        has_route(engine, u) && {
            let r = route(engine, u);
            r.status == GroupRouteStatus::Arrived && occupies(&r).is_some()
        }
    };
    let mut ticks = 0;
    while !units.iter().all(|&u| waiting(engine, u)) {
        engine.advance_live();
        let z = position(engine, hero)[2].min(park);
        place_hero(engine, hero, z);
        ticks += 1;
        assert!(
            ticks < 3000,
            "both followers reach their hero holding the span: {:?}",
            units.map(|u| route(engine, u))
        );
    }
}

/// One tick with the hero walking back from `z` to the south bank.
fn walk_hero_back(engine: &mut Engine, hero: EntityId, z: &mut f32) {
    engine.advance_live();
    *z = (*z - 2.5 / 60.0).max(6.0);
    place_hero(engine, hero, *z);
}

fn west_records(r: &NavGroupRoute) -> Vec<&RouteChokepoint> {
    r.chokepoints.iter().filter(|c| c.id[0] < 32.0).collect()
}

/// No two units hold grants of one span in opposite directions.
fn assert_no_opposite_grants(tick: usize, routes: &[NavGroupRoute]) {
    for (k, first) in routes.iter().enumerate() {
        for second in &routes[k + 1..] {
            for a in west_records(first) {
                for b in west_records(second) {
                    assert!(
                        !(a.id == b.id && a.granted && b.granted && a.from_end != b.from_end),
                        "tick {tick}: opposite grants: {routes:?}"
                    );
                }
            }
        }
    }
}

/// No anchor covers more in a tick than its unit walks (3 m/s): none jumps.
fn assert_walked(tick: usize, was: &[[f32; 3]], routes: &[NavGroupRoute]) {
    for (&from, r) in was.iter().zip(routes) {
        let step = planar(from, r.anchor);
        assert!(
            step <= 3.0 / 60.0 + 1e-3,
            "tick {tick}: an anchor jumps {step} m from {from:?}: {r:?}"
        );
    }
}

/// No member covers more than `max_step` in a tick: they re-form by walking.
fn assert_members_walked(tick: usize, was: &[[f32; 3]], now: &[[f32; 3]], max_step: f32) {
    for (i, (&from, &to)) in was.iter().zip(now).enumerate() {
        let step = planar(from, to);
        assert!(
            step <= max_step + 1e-3,
            "tick {tick}: member {i} jumps {step} m from {from:?} to {to:?}"
        );
    }
}

/// The longest run of ticks any unit kept an ungranted `inside` record of the west span: one it
/// walked into on the reversers' exemption, or has not been granted.
#[derive(Default)]
struct UngrantedInside {
    runs: Vec<usize>,
    longest: usize,
}

impl UngrantedInside {
    fn tick(&mut self, routes: &[NavGroupRoute]) {
        self.runs.resize(routes.len(), 0);
        for (run, r) in self.runs.iter_mut().zip(routes) {
            let inside = west_records(r)
                .iter()
                .any(|c| !c.granted && c.phase == ChokepointPhase::Inside);
            *run = if inside { *run + 1 } else { 0 };
            self.longest = self.longest.max(*run);
        }
    }
}

/// A unit standing off the span, with all its members, keeps no entered record it was never granted.
fn assert_no_stale_records(engine: &mut Engine, units: &[EntityId]) {
    for &unit in units {
        let members = members_of(engine, unit);
        let r = route(engine, unit);
        if on_west_deck(r.anchor) || members.iter().any(|&m| on_west_deck(position(engine, m))) {
            continue;
        }
        assert!(
            west_records(&r)
                .iter()
                .all(|c| c.granted || c.phase == ChokepointPhase::Ahead),
            "an ungranted record outlives the span: {r:?}"
        );
    }
}

/// Each follower's new lock key: `(queued_since, unit)`.
type NewKeys = [(Option<u64>, EntityId); 2];

struct Reversal {
    /// The unit that walked first, and both units' new keys.
    winner: Option<(EntityId, NewKeys)>,
    longest_ungranted_inside: usize,
}

/// Both followers wait holding the span when their hero walks back past them to the south bank. Each
/// turns and holds the span both ways, and they arrive back at it within `cap` ticks, never granted
/// opposite ways and never advancing against each other on the deck.
fn reverse_on_the_span(
    engine: &mut Engine,
    units: [EntityId; 2],
    hero: EntityId,
    stop: f32,
    park: f32,
    cap: usize,
) -> Reversal {
    park_followers(engine, units, hero, park);
    let mut was = units.map(|u| route(engine, u).anchor);
    let start = was.map(|a| a[2]);
    let mut z = position(engine, hero)[2];
    let (mut winner, mut queued_run, mut longest) = (None, 0, 0);
    let mut ungranted = UngrantedInside::default();
    let (mut ticks, mut done) = (0, false);
    while !done && ticks < cap {
        walk_hero_back(engine, hero, &mut z);
        let routes = units.map(|u| route(engine, u));
        let queued = [0, 1].map(|k| routes[k].status == GroupRouteStatus::Queued);
        queued_run = if queued == [true; 2] {
            queued_run + 1
        } else {
            0
        };
        longest = longest.max(queued_run);
        let records = [0, 1].map(|k| west_records(&routes[k]));
        let both_ways = [0, 1].map(|k| {
            records[k].iter().any(|c| c.from_end == 0) && records[k].iter().any(|c| c.from_end == 1)
        });
        if winner.is_none() && both_ways == [true; 2] && queued[0] != queued[1] {
            let keys = [0, 1].map(|k| (records[k][1].queued_since, units[k]));
            winner = Some((units[usize::from(queued[0])], keys));
        }
        assert_no_opposite_grants(ticks, &routes);
        assert_walked(ticks, &was, &routes);
        ungranted.tick(&routes);
        let dz = [0, 1].map(|k| routes[k].anchor[2] - was[k][2]);
        was = [0, 1].map(|k| routes[k].anchor);
        assert!(
            !routes.iter().any(|r| on_west_deck(r.anchor))
                || dz.iter().any(|d| d.abs() < 1e-4)
                || (dz[0] > 0.0) == (dz[1] > 0.0),
            "tick {ticks}: the anchors move against each other ({dz:?}): {routes:?}"
        );
        let hero_at = position(engine, hero);
        done = z <= 6.0
            && [0, 1].iter().all(|&k| {
                routes[k].status == GroupRouteStatus::Arrived
                    && planar(routes[k].anchor, hero_at) < stop + 0.5
                    && routes[k].anchor[2] < start[k] - 10.0
            });
        ticks += 1;
    }
    assert!(
        longest < 120,
        "stop {stop}: both queued for {longest} ticks"
    );
    assert!(
        done,
        "stop {stop}: both followers arrive back at their hero within {cap} ticks (both queued for \
         {longest} on end): {:?}",
        units.map(|u| route(engine, u))
    );
    assert_no_stale_records(engine, &units);
    Reversal {
        winner,
        longest_ungranted_inside: ungranted.longest,
    }
}

/// The earlier lock key walks first.
fn two_followers_reverse_on_a_span(stop: f32, rear_first: bool) {
    // Measured: 963 to 1165 ticks at `FOLLOW_STOP`, 1604 at 0; the hero alone needs 806.
    const REVERSAL_CAP: usize = 2400;
    // Measured: 417 ticks at most.
    const UNGRANTED_CAP: usize = 630;
    let (mut engine, front, rear, hero) = two_small_followers(stop, rear_first);
    let run = reverse_on_the_span(&mut engine, [front, rear], hero, stop, PARK, REVERSAL_CAP);
    assert!(
        run.longest_ungranted_inside < UNGRANTED_CAP,
        "stop {stop}: ungranted on the span for {} ticks",
        run.longest_ungranted_inside
    );
    let (walked, keys) = run.winner.expect("one unit queues behind the other");
    assert_eq!(
        walked,
        keys.iter().min().unwrap().1,
        "stop {stop}: the earlier key walks first: {keys:?}"
    );
    // Closing on its hero from `FOLLOW_STOP`, both are stamped on one tick, so the spawn order is
    // the key; at 0 the front unit is stamped first whatever the order.
    let expected = if rear_first && stop > 0.0 {
        rear
    } else {
        front
    };
    assert_eq!(walked, expected, "stop {stop}: {keys:?}");
}

/// Parked past the deck end, each turned unit's new record is `inside` at once, ungranted.
#[test]
fn two_followers_reversing_from_past_the_deck_end_never_jump() {
    // Measured: 1084 to 1740 ticks.
    const CAP: usize = 2700;
    for park in [40.0, 41.3] {
        for stop in [0.0, FOLLOW_STOP] {
            for rear_first in [false, true] {
                let (mut engine, front, rear, hero) = two_small_followers(stop, rear_first);
                reverse_on_the_span(&mut engine, [front, rear], hero, stop, park, CAP);
            }
        }
    }
}

/// A third unit of their side, setting off north as the two followers turn back, waits until neither
/// holds the span southbound.
#[test]
fn a_unit_crossing_a_span_two_others_reverse_on_waits_for_both() {
    // Measured: 2124 ticks, 417 of them at most with a unit ungranted on the span.
    const CAP: usize = 3200;
    const UNGRANTED_CAP: usize = 630;
    let (mut engine, front, rear, hero) = two_small_followers(FOLLOW_STOP, false);
    park_followers(&mut engine, [front, rear], hero, PARK);
    let (c, _) = crosser(&mut engine, [16.0, 0.0, 2.0], NORTH, five_files(), 10, 0);
    let units = [front, rear, c];
    let mut z = position(&engine, hero)[2];
    let mut ungranted = UngrantedInside::default();
    let mut was: Vec<[f32; 3]> = [front, rear].map(|u| route(&engine, u).anchor).to_vec();
    let (mut ticks, mut done, mut crossed) = (0, false, false);
    while !done && ticks < CAP {
        walk_hero_back(&mut engine, hero, &mut z);
        let routes: Vec<NavGroupRoute> = units
            .iter()
            .filter(|&&u| has_route(&engine, u))
            .map(|&u| route(&engine, u))
            .collect();
        assert_no_opposite_grants(ticks, &routes);
        assert_walked(ticks, &was, &routes);
        was = routes.iter().map(|r| r.anchor).collect();
        ungranted.tick(&routes);
        if let [a, b, third] = &routes[..]
            && let Some(own) = occupies(third)
        {
            crossed = true;
            assert!(
                [a, b]
                    .iter()
                    .all(|r| west_records(r).iter().all(|x| x.from_end == own.from_end)),
                "tick {ticks}: c enters against a reverser: {routes:?}"
            );
        }
        done = z <= 6.0
            && routes.len() == 3
            && routes.iter().all(|r| r.status == GroupRouteStatus::Arrived);
        ticks += 1;
    }
    assert!(crossed, "c crosses the span");
    assert!(
        done,
        "all three arrive within {CAP} ticks: {:?}",
        units.map(|u| route(&engine, u))
    );
    assert!(
        ungranted.longest < UNGRANTED_CAP,
        "ungranted on the span for {} ticks",
        ungranted.longest
    );
    assert_no_stale_records(&mut engine, &units);
}

/// The followers parked at their hero reverse while `units[2]`, T, comes the other way. T is never
/// granted a span a unit also records the other way, no span is granted both ways, no anchor jumps,
/// and every unit arrives within `cap` ticks.
fn reverse_against_a_crosser(engine: &mut Engine, units: &[EntityId], hero: EntityId, cap: usize) {
    let mut z = position(engine, hero)[2];
    let mut was: Vec<[f32; 3]> = units.iter().map(|&u| route(engine, u).anchor).collect();
    let (mut ticks, mut done) = (0, false);
    while !done && ticks < cap {
        walk_hero_back(engine, hero, &mut z);
        let routes: Vec<NavGroupRoute> = units.iter().map(|&u| route(engine, u)).collect();
        // Records of one span share its id.
        for own in routes[2].chokepoints.iter().filter(|c| c.granted) {
            assert!(
                routes[..2]
                    .iter()
                    .chain(&routes[3..])
                    .flat_map(|r| &r.chokepoints)
                    .all(|c| c.id != own.id || c.from_end == own.from_end),
                "tick {ticks}: T granted head-on: {routes:?}"
            );
        }
        assert_no_opposite_grants(ticks, &routes);
        assert_walked(ticks, &was, &routes);
        was = routes.iter().map(|r| r.anchor).collect();
        done = z <= 6.0 && routes.iter().all(|r| r.status == GroupRouteStatus::Arrived);
        ticks += 1;
    }
    assert!(
        done,
        "every unit arrives within {cap} ticks: {:?}",
        units.iter().map(|&u| route(engine, u)).collect::<Vec<_>>()
    );
}

/// Gives `unit`'s records the earliest lock key.
fn key_first(engine: &mut Engine, unit: EntityId) {
    let r = engine
        .world_mut()
        .get_mut::<NavGroupRoute>(unit)
        .unwrap()
        .unwrap();
    for c in &mut r.chokepoints {
        c.queued_since = Some(0);
    }
}

/// Advances with the hero held at its parked z until `done`.
fn wait_parked(engine: &mut Engine, hero: EntityId, done: impl Fn(&Engine) -> bool) {
    let z = position(engine, hero)[2];
    let mut ticks = 0;
    while !done(engine) {
        engine.advance_live();
        place_hero(engine, hero, z);
        ticks += 1;
        assert!(ticks < 3000, "the units get into place");
    }
}

/// T asks for the span while a reverser's new direction is not yet granted. T's `queued_since` is
/// edited to the earliest key: a reverser's new record inherits its old `queued_since`, so a unit
/// arriving later never holds the earlier key naturally.
#[test]
fn a_crosser_with_an_earlier_key_waits_for_two_reversers() {
    // Measured: 2243 ticks.
    const CAP: usize = 3400;
    let (mut engine, front, rear, hero) = two_small_followers(FOLLOW_STOP, false);
    park_followers(&mut engine, [front, rear], hero, PARK);
    let mut z = position(&engine, hero)[2];
    // Spawned any earlier, T is granted before the followers turn.
    while ![front, rear]
        .iter()
        .all(|&u| route(&engine, u).chokepoints.len() == 2)
    {
        walk_hero_back(&mut engine, hero, &mut z);
    }
    let (t, _) = crosser(&mut engine, [16.0, 0.0, 6.0], NORTH, five_files(), 10, 0);
    while !has_route(&engine, t) || west(&route(&engine, t)).is_none() {
        walk_hero_back(&mut engine, hero, &mut z);
    }
    key_first(&mut engine, t);
    reverse_against_a_crosser(&mut engine, &[front, rear, t], hero, CAP);
}

/// T is queued for the first bridge because U holds the second, and U releases it while the
/// reversers walk on the first ungranted. T's `queued_since` is edited to the earliest key: a
/// reverser's new record inherits its old `queued_since`, so a unit arriving later never holds the
/// earlier key naturally.
#[test]
fn a_crosser_held_by_a_second_span_waits_for_two_reversers() {
    // Measured: 2321 ticks.
    const CAP: usize = 3500;
    let (mut engine, front, rear, hero) = two_followers_behind_a_hero(
        &two_bridges(),
        FOLLOW_STOP,
        false,
        five_files(),
        10,
        [9.0, 4.0],
    );
    park_followers(&mut engine, [front, rear], hero, 29.6);
    let (u, _) = crosser(
        &mut engine,
        [24.0, 0.0, 56.0],
        [40.0, 0.0, 33.0],
        five_files(),
        10,
        0,
    );
    wait_parked(&mut engine, hero, |engine| {
        has_route(engine, u) && route(engine, u).chokepoints.iter().any(|c| c.granted)
    });
    let (t, _) = crosser(
        &mut engine,
        [16.0, 0.0, 2.0],
        [24.0, 0.0, 60.0],
        five_files(),
        10,
        0,
    );
    wait_parked(&mut engine, hero, |engine| {
        has_route(engine, t) && status(engine, t) == GroupRouteStatus::Queued
    });
    key_first(&mut engine, t);
    reverse_against_a_crosser(&mut engine, &[front, rear, t, u], hero, CAP);
}

/// O stands on the deck going north, edited to an `inside` record with no grant and no queue stamp,
/// as U, parked there, turns back south: U's new direction and O hold the span against each other.
#[test]
fn a_reverser_and_an_ungranted_occupant_going_the_other_way_do_not_deadlock() {
    // Measured: 1326 ticks.
    const CAP: usize = 2000;
    let (mut engine, u, hero) = follower_behind_a_hero(FOLLOW_STOP);
    wait_for_parking(&mut engine, u, hero);
    let (o, _) = crosser(&mut engine, [16.0, 0.0, 2.0], NORTH, five_files(), 10, 0);
    wait_parked(&mut engine, hero, |engine| {
        has_route(engine, o) && west(&route(engine, o)).is_some()
    });
    let r = engine
        .world_mut()
        .get_mut::<NavGroupRoute>(o)
        .unwrap()
        .unwrap();
    let record = r.chokepoints.iter_mut().find(|c| c.id[0] < 32.0).unwrap();
    record.phase = ChokepointPhase::Inside;
    record.granted = false;
    record.queued_since = None;
    r.anchor = [16.0, 0.0, 29.0];
    let mut z = position(&engine, hero)[2];
    let mut was = [u, o].map(|e| route(&engine, e).anchor);
    let (mut ticks, mut done, mut met) = (0, false, false);
    while !done && ticks < CAP {
        walk_hero_back(&mut engine, hero, &mut z);
        let routes = [u, o].map(|e| route(&engine, e));
        assert_no_opposite_grants(ticks, &routes);
        assert_walked(ticks, &was, &routes);
        was = [0, 1].map(|k| routes[k].anchor);
        met |=
            west_records(&routes[0]).len() == 2 && occupies(&routes[1]).is_some_and(|c| !c.granted);
        done = z <= 6.0 && routes.iter().all(|r| r.status == GroupRouteStatus::Arrived);
        ticks += 1;
    }
    assert!(met, "U turns while O is on the span");
    assert!(
        done,
        "both arrive within {CAP} ticks: {:?}",
        [u, o].map(|e| route(&engine, e))
    );
}

/// A unit of `members` from `at` to `goal`, once it records the west span.
fn recording_crosser(
    engine: &mut Engine,
    hero: EntityId,
    at: [f32; 3],
    goal: [f32; 3],
    layout: FormationLayout,
    members: usize,
) -> EntityId {
    let (unit, _) = crosser(engine, at, goal, layout, members, 0);
    wait_parked(engine, hero, |engine| {
        has_route(engine, unit) && west(&route(engine, unit)).is_some()
    });
    unit
}

/// Walks the parked follower's hero back to just short of the sector edge at z 32, past which the
/// follower turns.
fn walk_back_to_the_turn(engine: &mut Engine, hero: EntityId) {
    let mut z = position(engine, hero)[2];
    while z > 32.1 {
        walk_hero_back(engine, hero, &mut z);
    }
}

/// Edits `o` into an occupant with no grant: anchor and members at z `z` on the deck, its record
/// `inside`. With `older_key` it also still holds a grant of an earlier span, stamped before anyone,
/// so its chain's lock key is the earliest; without, it has no stamp and its key is the latest.
fn put_on_deck_ungranted(engine: &mut Engine, o: EntityId, z: f32, older_key: bool) {
    for body in members_of(engine, o) {
        teleport(engine, body, [16.0, 0.0, z]);
    }
    let r = engine
        .world_mut()
        .get_mut::<NavGroupRoute>(o)
        .unwrap()
        .unwrap();
    r.anchor = [16.0, 0.0, z];
    let record = r.chokepoints.iter_mut().find(|c| c.id[0] < 32.0).unwrap();
    record.phase = ChokepointPhase::Inside;
    record.granted = false;
    record.queued_since = None;
    if older_key {
        let earlier = RouteChokepoint {
            id: [60.0, 0.0, 10.0],
            phase: ChokepointPhase::Leaving,
            granted: true,
            queued_since: Some(0),
            entry: 0,
            exit: 0,
            left_m: 0.0,
            leave_at: [50.0, 0.0, 0.0],
            ..record.clone()
        };
        r.chokepoints.insert(0, earlier);
    }
}

/// The follower `units[0]`, parked on the west span, follows its hero back past the occupants `o`
/// among the rest of `units`. Within `cap` ticks every unit arrives with every body off the deck and
/// no record of the span left; without `releases`, an occupant too long to have walked its depth
/// past the span before its goal may keep one that holds nothing.
fn pass_ungranted_occupants(
    engine: &mut Engine,
    units: &[EntityId],
    o: &[EntityId],
    hero: EntityId,
    cap: usize,
    releases: bool,
) {
    let bodies: Vec<EntityId> = units.iter().flat_map(|&u| members_of(engine, u)).collect();
    let mut z = position(engine, hero)[2];
    let mut was: Vec<[f32; 3]> = units.iter().map(|&u| route(engine, u).anchor).collect();
    let (mut ticks, mut done, mut met) = (0, false, false);
    while !done && ticks < cap {
        walk_hero_back(engine, hero, &mut z);
        let routes: Vec<NavGroupRoute> = units.iter().map(|&u| route(engine, u)).collect();
        assert_no_opposite_grants(ticks, &routes);
        assert_walked(ticks, &was, &routes);
        met |= west_records(&routes[0]).len() == 2
            && units.iter().zip(&routes).any(|(u, r)| {
                o.contains(u)
                    && west_records(r)
                        .iter()
                        .any(|c| !c.granted && c.phase != ChokepointPhase::Ahead)
            });
        was = routes.iter().map(|r| r.anchor).collect();
        done = z <= 6.0
            && units.iter().zip(&routes).all(|(u, r)| {
                // An arrived unit with a fixed goal holds no span it is leaving.
                let kept = !releases && o.contains(u);
                r.status == GroupRouteStatus::Arrived
                    && west_records(r)
                        .iter()
                        .all(|c| kept && c.phase == ChokepointPhase::Leaving)
            })
            && bodies.iter().all(|&m| !on_west_deck(position(engine, m)));
        ticks += 1;
    }
    assert!(met, "the follower turns while an occupant is on the span");
    assert!(
        done,
        "every unit arrives clear of the deck within {cap} ticks: {:?}, bodies on it: {:?}",
        units.iter().map(|&u| route(engine, u)).collect::<Vec<_>>(),
        bodies
            .iter()
            .map(|&m| position(engine, m))
            .filter(|&p| on_west_deck(p))
            .collect::<Vec<_>>()
    );
    eprintln!("passed in {ticks} ticks");
    if releases {
        assert_no_stale_records(engine, units);
    }
}

fn one_occupant_against_a_reverser(older_key: bool, cap: usize) {
    let (mut engine, u, hero) = follower_behind_a_hero(FOLLOW_STOP);
    wait_for_parking(&mut engine, u, hero);
    let o = recording_crosser(&mut engine, hero, [16.0, 0.0, 2.0], NORTH, five_files(), 10);
    walk_back_to_the_turn(&mut engine, hero);
    put_on_deck_ungranted(&mut engine, o, 29.0, older_key);
    pass_ungranted_occupants(&mut engine, &[u, o], &[o], hero, cap, true);
}

#[test]
fn a_reverser_and_an_ungranted_occupant_with_a_later_key_both_arrive() {
    // Measured: 1216 ticks.
    one_occupant_against_a_reverser(false, 1850);
}

#[test]
fn a_reverser_and_an_ungranted_occupant_with_an_earlier_key_both_arrive() {
    // Measured: 1205 ticks.
    one_occupant_against_a_reverser(true, 1850);
}

/// G, queued at the north bank, is granted once the follower has turned its way, and passes the
/// occupant too.
#[test]
fn a_holder_a_reverser_and_an_ungranted_occupant_all_arrive() {
    // Measured: 2069 ticks.
    const CAP: usize = 3100;
    let (mut engine, u, hero) = follower_behind_a_hero(FOLLOW_STOP);
    wait_for_parking(&mut engine, u, hero);
    let g = recording_crosser(&mut engine, hero, NORTH, SOUTH, five_files(), 10);
    wait_parked(&mut engine, hero, |engine| {
        status(engine, g) == GroupRouteStatus::Queued
    });
    let o = recording_crosser(&mut engine, hero, [16.0, 0.0, 2.0], NORTH, five_files(), 10);
    walk_back_to_the_turn(&mut engine, hero);
    put_on_deck_ungranted(&mut engine, o, 29.0, true);
    pass_ungranted_occupants(&mut engine, &[u, o, g], &[o], hero, CAP, true);
}

#[test]
fn two_ungranted_occupants_going_opposite_ways_and_a_reverser_all_arrive() {
    // Measured: 1825 ticks.
    const CAP: usize = 2750;
    let (mut engine, u, hero) = follower_behind_a_hero(FOLLOW_STOP);
    wait_for_parking(&mut engine, u, hero);
    let first = recording_crosser(&mut engine, hero, [16.0, 0.0, 2.0], NORTH, five_files(), 10);
    let second = recording_crosser(&mut engine, hero, NORTH, SOUTH, five_files(), 10);
    walk_back_to_the_turn(&mut engine, hero);
    put_on_deck_ungranted(&mut engine, first, 29.0, true);
    put_on_deck_ungranted(&mut engine, second, 35.0, false);
    pass_ungranted_occupants(
        &mut engine,
        &[u, first, second],
        &[first, second],
        hero,
        CAP,
        true,
    );
}

/// Blocks of 100 on a 3 m bridge, the occupant with the earlier key.
#[test]
fn a_wide_reverser_and_a_wide_ungranted_occupant_clear_a_narrow_deck() {
    // Measured: 1440 ticks.
    const CAP: usize = 2200;
    let wide = FormationLayout::Block(FormationBlock { files: 10 });
    let (mut engine, u, hero) = follower_on(&narrow_bridge(), 0.0, wide.clone(), 100, [18.0, 23.0]);
    for (i, member) in members_of(&mut engine, u).into_iter().enumerate() {
        let at = [9.25 + (i % 10) as f32 * 1.5, 0.0, 17.0 - (i / 10) as f32];
        teleport(&mut engine, member, at);
    }
    wait_for_parking(&mut engine, u, hero);
    let o = recording_crosser(&mut engine, hero, [16.0, 0.0, 8.0], NORTH, wide, 100);
    walk_back_to_the_turn(&mut engine, hero);
    put_on_deck_ungranted(&mut engine, o, 29.0, true);
    pass_ungranted_occupants(&mut engine, &[u, o], &[o], hero, CAP, false);
}

/// Walks the hero to z [`PARK`] until `unit` has reached it, still holding the span.
fn wait_for_parking(engine: &mut Engine, unit: EntityId, hero: EntityId) {
    let mut ticks = 0;
    while !(has_route(engine, unit)
        && status(engine, unit) == GroupRouteStatus::Arrived
        && occupies(&route(engine, unit)).is_some())
    {
        engine.advance_live();
        let z = position(engine, hero)[2].min(PARK);
        place_hero(engine, hero, z);
        ticks += 1;
        assert!(ticks < 3000, "the follower reaches its hero on the span");
    }
}

/// Per tick, each follower's status and its records' `(from_end, granted)`.
type LockTrace = Vec<[(GroupRouteStatus, Vec<(u32, bool)>); 2]>;

/// The followers reversing on the span, with a side-1 unit crossing it northbound when `enemy`.
/// Returns their lock trace and the first tick an enemy member is within 3 m of one of theirs.
fn reversal_beside_an_enemy(enemy: bool) -> (LockTrace, usize) {
    const CAP: usize = 3000;
    let (mut engine, front, rear, hero) = two_small_followers(FOLLOW_STOP, false);
    let units = [front, rear];
    park_followers(&mut engine, units, hero, PARK);
    let other = enemy.then(|| crosser(&mut engine, [16.0, 0.0, 6.0], NORTH, five_files(), 10, 1));
    let theirs: Vec<EntityId> = units
        .iter()
        .flat_map(|&u| members_of(&mut engine, u))
        .collect();
    let start = units.map(|u| route(&engine, u).anchor[2]);
    let mut z = position(&engine, hero)[2];
    let mut trace = LockTrace::new();
    let (mut contact, mut crossed_records, mut done) = (usize::MAX, false, false);
    while !done && trace.len() < CAP {
        walk_hero_back(&mut engine, hero, &mut z);
        let routes = units.map(|u| route(&engine, u));
        assert_no_opposite_grants(trace.len(), &routes);
        if let Some((unit, members)) = &other {
            let near = members.iter().any(|&m| {
                theirs
                    .iter()
                    .any(|&t| planar(position(&engine, m), position(&engine, t)) < 3.0)
            });
            if near {
                contact = contact.min(trace.len());
            }
            crossed_records |= contact == usize::MAX
                && has_route(&engine, *unit)
                && west(&route(&engine, *unit)).is_some_and(|e| {
                    e.granted
                        && routes
                            .iter()
                            .all(|r| west_records(r).iter().any(|c| c.from_end != e.from_end))
                });
        }
        trace.push(routes.clone().map(|r| {
            let records = west_records(&r)
                .iter()
                .map(|c| (c.from_end, c.granted))
                .collect();
            (r.status, records)
        }));
        let hero_at = position(&engine, hero);
        done = z <= 6.0
            && [0, 1].iter().all(|&k| {
                routes[k].status == GroupRouteStatus::Arrived
                    && planar(routes[k].anchor, hero_at) < FOLLOW_STOP + 0.5
                    && routes[k].anchor[2] < start[k] - 10.0
            });
    }
    assert!(
        done,
        "enemy {enemy}: both followers arrive within {CAP} ticks: {:?}",
        units.map(|u| route(&engine, u))
    );
    if enemy {
        assert!(
            crossed_records,
            "the enemy holds a grant against both followers before they touch (contact {contact})"
        );
    }
    (trace, contact)
}

#[test]
fn an_enemy_group_on_the_span_leaves_two_reversers_unchanged() {
    let (alone, _) = reversal_beside_an_enemy(false);
    let (beside, contact) = reversal_beside_an_enemy(true);
    assert!(contact < usize::MAX, "the enemy reaches the followers");
    let both_ways = beside[..contact].iter().any(|tick| {
        tick.iter().all(|(_, records)| {
            records.iter().any(|r| r.0 == 0) && records.iter().any(|r| r.0 == 1)
        })
    });
    assert!(
        both_ways,
        "both turn on the span before contact (tick {contact})"
    );
    assert_eq!(alone[..contact], beside[..contact]);
}

/// Two full-width blocks of 100, narrowing to a long column for the bridge.
#[test]
fn two_wide_blocks_reversing_on_a_span_do_not_jam() {
    // Measured: 1530 ticks.
    const CAP: usize = 2300;
    let wide = FormationLayout::Block(FormationBlock { files: 10 });
    // Their 10 ranks start 1 m apart: at the formation's 1.5 m the two do not fit on the bank.
    let (mut engine, front, rear, hero) =
        two_followers_behind_a_hero(&long_bridges(), FOLLOW_STOP, false, wide, 100, [25.0, 13.0]);
    for (unit, z) in [(front, 25.0), (rear, 13.0)] {
        for (i, member) in members_of(&mut engine, unit).into_iter().enumerate() {
            let at = [9.25 + (i % 10) as f32 * 1.5, 0.0, z - 1.0 - (i / 10) as f32];
            teleport(&mut engine, member, at);
        }
    }
    reverse_on_the_span(&mut engine, [front, rear], hero, FOLLOW_STOP, PARK, CAP);
}

#[test]
fn two_followers_reversing_on_a_span_both_follow_their_hero_back_front_unit_first() {
    two_followers_reverse_on_a_span(0.0, false);
    two_followers_reverse_on_a_span(FOLLOW_STOP, false);
}

#[test]
fn two_followers_reversing_on_a_span_both_follow_their_hero_back_rear_unit_first() {
    two_followers_reverse_on_a_span(0.0, true);
    two_followers_reverse_on_a_span(FOLLOW_STOP, true);
}

/// Two units of one side facing each other mid-deck, each edited to hold the span both ways: a
/// granted `leaving` record the way it turned from and an unentered one the way it now goes, in two
/// chains with their own keys. Each unit's new key is earlier than the other's old one.
#[test]
fn opposite_holders_reversing_on_a_span_never_both_go() {
    // Measured: 1 072 ticks.
    const CAP: usize = 1600;
    let (mut engine, north_bound, south_bound) = opposite_banks(0);
    let units = [south_bound, north_bound];
    // (anchor z, `queued_since` of the old record, of the new one)
    for (unit, (z, old_since, new_since)) in units.into_iter().zip([(34.0, 5, 1), (30.0, 3, 2)]) {
        for member in members_of(&mut engine, unit) {
            teleport(&mut engine, member, [16.0, 0.0, z]);
        }
        let r = engine
            .world_mut()
            .get_mut::<NavGroupRoute>(unit)
            .unwrap()
            .unwrap();
        r.anchor = [16.0, 0.0, z];
        let mut new = west(r).expect("the route records the west bridge").clone();
        (new.phase, new.granted, new.queued_since) =
            (ChokepointPhase::Ahead, false, Some(new_since));
        // Off the window and walked far: the next record then starts a chain of its own.
        let old = RouteChokepoint {
            from_end: 1 - new.from_end,
            phase: ChokepointPhase::Leaving,
            granted: true,
            queued_since: Some(old_since),
            entry: 0,
            exit: 0,
            left_m: 100.0,
            leave_at: [50.0, 0.0, 0.0],
            ..new.clone()
        };
        r.chokepoints = vec![old, new];
    }
    let edited = units.map(|u| west(&route(&engine, u)).unwrap().from_end);
    let mut was = units.map(|u| route(&engine, u).anchor);
    let mut tick = 0;
    let arrived = run_until_arrived(&mut engine, &units, CAP, |engine| {
        let routes = units.map(|u| route(engine, u));
        for a in &routes[0].chokepoints {
            for b in &routes[1].chokepoints {
                assert!(
                    !(a.granted && b.granted && a.from_end != b.from_end)
                        || [a.from_end, b.from_end] == edited,
                    "tick {tick}: new opposite grants: {routes:?}"
                );
            }
        }
        assert_walked(tick, &was, &routes);
        let dz = [0, 1].map(|k| routes[k].anchor[2] - was[k][2]);
        was = [0, 1].map(|k| routes[k].anchor);
        assert!(
            !routes.iter().all(|r| on_west_deck(r.anchor))
                || dz.iter().any(|d| d.abs() < 1e-4)
                || (dz[0] > 0.0) == (dz[1] > 0.0),
            "tick {tick}: the anchors move against each other ({dz:?}): {routes:?}"
        );
        tick += 1;
    });
    assert!(arrived, "{:?}", units.map(|u| route(&engine, u)));
}

/// The unit entity stays where it was spawned, here on the deck: an arrived follower is clear of the
/// span once its anchor and members are.
#[test]
fn an_arrived_follower_spawned_on_a_span_releases_it_once_off() {
    let mut engine = engine_with(&long_bridges());
    let world = engine.world_mut();
    let hero = world.spawn();
    world
        .insert(
            hero,
            Transform {
                translation: [16.0, 0.0, 49.0],
                ..Transform::default()
            },
        )
        .unwrap();
    let group = serde_json::json!({
        "goal": { "entity": { "index": hero.index(), "generation": hero.generation() } },
        "speed": 3.0,
        "stop_distance": 0.0,
    });
    let (f, _) = spawn_formed(
        world,
        [16.0, 0.0, 32.0],
        formation_of(five_files()),
        group,
        25,
        4.0,
    );
    let mut ticks = 0;
    while !has_route(&engine, f) || status(&engine, f) != GroupRouteStatus::Arrived {
        engine.advance_live();
        ticks += 1;
        assert!(ticks < 1500, "the follower reaches its hero");
    }
    assert!(
        west(&route(&engine, f)).is_some_and(|c| c.phase == ChokepointPhase::Leaving),
        "it arrives still holding the span: {:?}",
        route(&engine, f)
    );
    let (other, _) = crosser(&mut engine, NORTH, SOUTH, five_files(), 10, 0);
    let mut granted = false;
    for _ in 0..1500 {
        engine.advance_live();
        granted =
            has_route(&engine, other) && west(&route(&engine, other)).is_some_and(|c| c.granted);
        if granted {
            break;
        }
    }
    assert!(
        west(&route(&engine, f)).is_none() && granted,
        "the follower releases the span: {:?}
{:?}",
        route(&engine, f),
        route(&engine, other)
    );
}

/// On the open road, with no span held, a hero stepping back behind its follower is followed as
/// before: the follower walks back to it.
#[test]
fn a_follower_on_the_open_road_walks_back_to_a_hero_stepping_behind_it() {
    let (mut engine, f, hero) = follower_behind_a_hero(0.0);
    let mut ticks = 0;
    loop {
        engine.advance_live();
        place_hero(&mut engine, hero, 18.0);
        ticks += 1;
        if has_route(&engine, f) && status(&engine, f) == GroupRouteStatus::Arrived {
            break;
        }
        assert!(
            ticks < 1500,
            "the follower reaches its hero: {:?}",
            route(&engine, f)
        );
    }
    assert!(occupies(&route(&engine, f)).is_none(), "no span is held");
    for _ in 0..120 {
        engine.advance_live();
        place_hero(&mut engine, hero, 16.0);
    }
    let r = route(&engine, f);
    assert!(
        planar(r.anchor, position(&engine, hero)) < 0.5,
        "the follower walks back to its hero: {r:?}"
    );
}

/// The follower is mid-deck, inside the span it was granted, when its hero walks back past it and
/// stops on the near bank just short of the entry, in the same sector, so nothing replans. The
/// follower still walks off the deck after it, and the far-bank unit is granted.
#[test]
fn a_follower_inside_a_span_walks_off_after_a_hero_stopping_behind_it() {
    let (mut engine, f, hero) = follower_behind_a_hero(FOLLOW_STOP);
    let mut ticks = 0;
    while !has_route(&engine, f) || route(&engine, f).anchor[2] < 30.0 {
        engine.advance_live();
        ticks += 1;
        assert!(ticks < 1500, "the follower walks onto the deck");
    }
    assert_eq!(
        occupies(&route(&engine, f)).map(|c| c.phase),
        Some(ChokepointPhase::Inside),
        "the follower is inside the span"
    );
    let (other, _) = crosser(&mut engine, NORTH, SOUTH, five_files(), 10, 0);
    let mut z = position(&engine, hero)[2];
    let (mut off_deck, mut granted) = (false, false);
    let arrived = run_until_arrived(&mut engine, &[other], 6000, |engine| {
        z = (z - 2.5 / 60.0).max(20.0);
        place_hero(engine, hero, z);
        off_deck |= route(engine, f).anchor[2] < 26.0;
        granted |= engine
            .world()
            .get::<NavGroupRoute>(other)
            .unwrap()
            .is_some_and(|r| west(r).is_some_and(|c| c.granted));
    });
    assert!(
        off_deck,
        "the follower leaves the deck: {:?}",
        route(&engine, f)
    );
    assert!(granted && arrived, "{:?}", route(&engine, other));
}

/// `b` queued behind `a` on the west bridge, then edited to stand 3 m inside the span from its north
/// entry with its record `inside` and not granted; `clear_trail` also drops its trail.
fn ungranted_occupant(clear_trail: bool) -> (Engine, EntityId, EntityId) {
    ungranted_occupant_on(engine_with(&long_bridges()), clear_trail)
}

/// [`ungranted_occupant`] on `engine`, a scene of [`long_bridges`].
fn ungranted_occupant_on(engine: Engine, clear_trail: bool) -> (Engine, EntityId, EntityId) {
    let (mut engine, a, b) = opposite_banks_on(engine, 0);
    b_queued_behind_a(&mut engine, a, b);
    let r = engine
        .world_mut()
        .get_mut::<NavGroupRoute>(b)
        .unwrap()
        .unwrap();
    let record = r.chokepoints.iter_mut().find(|c| c.id[0] < 32.0).unwrap();
    record.phase = ChokepointPhase::Inside;
    record.granted = false;
    let entry = record.enter_at;
    r.anchor = [entry[0], entry[1], entry[2] - 3.0];
    if clear_trail {
        r.trail.clear();
    }
    (engine, a, b)
}

/// While `a` occupies the span, `b` stands queued where it is, without planning again.
fn b_stands_while_a_occupies(engine: &mut Engine, a: EntityId, b: EntityId, anchor: [f32; 3]) {
    let plans = nav(engine).group_plans();
    let mut ticks = 0;
    while occupies(&route(engine, a)).is_some() {
        engine.advance_live();
        ticks += 1;
        assert!(ticks < 4000, "a releases the bridge");
        if occupies(&route(engine, a)).is_none() {
            break;
        }
        let r = route(engine, b);
        assert_eq!(r.status, GroupRouteStatus::Queued, "{r:?}");
        assert_eq!(r.anchor, anchor, "b stands inside: {r:?}");
        assert_eq!(nav(engine).group_plans(), plans, "no replan while it waits");
    }
}

#[test]
fn an_ungranted_occupant_stands_until_the_holder_passes() {
    for clear_trail in [false, true] {
        let (mut engine, a, b) = ungranted_occupant(clear_trail);
        let anchor = route(&engine, b).anchor;
        b_stands_while_a_occupies(&mut engine, a, b, anchor);
        assert!(run_until_arrived(&mut engine, &[a, b], 8000, |_| {}));
    }
}

#[test]
fn an_ungranted_occupant_starved_of_the_plan_budget_stands_and_resolves() {
    let budget_of_one = NavConfig {
        max_group_plans_per_tick: 1,
        ..config()
    };
    let (mut engine, a, b) =
        ungranted_occupant_on(engine_with_nav(&long_bridges(), budget_of_one), false);
    let anchor = route(&engine, b).anchor;
    // A distant unit that has waited longer takes this tick's plan.
    let world = engine.world_mut();
    let waiter = spawn_unit(world, [56.0, 0.0, 6.0], [56.0, 0.0, 12.0]);
    let waiting = NavGroupRoute {
        goal: [56.0, 0.0, 12.0],
        anchor: [56.0, 0.0, 6.0],
        status: GroupRouteStatus::Planning,
        planning_since: Some(0),
        ..NavGroupRoute::default()
    };
    world.insert(waiter, waiting).unwrap();
    // `b` needs a plan too, and does not get it this tick.
    retarget(&mut engine, b, [4.0, 0.0, 6.0]);
    engine.advance_live();
    assert_eq!(status(&engine, b), GroupRouteStatus::Planning);
    assert_ne!(status(&engine, waiter), GroupRouteStatus::Planning);
    assert_eq!(route(&engine, b).anchor, anchor, "b waits where it is");
    engine.advance_live();
    let r = route(&engine, b);
    assert_eq!(r.status, GroupRouteStatus::Queued, "{r:?}");
    assert_eq!(r.anchor, anchor, "b stands inside: {r:?}");
    b_stands_while_a_occupies(&mut engine, a, b, anchor);
    assert!(run_until_arrived(&mut engine, &[a, b], 8000, |_| {}));
}

#[test]
fn an_ungranted_occupant_never_jumps() {
    let (mut engine, a, b) = ungranted_occupant(false);
    let mut was = [a, b].map(|u| route(&engine, u).anchor);
    for tick in 0..200 {
        engine.advance_live();
        let routes = [a, b].map(|u| route(&engine, u));
        assert_walked(tick, &was, &routes);
        was = [0, 1].map(|k| routes[k].anchor);
    }
}

#[test]
fn a_granted_holder_never_stands_for_an_ungranted_intruder_with_an_older_stamp() {
    let (mut engine, a, b) = ungranted_occupant(true);
    {
        let r = engine
            .world_mut()
            .get_mut::<NavGroupRoute>(b)
            .unwrap()
            .unwrap();
        r.chokepoints
            .iter_mut()
            .find(|c| c.id[0] < 32.0)
            .unwrap()
            .queued_since = Some(0);
    }
    let mut ticks = 0;
    while occupies(&route(&engine, a)).is_some() {
        engine.advance_live();
        ticks += 1;
        assert!(ticks < 4000, "a leaves the bridge");
        let ra = route(&engine, a);
        if occupies(&ra).is_some() {
            assert_ne!(
                ra.status,
                GroupRouteStatus::Queued,
                "a stands for b: {ra:?}"
            );
        }
    }
    assert!(run_until_arrived(&mut engine, &[a, b], 8000, |_| {}));
}

/// The members of `unit`, by ascending id.
fn members_of(engine: &mut Engine, unit: EntityId) -> Vec<EntityId> {
    let mut ids: Vec<EntityId> = engine
        .world_mut()
        .query_ids::<(&GroupMember,)>()
        .filter(|(_, (m,))| m.group == Some(unit))
        .map(|(id, _)| id)
        .collect();
    ids.sort_unstable();
    ids
}

#[test]
fn a_unit_in_a_granted_span_walks_on_without_cohesion() {
    let (mut engine, a, _) = opposite_banks(0);
    let mut ticks = 0;
    while occupies(&route(&engine, a)).is_none() {
        engine.advance_live();
        ticks += 1;
        assert!(ticks < 4000, "a enters the bridge");
    }
    // Six of its ten members stop where they stand, so cohesion fails.
    for m in members_of(&mut engine, a).into_iter().take(6) {
        engine
            .world_mut()
            .get_mut::<NavAgent>(m)
            .unwrap()
            .unwrap()
            .speed = 0.0;
    }
    let mut last = route(&engine, a).anchor;
    let mut clearing = 0;
    loop {
        engine.advance_live();
        let r = route(&engine, a);
        let Some(c) = west(&r).filter(|c| c.granted && c.phase != ChokepointPhase::Ahead) else {
            break;
        };
        assert_ne!(r.anchor, last, "the anchor walks on in the span: {c:?}");
        assert_eq!(r.waiting_since, None, "{r:?}");
        last = r.anchor;
        clearing += 1;
        assert!(clearing < 4000, "a releases the bridge");
    }
    assert!(clearing > 60, "{clearing} ticks in or leaving the span");
    let waits = (0..120).any(|_| {
        engine.advance_live();
        route(&engine, a).waiting_since.is_some()
    });
    assert!(waits, "past the span the anchor waits for cohesion again");
}

/// A crossing the west bridge southward, then B (40 members) spawned behind its exit, queueing.
fn holders_column_and_queue() -> (Engine, EntityId, EntityId) {
    let mut engine = engine_with(&long_bridges());
    // A crosses south to a goal behind B's queue point, on the line along x 16.
    let (a, _) = crosser(&mut engine, NORTH, [16.0, 0.0, 10.0], five_files(), 20, 0);
    let mut ticks = 0;
    while !has_route(&engine, a) || occupies(&route(&engine, a)).is_none() {
        engine.advance_live();
        ticks += 1;
        assert!(ticks < 4000, "a enters the bridge");
    }
    // B queues 2 m before the entry, its column as wide as the deck and across A's exit.
    let (b, _) = spawn_formed(
        engine.world_mut(),
        [16.0, 0.0, 12.0],
        crate::formation::formation_of(five_files()),
        serde_json::json!({
            "goal": { "at": NORTH },
            "speed": 3.0,
            "queue_setback": 2.0,
            "side": 0,
        }),
        40,
        4.0,
    );
    (engine, a, b)
}

#[test]
fn a_queued_unit_lets_the_holders_column_out() {
    let (mut engine, a, b) = holders_column_and_queue();
    let mut queued = false;
    let mut out = 0;
    let arrived = run_until_arrived(&mut engine, &[a], 8000, |engine| {
        out += 1;
        queued |= engine
            .world()
            .get::<NavGroupRoute>(b)
            .unwrap()
            .is_some_and(|r| r.status == GroupRouteStatus::Queued);
    });
    assert!(queued, "b queues behind a");
    assert!(arrived, "{:?}", route(&engine, a));
    let members = members_of(&mut engine, a);
    let settled = |engine: &Engine| {
        members.iter().all(|&m| {
            let s = slot(engine, m);
            s.status == SlotStatus::InSlot && planar(position(engine, m), s.at) <= 1.0
        })
    };
    while !settled(&engine) {
        engine.advance_live();
        out += 1;
        assert!(out < 8000, "a's column settles");
    }
    // Measured: 620 ticks; 909 when B's members do not give way.
    assert!(
        out <= 760,
        "a's column settles {out} ticks after b appeared"
    );
}

/// B's last member is knocked across the river and cannot walk (speed 0) while B queues for A: its
/// rejoin makes no progress, yet it is never planned again while B yields to A, nor in the first
/// stall window after.
#[test]
fn a_member_yielding_to_the_holders_column_never_takes_the_stall_replan() {
    const STALL_TICKS: usize = 120; // 2 s at 60 Hz
    let (mut engine, a, b) = holders_column_and_queue();
    // A slower holder keeps B queued for longer than the stall window.
    engine
        .world_mut()
        .get_mut::<NavGroup>(a)
        .unwrap()
        .unwrap()
        .speed = 1.5;
    let knocked = *members_of(&mut engine, b).last().unwrap();
    let half_cell = 0.5 * nav(&engine).grid().unwrap().params().cell_size;
    let mut ticks = 0;
    while !has_route(&engine, b) || status(&engine, b) != GroupRouteStatus::Queued {
        engine.advance_live();
        ticks += 1;
        assert!(ticks < 4000, "b queues");
    }
    teleport(&mut engine, knocked, [8.0, 0.0, 44.0]);
    engine
        .world_mut()
        .get_mut::<NavAgent>(knocked)
        .unwrap()
        .unwrap()
        .speed = 0.0;
    // A stall replan keeps the goal's cell and plans the rejoin again: a new route, or the same one
    // with its progress window restarted although the member has not moved.
    let cell =
        |engine: &Engine, p: Option<[f32; 3]>| p.and_then(|p| nav(engine).grid()?.cell_of(p));
    let replanned = |engine: &Engine, was: &FormationSlot, now: &FormationSlot| {
        let window_restarted = was.stall.is_some_and(|w| {
            now.stall != Some(w) && planar(position(engine, knocked), w.at) <= half_cell
        });
        was.status == SlotStatus::Rejoining
            && cell(engine, was.rejoin_goal) == cell(engine, now.rejoin_goal)
            && (now.rejoin != was.rejoin || window_restarted)
    };
    let mut was = slot(&engine, knocked);
    let (mut yielding, mut after) = (0, 0);
    while after < STALL_TICKS {
        engine.advance_live();
        let now = slot(&engine, knocked);
        assert!(
            !replanned(&engine, &was, &now),
            "replanned: {was:?} -> {now:?}"
        );
        if after == 0 && status(&engine, b) == GroupRouteStatus::Queued {
            yielding += usize::from(now.status == SlotStatus::Rejoining);
        } else {
            after += 1;
        }
        was = now;
        assert!(yielding + after < 8000, "b stops queueing");
    }
    assert!(
        yielding > STALL_TICKS,
        "the member rejoins {yielding} ticks while b queues"
    );
}

use ludion_engine::NavSteering;

#[test]
fn a_rejoin_pushed_off_its_leg_at_a_corner_reaches_its_slot() {
    // A box over x 10..20, z 0..20: its north-west corner is (10, 20).
    let mut engine = engine_with(&[floor(), wall(10.0, 0.0, 20.0, 20.0)]);
    let world = engine.world_mut();
    let unit = world.spawn();
    world
        .insert(
            unit,
            Transform {
                translation: [13.0, 0.0, 26.0],
                ..Transform::default()
            },
        )
        .unwrap();
    world.insert(unit, Group::default()).unwrap();
    world.insert(unit, crate::formation::block(1)).unwrap();
    let m = world.spawn();
    world
        .insert(
            m,
            Transform {
                translation: [9.5, 0.0, 16.5],
                ..Transform::default()
            },
        )
        .unwrap();
    world
        .insert(
            m,
            GroupMember {
                group: Some(unit),
                role: 0,
            },
        )
        .unwrap();
    world.insert(m, member_agent(2.0)).unwrap();
    let mut ticks = 0;
    while engine
        .world()
        .get::<FormationSlot>(m)
        .unwrap()
        .is_none_or(|s| s.status != SlotStatus::Rejoining)
    {
        engine.advance_live();
        ticks += 1;
        assert!(
            ticks < 20,
            "{:?}",
            engine.world().get::<FormationSlot>(m).unwrap()
        );
    }
    // The rejoin of the scenario's stall: from the member's node centre, a string-pulled leg to a
    // waypoint one column east and past the corner; avoidance has pushed the member 0.45 m east.
    let at = slot(&engine, m).at;
    let leg = [[9.5, 0.0, 16.5], [10.5, 0.0, 24.5], at];
    {
        let grid = nav(&engine).grid().unwrap();
        assert!(
            ludion_nav::walkable_line(grid, leg[0], leg[1]),
            "the leg is walkable from the node centre"
        );
        assert!(
            !ludion_nav::walkable_line(grid, [9.95, 0.0, 16.5], leg[1]),
            "but not from the pushed member"
        );
    }
    let s = engine
        .world_mut()
        .get_mut::<FormationSlot>(m)
        .unwrap()
        .unwrap();
    s.rejoin = leg.to_vec();
    s.rejoin_index = 1;
    s.rejoin_goal = Some(at);
    teleport(&mut engine, m, [9.95, 0.0, 16.5]);
    let mut still = 0;
    for _ in 0..600 {
        engine.advance_live();
        let v = engine
            .world()
            .get::<NavSteering>(m)
            .unwrap()
            .unwrap()
            .velocity;
        if slot(&engine, m).status == SlotStatus::Rejoining && v == [0.0; 3] {
            still += 1;
            // The seek fallback keeps it walking; without it, it stands until the stall replan.
            assert!(still <= 2, "stood {still} ticks while rejoining");
        } else {
            still = 0;
        }
        if slot(&engine, m).status == SlotStatus::InSlot {
            return;
        }
    }
    panic!(
        "not in its slot: {:?} at {:?}",
        slot(&engine, m),
        position(&engine, m)
    );
}

/// `REJOIN_STALL_S` (2 s) at the 60 Hz tick.
const STALL_TICKS: u64 = 120;

#[test]
fn a_rejoin_whose_leg_is_walled_off_replans_after_the_stall_timeout() {
    let mut engine = knocked_unit();
    let knocked = loop {
        engine.advance_live();
        if let Some(k) = engine
            .world_mut()
            .query_ids::<(&FormationSlot,)>()
            .find(|(_, (s,))| s.status == SlotStatus::Rejoining)
            .map(|(id, _)| id)
        {
            break k;
        }
    };
    for _ in 0..10 {
        engine.advance_live();
    }
    // A wall across the current leg, 2 m ahead of the member.
    let walled = slot(&engine, knocked);
    let p = position(&engine, knocked);
    let to = walled.rejoin[walled.rejoin_index as usize];
    let d = planar(p, to);
    let ahead = [
        p[0] + (to[0] - p[0]) / d * 2.5,
        1.0,
        p[2] + (to[2] - p[2]) / d * 2.5,
    ];
    spawn_static(engine.world_mut(), ahead, [2.0, 1.0, 2.0]);
    let mut stopped: Option<u64> = None;
    let mut replanned = false;
    for t in 0..1500u64 {
        engine.advance_live();
        let s = slot(&engine, knocked);
        let v = engine
            .world()
            .get::<NavSteering>(knocked)
            .unwrap()
            .unwrap()
            .velocity;
        if !replanned && s.rejoin != walled.rejoin {
            let since = stopped.expect("the member stopped before replanning");
            assert!(
                t - since <= STALL_TICKS + 5,
                "replanned {} ticks after stopping",
                t - since
            );
            replanned = true;
        }
        if !replanned {
            if v == [0.0; 3] {
                stopped.get_or_insert(t);
            } else {
                stopped = None;
            }
        }
        if replanned && s.status == SlotStatus::InSlot {
            return;
        }
    }
    panic!(
        "replanned {replanned}, not in its slot: {:?}",
        slot(&engine, knocked)
    );
}

// ---- Off-centre crossings ----

/// A river over `z 26..38` crossed by one 3 m wide, 12 m long bridge at `x 15..18`.
fn narrow_bridge() -> Vec<Block> {
    vec![
        floor(),
        wall(0.0, 26.0, 15.0, 38.0),
        wall(18.0, 26.0, 64.0, 38.0),
    ]
}

/// The engine's chokepoints for its grid, computed as `nav_group_step`'s coarse layer does.
fn chokepoints_of(engine: &Engine) -> (ludion_nav::NavGrid, ludion_nav::Chokepoints) {
    let grid = nav(engine).grid().unwrap().clone();
    let clearance = ludion_nav::Clearance::compute(&grid, SECTOR_CELLS);
    let chokepoints =
        ludion_nav::Chokepoints::compute(&grid, &clearance, config().chokepoint_width);
    (grid, chokepoints)
}

/// The nodes under the route's legs, sampled every quarter metre.
fn nodes_under(grid: &ludion_nav::NavGrid, r: &NavGroupRoute) -> Vec<ludion_nav::NodeId> {
    let mut out = Vec::new();
    for w in r.waypoints.windows(2) {
        let steps = (planar(w[0], w[1]) * 4.0).ceil().max(1.0) as usize;
        for k in 0..=steps {
            let t = k as f32 / steps as f32;
            let p = [
                w[0][0] + (w[1][0] - w[0][0]) * t,
                0.0,
                w[0][2] + (w[1][2] - w[0][2]) * t,
            ];
            out.extend(grid.node_at(p));
        }
    }
    out
}

/// Whether the route's legs pass a node of a chokepoint's span that is off its centre line.
fn passes_off_centre(engine: &Engine, r: &NavGroupRoute) -> bool {
    let (grid, chokepoints) = chokepoints_of(engine);
    nodes_under(&grid, r).into_iter().any(|n| {
        chokepoints.chokepoint_at(&grid, n).is_none() && chokepoints.span_at(&grid, n).is_some()
    })
}

#[test]
fn an_off_centre_crossing_records_the_chokepoint_and_queues_the_other_way() {
    let mut engine = engine_with(&narrow_bridge());
    let a = spawn_unit(engine.world_mut(), [4.0, 0.0, 8.0], [28.0, 0.0, 60.0]);
    let b = spawn_unit(engine.world_mut(), [28.0, 0.0, 62.0], [4.0, 0.0, 4.0]);
    engine.advance_live();
    let (mut a_recorded, mut a_off_centre, mut b_queued) = (false, false, false);
    let mut b_early = false;
    let arrived = run_until_arrived(&mut engine, &[a, b], 4000, |engine| {
        let (ra, rb) = (route(engine, a), route(engine, b));
        if (24.0..=40.0).contains(&ra.anchor[2]) {
            a_recorded |= !ra.chokepoints.is_empty();
            a_off_centre |= passes_off_centre(engine, &ra);
        }
        if let (Some(ca), Some(cb)) = (
            ra.chokepoints
                .first()
                .filter(|c| c.phase != ChokepointPhase::Ahead),
            rb.chokepoints
                .first()
                .filter(|c| c.phase != ChokepointPhase::Ahead),
        ) {
            assert_eq!(
                ca.from_end, cb.from_end,
                "both inside, opposite ways: {ra:?} {rb:?}"
            );
        }
        b_queued |= rb.status == GroupRouteStatus::Queued;
        b_early |= rb
            .chokepoints
            .first()
            .is_some_and(|c| rb.anchor[2] > c.enter_at[2]);
    });
    assert!(
        b_early,
        "b records the bridge before its anchor reaches the entry"
    );
    assert!(a_off_centre, "the path runs along the bridge's edge");
    assert!(a_recorded, "the off-centre crossing records the bridge");
    assert!(b_queued, "the opposite unit queues behind it");
    assert!(arrived, "{:?} {:?}", route(&engine, a), route(&engine, b));
}

#[test]
fn a_unit_walking_past_the_mouth_records_no_chokepoint() {
    let mut engine = engine_with(&narrow_bridge());
    let unit = spawn_unit(engine.world_mut(), [2.0, 0.0, 24.5], [40.0, 0.0, 24.5]);
    let mut off_centre = false;
    let arrived = walk_until_arrived(&mut engine, unit, 4000, |engine, r| {
        assert!(r.chokepoints.is_empty(), "{r:?}");
        off_centre |= passes_off_centre(engine, r);
    });
    assert!(
        off_centre,
        "the path passes the bridge's corridor at its mouth"
    );
    assert!(arrived, "{:?}", route(&engine, unit));
}

// ---- Consecutive spans, back-outs and unreachable occupants ----

fn engine_over(blocks: &[Block], nx: u32, nz: u32) -> Engine {
    let mut engine = Engine::builder()
        .components(formation::register)
        .nav(NavConfig { nx, nz, ..config() })
        .system(
            "spatial3d_rebuild",
            spatial3d::rebuild::<Transform, TransformHierarchy>,
        )
        .system("nav_update", nav_update)
        .system("nav_group_step", nav_group_step)
        .system("formation_step", formation_step)
        .system("nav_steer", nav_steer)
        .system("mover", mover)
        .build()
        .expect("boots");
    engine.load_inline_scene(&scene(blocks)).unwrap();
    engine
}

/// `ludion-nav`'s narrow T on a 96 x 80 m floor: a left room (`x 0..20`, `z 22..42`), a right room
/// (`x 76..96`) and a bottom room (`x 38..58`, `z 60..80`), joined by a 4 m corridor across
/// (`z 30..34`) and a 4 m stem down from it (`x 46..50`).
fn narrow_t() -> Vec<Block> {
    vec![
        block([48.0, -0.5, 40.0], [48.0, 0.5, 40.0]),
        wall(0.0, 0.0, 96.0, 22.0),
        wall(20.0, 22.0, 76.0, 30.0),
        wall(20.0, 34.0, 46.0, 42.0),
        wall(50.0, 34.0, 76.0, 42.0),
        wall(0.0, 42.0, 46.0, 60.0),
        wall(50.0, 42.0, 96.0, 60.0),
        wall(0.0, 60.0, 38.0, 80.0),
        wall(58.0, 60.0, 96.0, 80.0),
    ]
}

/// Two rivers: one over `z 20..28` with a 6 m bridge at `x 13..19`, a 10 m plaza over `z 28..38`
/// (wide enough not to be narrow itself), and one over `z 38..46` with a 6 m bridge at `x 21..27`.
fn two_bridges() -> Vec<Block> {
    vec![
        floor(),
        wall(0.0, 20.0, 13.0, 28.0),
        wall(19.0, 20.0, 64.0, 28.0),
        wall(0.0, 38.0, 21.0, 46.0),
        wall(27.0, 38.0, 64.0, 46.0),
    ]
}

/// What [`opposite_through_two_spans`] saw.
#[derive(Debug)]
struct TwoSpans {
    /// Per unit, whether its route ever held two records of different spans at once.
    two_records: [bool; 2],
    queued: bool,
    /// New windows lying in more sectors than `group_window_sectors`: lengthened so as not to cut
    /// a chain of spans.
    lengthened: u32,
    /// The largest gap between two recorded spans less the reach that chains them (negative when
    /// every pair chains).
    widest_gap: f32,
    arrived: bool,
}

impl Default for TwoSpans {
    fn default() -> Self {
        Self {
            two_records: [false; 2],
            queued: false,
            lengthened: 0,
            widest_gap: f32::MIN,
            arrived: false,
        }
    }
}

/// `NavGroup.queue_setback`'s default.
const QUEUE_SETBACK: f32 = 10.0;

/// Planar metres along `wp` from where `a`'s span ends to where `b`'s begins.
fn along_waypoints(wp: &[[f32; 3]], a: &RouteChokepoint, b: &RouteChokepoint) -> f32 {
    let (leg_a, leg_b) = ((a.exit as usize).saturating_sub(1), b.entry as usize);
    if leg_b <= leg_a {
        return planar(a.leave_at, b.enter_at);
    }
    let mut d = planar(a.leave_at, wp[leg_a + 1]);
    for k in leg_a + 1..leg_b {
        d += planar(wp[k], wp[k + 1]);
    }
    d + planar(wp[leg_b], b.enter_at)
}

/// How many sectors the nodes under the route's window lie in.
fn window_sectors(engine: &Engine, r: &NavGroupRoute) -> usize {
    let nav = nav(engine);
    let (Some(grid), Some(graph)) = (nav.grid(), nav.sector_graph("")) else {
        return 0;
    };
    let mut sectors: Vec<u32> = nodes_under(grid, r)
        .into_iter()
        .map(|n| graph.region_of(grid, n).0)
        .collect();
    sectors.sort_unstable();
    sectors.dedup();
    sectors.len()
}

/// Runs two opposite units of one side to their goals, asserting they never occupy one span in
/// opposite directions at once.
fn opposite_through_two_spans(engine: &mut Engine, units: [EntityId; 2], limit: usize) -> TwoSpans {
    let mut seen = TwoSpans::default();
    for _ in 0..5 {
        engine.advance_live();
    }
    let mut before: Vec<NavGroupRoute> = units.iter().map(|&u| route(engine, u)).collect();
    for r in &before {
        if window_sectors(engine, r) > config().group_window_sectors as usize {
            seen.lengthened += 1;
        }
    }
    seen.arrived = run_until_arrived(engine, &units, limit, |engine| {
        let now: Vec<NavGroupRoute> = units.iter().map(|&u| route(engine, u)).collect();
        for k in 0..2 {
            let records = &now[k].chokepoints;
            for w in records.windows(2) {
                if w[0].id == w[1].id || w[0].phase != ChokepointPhase::Ahead {
                    continue;
                }
                seen.two_records[k] = true;
                // The gap from the first span's end to the second's start, along the waypoints,
                // against the reach that chains them at the unit's current (narrowed) depth.
                let gap = along_waypoints(&now[k].waypoints, &w[0], &w[1]);
                let keep = slot_depth(engine, units[k]) + 2.0 * crate::formation::SPACING[1];
                seen.widest_gap = seen.widest_gap.max(gap - (QUEUE_SETBACK + keep));
            }
            seen.queued |= now[k].status == GroupRouteStatus::Queued;
            if now[k].waypoints != before[k].waypoints
                && window_sectors(engine, &now[k]) > config().group_window_sectors as usize
            {
                seen.lengthened += 1;
            }
        }
        // An arrived route holds no span.
        let held = |r: &NavGroupRoute| {
            r.chokepoints
                .iter()
                .filter(|c| {
                    c.phase != ChokepointPhase::Ahead && r.status != GroupRouteStatus::Arrived
                })
                .cloned()
                .collect::<Vec<_>>()
        };
        for ca in held(&now[0]).iter() {
            for cb in held(&now[1]).iter() {
                assert!(
                    ca.id != cb.id || ca.from_end == cb.from_end,
                    "both occupy one span, opposite ways: {:?} {:?}",
                    now[0],
                    now[1]
                );
            }
        }
        before = now;
    });
    seen
}

fn assert_two_spans(seen: &TwoSpans, engine: &Engine, units: [EntityId; 2]) {
    eprintln!("{seen:?}");
    assert!(
        seen.two_records[0] && seen.two_records[1],
        "both routes record two spans: {seen:?}"
    );
    assert!(seen.queued, "one unit queues");
    assert!(seen.widest_gap < 0.0, "the two spans chain: {seen:?}");
    assert!(seen.lengthened > 0, "a window was lengthened: {seen:?}");
    assert!(
        seen.arrived,
        "both arrive: {:?} {:?}",
        route(engine, units[0]),
        route(engine, units[1])
    );
}

#[test]
fn opposite_units_through_a_narrow_t_do_not_deadlock() {
    let mut engine = engine_over(&narrow_t(), 96, 80);
    let (left, bottom) = ([10.0, 0.0, 32.0], [48.0, 0.0, 72.0]);
    let (a, _) = crosser(&mut engine, left, bottom, five_files(), 10, 0);
    let (b, _) = crosser(&mut engine, bottom, left, five_files(), 10, 0);
    let seen = opposite_through_two_spans(&mut engine, [a, b], 12000);
    assert_two_spans(&seen, &engine, [a, b]);
}

#[test]
fn opposite_units_over_two_bridges_and_a_short_plaza_do_not_deadlock() {
    let mut engine = engine_with(&two_bridges());
    for _ in 0..5 {
        engine.advance_live();
    }
    let (_, chokepoints) = chokepoints_of(&engine);
    assert_eq!(
        chokepoints.list().len(),
        2,
        "the bridges are separate chokepoints: {:?}",
        chokepoints.list()
    );
    let (south, north) = ([16.0, 0.0, 6.0], [24.0, 0.0, 58.0]);
    let (a, _) = crosser(&mut engine, south, north, five_files(), 10, 0);
    let (b, _) = crosser(&mut engine, north, south, five_files(), 10, 0);
    let seen = opposite_through_two_spans(&mut engine, [a, b], 12000);
    assert_two_spans(&seen, &engine, [a, b]);
}

/// The route's record of the narrow T's stem (its span reaches below the corridor), if any.
fn stem(r: &NavGroupRoute) -> Option<RouteChokepoint> {
    r.chokepoints
        .iter()
        .find(|c| c.enter_at[2].max(c.leave_at[2]) > 40.0)
        .cloned()
}

fn holds(r: &NavGroupRoute, c: &RouteChokepoint) -> bool {
    c.phase != ChokepointPhase::Ahead && r.status != GroupRouteStatus::Arrived
}

/// A crosses the T's corridor left to right; C comes up the stem toward the right room, the same
/// way as A on the right arm. With A's anchor at the junction and C inside the stem, A's goal
/// moves to the bottom room: A's held chain gains the stem, which C holds the other way.
#[test]
fn a_unit_retargeted_at_the_junction_waits_for_the_arm_held_the_other_way() {
    let mut engine = engine_over(&narrow_t(), 96, 80);
    let (left, right, bottom) = ([10.0, 0.0, 32.0], [86.0, 0.0, 32.0], [48.0, 0.0, 72.0]);
    let (a, _) = crosser(&mut engine, left, right, five_files(), 10, 0);
    let (c, _) = crosser(&mut engine, bottom, bottom, five_files(), 10, 0);
    let set_goal = |engine: &mut Engine, unit: EntityId, at: [f32; 3]| {
        engine
            .world_mut()
            .get_mut::<NavGroup>(unit)
            .unwrap()
            .unwrap()
            .goal
            .at = Some(at);
    };
    for _ in 0..5 {
        engine.advance_live();
    }
    let (mut c_sent, mut retargeted) = (false, false);
    let (mut queued, mut c_released, mut a_entered) = (false, false, false);
    let arrived = run_until_arrived(&mut engine, &[a, c], 12000, |engine| {
        let (ra, rc) = (route(engine, a), route(engine, c));
        if !c_sent {
            if ra.anchor[0] > 26.0 {
                set_goal(engine, c, right);
                c_sent = true;
            }
            return;
        }
        let c_stem = stem(&rc).filter(|s| holds(&rc, s));
        if !retargeted {
            let at_junction = (44.0..=50.0).contains(&ra.anchor[0]);
            let holds_left = ra
                .chokepoints
                .iter()
                .any(|r| r.enter_at[0].min(r.leave_at[0]) < 40.0 && holds(&ra, r));
            if at_junction
                && holds_left
                && c_stem
                    .as_ref()
                    .is_some_and(|s| s.phase == ChokepointPhase::Inside)
            {
                set_goal(engine, a, bottom);
                retargeted = true;
            }
            assert!(
                ra.anchor[0] < 52.0,
                "A passed the junction before C held the stem: {rc:?}"
            );
            return;
        }
        let a_stem = stem(&ra).filter(|s| holds(&ra, s));
        if let (Some(sa), Some(sc)) = (&a_stem, &c_stem) {
            assert_eq!(
                sa.from_end, sc.from_end,
                "both hold the stem, opposite ways: {ra:?} {rc:?}"
            );
        }
        queued |= ra.status == GroupRouteStatus::Queued && c_stem.is_some();
        c_released |= stem(&rc).is_none();
        if a_stem.is_some() {
            assert!(
                c_released,
                "A entered the stem before C released it: {ra:?} {rc:?}"
            );
            a_entered = true;
        }
    });
    assert!(
        retargeted,
        "A was retargeted at the junction: {:?}",
        route(&engine, a)
    );
    assert!(queued, "A queued for the stem");
    assert!(a_entered, "A entered the stem after C released it");
    assert!(
        arrived,
        "both arrive: {:?} {:?}",
        route(&engine, a),
        route(&engine, c)
    );
}

/// Ticks per second of the engine's fixed step.
const TICK_HZ: f32 = 60.0;

#[test]
fn a_jump_back_drops_the_trail_over_the_closure_and_members_past_it_rejoin() {
    let mut engine = engine_with(&long_bridges());
    let (unit, members) = crosser(&mut engine, [16.0, 0.0, 8.0], NORTH, five_files(), 10, 0);
    assert_records_the_bridge(&mut engine, unit);
    let timeout = (5.0 * TICK_HZ) as usize;
    let (mut closed, mut east) = (false, false);
    let (mut still, mut longest) = (0usize, 0usize);
    let mut last_anchor = route(&engine, unit).anchor;
    let arrived = run_until_arrived(&mut engine, &[unit], 8000, |engine| {
        let r = route(engine, unit);
        // The blocker's north edge lies behind the anchor's node centre by less than the agent
        // radius, so it blocks that node; front-rank members stand past the edge.
        let centre = r.anchor[2].floor() + 0.5;
        if !closed && r.anchor[2] >= 32.0 && r.anchor[2] >= centre {
            assert!(r.anchor[0] < 20.0, "on the west bridge: {r:?}");
            let edge = centre - 0.3;
            let beyond = members
                .iter()
                .filter(|&&m| position(engine, m)[2] > edge)
                .count();
            if beyond == 0 {
                return;
            }
            spawn_blocker(
                engine.world_mut(),
                [16.0, 0.5, 0.5 * (26.0 + edge)],
                [3.0, 1.5, 0.5 * (edge - 26.0)],
            );
            closed = true;
            return;
        }
        if !closed {
            return;
        }
        let grid = nav(engine).grid().unwrap();
        if nav(engine).group_plans() >= 2 {
            for &p in &r.trail {
                if let Some(n) = grid.node_at(p) {
                    assert_ne!(
                        grid.mark(n),
                        ludion_nav::NodeMark::Block,
                        "a trail point on the closure: {r:?}"
                    );
                }
            }
        }
        if r.status == GroupRouteStatus::Following && r.anchor == last_anchor {
            still += 1;
            longest = longest.max(still);
        } else {
            still = 0;
        }
        last_anchor = r.anchor;
        east |= (26.0..=38.0).contains(&r.anchor[2]) && r.anchor[0] > 44.0;
    });
    assert!(closed, "the bridge closed behind the first ranks");
    assert!(east, "crosses the east bridge: {:?}", route(&engine, unit));
    assert!(arrived, "{:?}", route(&engine, unit));
    assert!(
        longest <= timeout + 1,
        "the anchor paused {longest} ticks, over the cohesion timeout"
    );
    assert!(
        settle(&mut engine, &members, 3000, |_| {}),
        "every member back in its slot"
    );
    assert_eq!(reported(&engine, code::FORMATION_MEMBER_STRANDED), 0);
}

#[test]
fn an_unreachable_unit_inside_a_span_keeps_holding_it() {
    let mut engine = engine_with(&long_bridges());
    let world = engine.world_mut();
    let marker = world.spawn();
    world
        .insert(
            marker,
            Transform {
                translation: NORTH,
                ..Transform::default()
            },
        )
        .unwrap();
    let (a, _) = spawn_formed(
        engine.world_mut(),
        [16.0, 0.0, 14.0],
        crate::formation::formation_of(five_files()),
        serde_json::json!({
            "goal": { "entity": { "index": marker.index(), "generation": marker.generation() } },
            "speed": 3.0,
        }),
        10,
        4.0,
    );
    let (b, _) = crosser(&mut engine, [16.0, 0.0, 62.0], SOUTH, five_files(), 10, 0);
    assert_records_the_bridge(&mut engine, a);
    let mut lost = false;
    for _ in 0..4000 {
        engine.advance_live();
        let ra = route(&engine, a);
        // The goal is lost once b waits behind a, a inside the span.
        if occupies(&ra).is_some_and(|c| c.phase == ChokepointPhase::Inside)
            && status(&engine, b) == GroupRouteStatus::Queued
        {
            engine.world_mut().despawn(marker).unwrap();
            lost = true;
            break;
        }
    }
    assert!(lost, "a entered the west bridge with b queued behind it");
    let mut stood = false;
    for _ in 0..900 {
        engine.advance_live();
        let ra = route(&engine, a);
        if ra.status != GroupRouteStatus::Unreachable {
            assert!(!stood, "a stays unreachable: {ra:?}");
            continue;
        }
        stood = true;
        let record = west(&ra).unwrap_or_else(|| panic!("a keeps the bridge: {ra:?}"));
        assert_eq!(record.phase, ChokepointPhase::Leaving, "{ra:?}");
        let rb = route(&engine, b);
        assert_eq!(rb.status, GroupRouteStatus::Queued, "{rb:?}");
    }
    assert!(stood, "a stands unreachable: {:?}", route(&engine, a));
    assert_eq!(reported(&engine, code::NAV_GROUP_GOAL_LOST), 1);
}

#[test]
fn members_under_a_dropped_blocker_walk_off_it() {
    let mut engine = engine_with(&[floor()]);
    let at = [32.0, 0.0, 20.0];
    let (unit, members) = spawn_formed(
        engine.world_mut(),
        at,
        crate::formation::formation_of(five_files()),
        serde_json::json!({ "goal": { "at": at }, "speed": 3.0 }),
        10,
        4.0,
    );
    assert!(walk_until_arrived(&mut engine, unit, 600, |_, _| {}));
    assert!(settle(&mut engine, &members, 1200, |_| {}));
    let anchor = route(&engine, unit).anchor;
    // Over the front rank and a little ahead of it.
    spawn_blocker(
        engine.world_mut(),
        [anchor[0], 0.5, anchor[2] - 0.2],
        [4.0, 1.5, 0.8],
    );
    let rejoins = |engine: &Engine| -> Vec<Vec<[f32; 3]>> {
        members.iter().map(|&m| slot(engine, m).rejoin).collect()
    };
    let mut last = rejoins(&engine);
    let mut writes = vec![0usize; members.len()];
    engine.advance_live();
    let blocked = |engine: &Engine, m: EntityId| {
        let grid = nav(engine).grid().unwrap();
        grid.node_at(position(engine, m))
            .is_some_and(|n| grid.is_blocked(n))
    };
    let on_block = |engine: &Engine| members.iter().filter(|&&m| blocked(engine, m)).count();
    assert!(on_block(&engine) > 0, "the blocker covers some members");
    let mut count_writes = |engine: &Engine, last: &mut Vec<Vec<[f32; 3]>>| {
        let now = rejoins(engine);
        for (k, &m) in members.iter().enumerate() {
            if blocked(engine, m) && now[k] != last[k] {
                writes[k] += 1;
            }
        }
        *last = now;
    };
    count_writes(&engine, &mut last);
    // Members whose slots lie under the blocker strand once off it (their slot is unreachable);
    // the escape itself is what this checks.
    let mut walked_off = false;
    for _ in 0..600 {
        engine.advance_live();
        count_writes(&engine, &mut last);
        if on_block(&engine) == 0 {
            walked_off = true;
            break;
        }
    }
    assert!(walked_off, "every member walked off the blocked nodes");
    assert!(
        writes.iter().all(|&w| w <= 1),
        "each escape's rejoin is written once, not every tick: {writes:?}"
    );
}

/// The node `p` stands on is closed by a blocker.
fn on_blocked_node(engine: &Engine, p: [f32; 3]) -> bool {
    let grid = nav(engine).grid().unwrap();
    grid.node_at(p).is_some_and(|n| grid.is_blocked(n))
}

#[test]
fn a_stale_rejoin_under_a_dropped_blocker_is_replaced_by_an_escape() {
    let (mut engine, _, members) = settled_by_a_wall();
    let knocked = members[4];
    teleport(&mut engine, knocked, [41.0, 0.0, 34.0]);
    // Mid-rejoin: a few ticks into a route around one end of the wall.
    let mut ticks_rejoining = 0;
    for _ in 0..300 {
        engine.advance_live();
        let s = slot(&engine, knocked);
        if s.status == SlotStatus::Rejoining && s.rejoin_index >= 1 {
            ticks_rejoining += 1;
            if ticks_rejoining == 10 {
                break;
            }
        }
    }
    assert_eq!(ticks_rejoining, 10, "{:?}", slot(&engine, knocked));
    let stale = slot(&engine, knocked).rejoin;
    let south = stale.iter().any(|p| p[2] < 16.0);
    assert!(
        south != stale.iter().any(|p| p[2] > 52.0),
        "the rejoin rounds one end of the wall: {stale:?}"
    );
    let p = position(&engine, knocked);
    // A closure east of the wall from just past the member to beyond the wall's end its rejoin
    // rounds: the near edge is a metre on the side away from that end.
    let (near, far) = if south {
        (p[2] + 1.0, 8.0)
    } else {
        (p[2] - 1.0, 60.0)
    };
    let (z0, z1) = (near.min(far), near.max(far));
    spawn_blocker(
        engine.world_mut(),
        [51.0, 0.5, 0.5 * (z0 + z1)],
        [13.0, 1.5, 0.5 * (z1 - z0)],
    );
    // The closure lies east of the wall: west of it, the member is on its way home.
    let beyond = |q: [f32; 3]| q[0] > 38.0 && if south { q[2] < near } else { q[2] > near };
    let mut escaped = None;
    for tick in 0..900 {
        engine.advance_live();
        let q = position(&engine, knocked);
        let s = slot(&engine, knocked);
        if tick == 0 {
            assert_ne!(s.rejoin, stale, "the stale rejoin is replaced, not kept");
        }
        let closed = on_blocked_node(&engine, q);
        assert!(
            closed || !beyond(q),
            "tick {tick}: {q:?} stands past the closure (near edge z {near}): {s:?}"
        );
        if !closed && escaped.is_none() {
            escaped = Some(q);
        }
    }
    assert_eq!(
        slot(&engine, knocked).status,
        SlotStatus::InSlot,
        "it reaches its slot round the other end of the wall"
    );
    let escaped = escaped.expect("the member walked off the closure");
    assert!(!beyond(escaped), "it escaped to the near side: {escaped:?}");
    assert_eq!(
        reported(&engine, code::FORMATION_MEMBER_STRANDED),
        0,
        "the slot is reachable round the other end of the wall"
    );
}

#[test]
fn a_member_on_the_edge_of_a_closure_steps_onto_the_open_node() {
    let mut engine = engine_with(&[floor()]);
    let at = [32.0, 0.0, 20.0];
    let (unit, members) = spawn_formed(
        engine.world_mut(),
        at,
        crate::formation::formation_of(five_files()),
        serde_json::json!({ "goal": { "at": at }, "speed": 3.0 }),
        10,
        4.0,
    );
    assert!(walk_until_arrived(&mut engine, unit, 600, |_, _| {}));
    assert!(settle(&mut engine, &members, 1200, |_| {}));
    let (c, h) = ([20.0, 0.5, 34.0], [2.0, 1.5, 2.0]);
    spawn_blocker(engine.world_mut(), c, h);
    engine.advance_live();
    // The point on the edge a blocked node shares with the open node beside it, on the blocked
    // node's side of the grid's rounding, and that open node.
    let cell = nav(&engine).grid().unwrap().params().cell_size;
    let (edge, open) = {
        let grid = nav(&engine).grid().unwrap();
        let row = grid.node_pos(grid.node_at(c).unwrap());
        let mut found = None;
        for k in -8..=8 {
            let p = [row[0] + k as f32 * cell, row[1], row[2]];
            let (Some(a), Some(b)) = (grid.node_at(p), grid.node_at([p[0] + cell, p[1], p[2]]))
            else {
                continue;
            };
            if grid.is_blocked(a) == grid.is_blocked(b) {
                continue;
            }
            let (pa, pb) = (grid.node_pos(a), grid.node_pos(b));
            let mid = [0.5 * (pa[0] + pb[0]), pa[1], pa[2]];
            if grid.node_at(mid).is_some_and(|n| grid.is_blocked(n)) {
                let open = if grid.is_blocked(a) { pb } else { pa };
                found = Some((mid, open));
                break;
            }
        }
        found.expect("a blocked node beside an open one, the edge rounding to the blocked one")
    };
    // Close the open node's two neighbours along the edge, so the escape's one open node is the
    // one across the edge, half a cell away.
    for dz in [-cell, cell] {
        spawn_blocker(
            engine.world_mut(),
            [open[0], 0.5, open[2] + dz],
            [0.45 * cell, 1.5, 0.45 * cell],
        );
    }
    engine.advance_live();
    {
        let grid = nav(&engine).grid().unwrap();
        let closed = |p: [f32; 3]| grid.node_at(p).is_some_and(|n| grid.is_blocked(n));
        assert!(!closed(open) && closed([open[0], 0.0, open[2] - cell]));
        assert!(closed([open[0], 0.0, open[2] + cell]));
    }
    let member = members[0];
    engine
        .world_mut()
        .get_mut::<NavAgent>(member)
        .unwrap()
        .unwrap()
        .arrive_radius = 0.8;
    teleport(&mut engine, member, edge);
    let mut off = false;
    for _ in 0..30 {
        engine.advance_live();
        if !on_blocked_node(&engine, position(&engine, member)) {
            off = true;
            break;
        }
    }
    assert!(
        off,
        "the member steps off the shared edge onto the open node: {:?} {:?}",
        position(&engine, member),
        slot(&engine, member)
    );
}

#[test]
fn a_used_up_escape_never_walks_deeper_into_the_closure() {
    let mut engine = engine_with(&[floor()]);
    let at = [32.0, 0.0, 20.0];
    let (unit, members) = spawn_formed(
        engine.world_mut(),
        at,
        crate::formation::formation_of(five_files()),
        serde_json::json!({ "goal": { "at": at }, "speed": 3.0 }),
        10,
        4.0,
    );
    assert!(walk_until_arrived(&mut engine, unit, 600, |_, _| {}));
    assert!(settle(&mut engine, &members, 1200, |_| {}));
    // Settled at the default radius; the wide one is what the escape is tested with.
    for &m in &members {
        engine
            .world_mut()
            .get_mut::<NavAgent>(m)
            .unwrap()
            .unwrap()
            .arrive_radius = 0.8;
    }
    let anchor = route(&engine, unit).anchor;
    let (c, h) = ([anchor[0], 0.5, anchor[2] - 0.2], [4.0, 1.5, 0.8]);
    spawn_blocker(engine.world_mut(), c, h);
    // How far a node centre lies inside the blocker's footprint, in metres from its nearest edge.
    let depth = |engine: &Engine, q: [f32; 3]| {
        let grid = nav(engine).grid().unwrap();
        let n = grid.node_pos(grid.node_at(q).unwrap());
        (n[0] - (c[0] - h[0]))
            .min(c[0] + h[0] - n[0])
            .min(n[2] - (c[2] - h[2]))
            .min(c[2] + h[2] - n[2])
    };
    let mut last: Vec<Option<f32>> = vec![None; members.len()];
    let mut covered = false;
    for tick in 0..600 {
        engine.advance_live();
        for (k, &m) in members.iter().enumerate() {
            let q = position(&engine, m);
            let now = on_blocked_node(&engine, q).then(|| depth(&engine, q));
            covered |= now.is_some();
            if let (Some(before), Some(now)) = (last[k], now) {
                assert!(
                    now <= before,
                    "tick {tick}: {m:?} walked deeper into the closure ({before} -> {now}) at \
                     {q:?}: {:?}",
                    slot(&engine, m)
                );
            }
            last[k] = now;
        }
    }
    assert!(covered, "the blocker covers some members");
    assert!(
        last.iter().all(Option::is_none),
        "every member walked off the blocked nodes: {last:?}"
    );
}
