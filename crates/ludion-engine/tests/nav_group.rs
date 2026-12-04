//! `nav_group_step` plans one coarse route per `NavGroup` unit and walks it window by window with a
//! virtual anchor: around a wall, across the other bridge when one is blocked, onto a rebuilt map,
//! not at all to an unreachable goal (`L4402`). Traces match across thread counts and a mid-route
//! snapshot/restore; a world without `NavGroup` builds no coarse layer.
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
    Engine, Nav, NavAgent, NavConfig, Transform, TransformHierarchy, formation, formation_step,
    nav_group_step, nav_steer, nav_update,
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

fn config() -> NavConfig {
    NavConfig {
        y_min: -2.0,
        y_max: 8.0,
        sector_cells: SECTOR_CELLS,
        group_window_sectors: 2,
        ..NavConfig::default()
    }
}

fn builder() -> ludion_engine::EngineBuilder {
    Engine::builder()
        .components(formation::register)
        .nav(config())
        .system(
            "spatial3d_rebuild",
            spatial3d::rebuild::<Transform, TransformHierarchy>,
        )
        .system("nav_update", nav_update)
}

fn engine_with(blocks: &[Block]) -> Engine {
    let mut engine = builder()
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

fn spawn_blocker(world: &mut World, at: [f32; 3], half_extents: [f32; 3]) -> EntityId {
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

fn route(engine: &Engine, unit: EntityId) -> NavGroupRoute {
    engine
        .world()
        .get::<NavGroupRoute>(unit)
        .unwrap()
        .cloned()
        .expect("the unit has a route")
}

fn nav(engine: &Engine) -> &Nav {
    engine.world().resource::<Nav>().unwrap()
}

/// Ticks until the unit's route is `arrived` (at most `limit`), calling `each` after every tick.
fn walk_until_arrived(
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

fn planar(a: [f32; 3], b: [f32; 3]) -> f32 {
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

fn member_agent(speed: f32) -> NavAgent {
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
fn spawn_formed(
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

fn position(engine: &Engine, id: EntityId) -> [f32; 3] {
    engine
        .world()
        .get::<Transform>(id)
        .unwrap()
        .unwrap()
        .translation
}

fn slot(engine: &Engine, id: EntityId) -> ludion_engine::components::FormationSlot {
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
    for _ in 0..400 {
        engine.advance_live();
    }
    let done = route(&engine, unit);
    assert_eq!(done.heading_deg, 90.0);
    assert!(planar(done.anchor, goal) < 0.75);
    let state = engine
        .world()
        .get::<ludion_engine::components::FormationState>(unit)
        .unwrap()
        .cloned()
        .unwrap();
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
        assert!(planar(s.at, goal) < 6.0, "{m:?}'s slot is near the goal");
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
