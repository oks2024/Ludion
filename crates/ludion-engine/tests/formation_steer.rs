//! `nav_steer` steers formation members to their slots: straight in on an open floor (no flow
//! field), along a rejoin route around a wall, or not at all when walled in (`stranded`, one
//! `L4404`). A `NavGoal` still wins over the slot. Traces match across thread counts and a
//! mid-rejoin snapshot/restore.
//!
//! Units are spawned in code on a 64 x 64 m floor; the schedule is `spatial3d_rebuild` →
//! `nav_update` → `formation_step` → `nav_steer` → the nav tests' `mover`.

use ludion_ai::{Group, GroupMember};
use ludion_core::codes::code;
use ludion_core::ids::EntityId;
use ludion_core::par;
use ludion_ecs::World;
use ludion_engine::components::{
    Formation, FormationCustom, FormationLayout, FormationWedge, SlotStatus,
};

use ludion_engine::{
    Engine, Nav, NavAgent, NavAvoidance, NavClass, NavConfig, NavGoal, NavRoute, NavRouteStatus,
    NavSteering, Transform, TransformHierarchy, formation, formation_step, nav_steer, nav_update,
};
use ludion_protocol::Command;
use ludion_protocol::command::EngineRestoreParams;
use ludion_spatial::{SpatialVolume, spatial3d};

use crate::formation::{
    SPACING, block as block_formation, formation_of, planar, position, reported, scatter, slot_of,
    state,
};
use crate::nav::{Block, block, mover, scene, snapshot_of, trace};

fn floor() -> Block {
    block([32.0, -0.5, 32.0], [32.0, 0.5, 32.0])
}

/// A 2 m tall wall from `(x0, z0)` to `(x1, z1)` (axis-aligned, 1 m thick).
fn wall(x0: f32, z0: f32, x1: f32, z1: f32) -> Block {
    block(
        [0.5 * (x0 + x1), 1.0, 0.5 * (z0 + z1)],
        [(0.5 * (x1 - x0)).max(0.5), 1.0, (0.5 * (z1 - z0)).max(0.5)],
    )
}

fn config(max_path_requests_per_tick: u32) -> NavConfig {
    NavConfig {
        y_min: -2.0,
        y_max: 8.0,
        max_path_requests_per_tick,
        ..NavConfig::default()
    }
}

fn engine_with(blocks: &[Block], max_path_requests_per_tick: u32) -> Engine {
    let mut engine = Engine::builder()
        .components(formation::register)
        .nav(config(max_path_requests_per_tick))
        .system(
            "spatial3d_rebuild",
            spatial3d::rebuild::<Transform, TransformHierarchy>,
        )
        .system("nav_update", nav_update)
        .system("formation_step", formation_step)
        .system("nav_steer", nav_steer)
        .system("mover", mover)
        .build()
        .expect("boots");
    engine.load_inline_scene(&scene(blocks)).unwrap();
    engine
}

fn member_agent() -> NavAgent {
    NavAgent {
        speed: 4.0,
        arrive_radius: 0.1,
        neighbor_layers: 2,
        avoidance: Some(NavAvoidance::default()),
        ..NavAgent::default()
    }
}

fn spawn_member(world: &mut World, unit: EntityId, at: [f32; 3]) -> EntityId {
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
            GroupMember {
                group: Some(unit),
                role: 0,
            },
        )
        .unwrap();
    world
        .insert(
            id,
            SpatialVolume {
                layers: 2,
                ..SpatialVolume::default()
            },
        )
        .unwrap();
    world.insert(id, member_agent()).unwrap();
    id
}

fn spawn_unit(world: &mut World, at: [f32; 3], formation: Formation) -> EntityId {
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
    unit
}

/// One slot at the unit's anchor.
fn single() -> Formation {
    formation_of(FormationLayout::Custom(FormationCustom {
        offsets: vec![[0.0, 0.0]],
    }))
}

fn run(engine: &mut Engine, ticks: usize) {
    for _ in 0..ticks {
        engine.advance_live();
    }
}

fn velocity(engine: &Engine, id: EntityId) -> [f32; 3] {
    engine
        .world()
        .get::<NavSteering>(id)
        .unwrap()
        .unwrap()
        .velocity
}

fn computes(engine: &mut Engine) -> u64 {
    engine
        .world_mut()
        .resource_mut::<Nav>()
        .unwrap()
        .cache_mut()
        .computes()
}

/// Ticks for 100 scattered members to form any layout: 1.5 x the worst measured arrival (318
/// ticks, the 25-file block), rounded up to 50.
const FORMING_TICKS: usize = 500;

/// 100 members of one unit (anchor `(32, 44)`, facing +z) scattered 10 m around `(32, 30)`, behind it.
fn forming(formation: Formation) -> (Engine, EntityId, Vec<EntityId>) {
    let mut engine = engine_with(&[floor()], 8);
    let world = engine.world_mut();
    let unit = spawn_unit(world, [32.0, 0.0, 44.0], formation);
    let members = (0..100)
        .map(|i| spawn_member(world, unit, scatter(i, [32.0, 0.0, 30.0], 10.0)))
        .collect();
    (engine, unit, members)
}

fn assert_on_slots(engine: &Engine, members: &[EntityId], what: &str) {
    for &m in members {
        let d = planar(position(engine, m), slot_of(engine, m).at);
        assert!(
            d <= member_agent().arrive_radius + 0.1,
            "{what}: {m:?} is {d} m off its slot"
        );
    }
}

/// At the default class radius every member is on its slot by 8.4 s (500 ticks at 60 Hz).
#[test]
fn every_layout_brings_100_members_onto_their_slots_without_a_flow_field() {
    let grid: Vec<[f32; 2]> = (0..100)
        .map(|i| [(i % 10) as f32 * 1.5, -((i / 10) as f32) * 1.5])
        .collect();
    for formation in [
        block_formation(25),
        formation_of(FormationLayout::Wedge(FormationWedge {})),
        formation_of(FormationLayout::Custom(FormationCustom { offsets: grid })),
    ] {
        let (mut engine, unit, members) = forming(formation.clone());
        run(&mut engine, FORMING_TICKS);
        assert_on_slots(&engine, &members, &format!("{:?}", formation.layout));
        let min = SPACING[0].min(SPACING[1]);
        for (i, &a) in members.iter().enumerate() {
            for &b in &members[i + 1..] {
                let d = planar(position(&engine, a), position(&engine, b));
                assert!(d >= 0.8 * min, "{a:?} and {b:?} overlap at {d}");
                assert!(
                    d >= 2.0 * NavClass::default().radius,
                    "{a:?} and {b:?} overlap at {d}"
                );
            }
        }
        assert_eq!(computes(&mut engine), 0, "members never build a flow field");
        assert_eq!(state(&engine, unit).slots.len(), 100);
    }
}

#[test]
fn forming_at_the_default_radius_is_the_same_at_1_2_and_8_threads() {
    let run_at = |threads| {
        par::with_threads(threads, || {
            let (mut engine, _, members) = forming(block_formation(25));
            let hashes = trace(&mut engine, FORMING_TICKS);
            (hashes, engine, members)
        })
    };
    let (one, engine, members) = run_at(1);
    assert_eq!(one, run_at(2).0);
    assert_eq!(one, run_at(8).0);
    assert_on_slots(&engine, &members, "block 25");
}

#[test]
fn members_past_a_full_custom_layout_stand_unassigned_and_the_rest_settle() {
    let mut engine = engine_with(&[floor()], 8);
    let world = engine.world_mut();
    let offsets = vec![[0.0, 0.0], [1.5, 0.0], [-1.5, 0.0], [0.0, -1.5]];
    let unit = spawn_unit(
        world,
        [32.0, 0.0, 44.0],
        formation_of(FormationLayout::Custom(FormationCustom { offsets })),
    );
    // Members take slots in ascending entity order, so the last two spawned are the extras.
    let slotted: Vec<EntityId> = (0..4)
        .map(|i| spawn_member(world, unit, [30.0 + i as f32 * 1.5, 0.0, 36.0]))
        .collect();
    let extras: Vec<EntityId> = [[31.0, 0.0, 30.0], [33.0, 0.0, 30.0]]
        .into_iter()
        .map(|at| spawn_member(world, unit, at))
        .collect();
    let start: Vec<[f32; 3]> = extras.iter().map(|&m| position(&engine, m)).collect();
    run(&mut engine, 300);
    for (&m, &at) in extras.iter().zip(&start) {
        let slot = slot_of(&engine, m);
        assert_eq!(slot.slot, None);
        assert_eq!(slot.status, SlotStatus::Unassigned);
        let moved = planar(position(&engine, m), at);
        assert!(moved < 0.5, "{m:?} moved {moved} m");
    }
    assert_on_slots(&engine, &slotted, "custom 4");
    assert_eq!(reported(&engine, code::FORMATION_UNASSIGNED), 1);
}

#[test]
fn a_member_behind_a_wall_rejoins_around_it() {
    let mut engine = engine_with(&[floor(), wall(26.0, 30.0, 38.0, 30.0)], 8);
    let world = engine.world_mut();
    let unit = spawn_unit(world, [32.0, 0.0, 34.0], single());
    let member = spawn_member(world, unit, [32.0, 0.0, 26.0]);
    run(&mut engine, 3);
    let slot = slot_of(&engine, member);
    assert_eq!(slot.status, SlotStatus::Rejoining);
    assert!(
        slot.rejoin.len() >= 3,
        "a route around the wall: {:?}",
        slot.rejoin
    );
    assert_eq!(slot.rejoin_goal, Some(slot.at));
    run(&mut engine, 397);
    let slot = slot_of(&engine, member);
    assert!(planar(position(&engine, member), slot.at) <= 0.2);
    assert!(slot.rejoin.is_empty());
    assert_eq!(slot.rejoin_goal, None);
    assert_eq!(slot.status, SlotStatus::InSlot);
}

#[test]
fn a_walled_in_member_stands_stranded_and_reports_once() {
    // A closed 6 m box around the member; its slot is far outside.
    let blocks = [
        floor(),
        wall(7.0, 7.0, 13.0, 7.0),
        wall(7.0, 13.0, 13.0, 13.0),
        wall(7.0, 7.0, 7.0, 13.0),
        wall(13.0, 7.0, 13.0, 13.0),
    ];
    let mut engine = engine_with(&blocks, 1);
    let world = engine.world_mut();
    let unit = spawn_unit(world, [40.0, 0.0, 40.0], single());
    let member = spawn_member(world, unit, [10.0, 0.0, 10.0]);
    run(&mut engine, 3);
    let first = slot_of(&engine, member);
    assert_eq!(first.status, SlotStatus::Stranded);
    assert!(first.rejoin.is_empty());
    assert_eq!(first.rejoin_goal, Some(first.at));

    // A routed agent spawned after the strand still gets the one plan per tick.
    let routed = engine.world_mut().spawn();
    let world = engine.world_mut();
    world
        .insert(
            routed,
            Transform {
                translation: [30.0, 0.0, 30.0],
                ..Transform::default()
            },
        )
        .unwrap();
    world.insert(routed, NavAgent::default()).unwrap();
    world
        .insert(
            routed,
            NavGoal {
                at: [50.0, 0.0, 50.0],
                ..NavGoal::default()
            },
        )
        .unwrap();
    run(&mut engine, 97);
    let route = engine
        .world()
        .get::<NavRoute>(routed)
        .unwrap()
        .cloned()
        .expect("the routed agent planned");
    assert_ne!(route.status, NavRouteStatus::Planning);
    let last = slot_of(&engine, member);
    assert_eq!(last.status, SlotStatus::Stranded);
    assert_eq!(last.rejoin_goal, first.rejoin_goal);
    assert_eq!(velocity(&engine, member), [0.0; 3]);
    assert!(planar(position(&engine, member), [10.0, 0.0, 10.0]) < 1e-4);
    assert_eq!(reported(&engine, code::FORMATION_MEMBER_STRANDED), 1);
}

#[test]
fn a_goal_takes_precedence_over_the_slot_which_stays_held() {
    let mut engine = engine_with(&[floor()], 8);
    let world = engine.world_mut();
    let unit = spawn_unit(world, [32.0, 0.0, 32.0], single());
    let member = spawn_member(world, unit, [32.0, 0.0, 28.0]);
    let goal = [44.0, 0.0, 20.0];
    world
        .insert(
            member,
            NavGoal {
                at: goal,
                ..NavGoal::default()
            },
        )
        .unwrap();
    run(&mut engine, 300);
    let route = engine
        .world()
        .get::<NavRoute>(member)
        .unwrap()
        .cloned()
        .expect("the member walks a route");
    assert_eq!(route.goal, goal);
    assert!(planar(position(&engine, member), goal) <= 0.6);
    assert!(slot_of(&engine, member).rejoin.is_empty());
    assert_eq!(state(&engine, unit).slots[0].member, Some(member));
    assert_eq!(computes(&mut engine), 0);
}

/// Two units of 50; the first starts behind a short wall, so some of its members rejoin.
fn two_units() -> (Engine, Vec<EntityId>) {
    let mut engine = engine_with(&[floor(), wall(13.0, 22.0, 21.0, 22.0)], 8);
    let world = engine.world_mut();
    let mut members = Vec::new();
    for (n, x) in [(0u64, 17.0f32), (1, 46.0)] {
        let unit = spawn_unit(world, [x, 0.0, 34.0], block_formation(10));
        for i in 0..50 {
            members.push(spawn_member(
                world,
                unit,
                scatter(n * 1000 + i, [x, 0.0, 16.0], 4.0),
            ));
        }
    }
    (engine, members)
}

fn rejoining(engine: &Engine, members: &[EntityId]) -> usize {
    members
        .iter()
        .filter(|&&m| slot_of(engine, m).status == SlotStatus::Rejoining)
        .count()
}

#[test]
fn member_steering_is_the_same_at_any_thread_count_and_across_a_restore() {
    let one = par::with_threads(1, || trace(&mut two_units().0, 200));
    let two = par::with_threads(2, || trace(&mut two_units().0, 200));
    let eight = par::with_threads(8, || trace(&mut two_units().0, 200));
    assert_eq!(one, two);
    assert_eq!(one, eight);

    let (mut first, members) = two_units();
    trace(&mut first, 40);
    assert!(
        rejoining(&first, &members) > 0,
        "some member is rejoining at the snapshot"
    );
    let snapshot = snapshot_of(&mut first);
    let (mut resumed, _) = two_units();
    resumed
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .unwrap();
    assert_eq!(
        trace(&mut resumed, 160),
        one[40..],
        "the restored run matches from tick 41"
    );
}

#[test]
fn a_slot_on_a_cell_corner_is_still_reached_directly() {
    // (32, 34) is a corner of four cells; the member closes in moving -x, +z.
    let mut engine = engine_with(&[floor()], 8);
    let world = engine.world_mut();
    let unit = spawn_unit(world, [32.0, 0.0, 34.0], single());
    let member = spawn_member(world, unit, [34.6, 0.0, 31.3]);
    for _ in 0..120 {
        engine.advance_live();
        assert!(
            slot_of(&engine, member).rejoin.is_empty(),
            "never rejoins on an open floor"
        );
    }
    let slot = slot_of(&engine, member);
    assert!(planar(position(&engine, member), slot.at) <= member_agent().arrive_radius + 0.1);
    assert_eq!(slot.status, SlotStatus::InSlot);
}

#[test]
fn a_settled_member_shares_avoidance_with_a_non_member() {
    let mut engine = engine_with(&[floor()], 8);
    let world = engine.world_mut();
    let unit = spawn_unit(world, [32.0, 0.0, 32.0], single());
    let member = spawn_member(world, unit, [32.0, 0.0, 32.0]);
    let walker = world.spawn();
    world
        .insert(
            walker,
            Transform {
                translation: [26.0, 0.0, 32.0],
                ..Transform::default()
            },
        )
        .unwrap();
    world
        .insert(
            walker,
            SpatialVolume {
                layers: 2,
                ..SpatialVolume::default()
            },
        )
        .unwrap();
    world
        .insert(
            walker,
            NavAgent {
                target: [38.0, 0.0, 32.0],
                ..member_agent()
            },
        )
        .unwrap();
    let radius = NavClass::default().radius;
    let mut closest = f32::MAX;
    let mut swerved = false;
    for _ in 0..200 {
        engine.advance_live();
        let (m, w) = (position(&engine, member), position(&engine, walker));
        closest = closest.min(planar(m, w));
        swerved |= w[0] < m[0] && velocity(&engine, walker)[2].abs() > 1e-3;
    }
    assert!(
        closest >= 2.0 * radius - 0.05,
        "closest approach {closest} m"
    );
    assert!(
        swerved,
        "the walker avoided the member rather than seeking straight"
    );
    assert!(position(&engine, walker)[0] > 36.0, "the walker crossed");
    let slot = slot_of(&engine, member);
    assert!(planar(position(&engine, member), slot.at) <= member_agent().arrive_radius + 0.1);
}

#[test]
fn an_unassigned_member_on_a_slot_point_gives_way_to_the_slotted_member() {
    let mut engine = engine_with(&[floor()], 8);
    let world = engine.world_mut();
    let unit = spawn_unit(world, [32.0, 0.0, 44.0], single());
    let slotted = spawn_member(world, unit, [32.0, 0.0, 44.0]);
    let extra = spawn_member(world, unit, [32.0, 0.0, 38.0]);
    run(&mut engine, 2);
    assert_eq!(slot_of(&engine, slotted).slot, Some(0));
    assert_eq!(slot_of(&engine, extra).status, SlotStatus::Unassigned);
    // Move the unit so its one slot lands exactly where the unassigned member stands.
    let stand = position(&engine, extra);
    engine
        .world_mut()
        .get_mut::<Transform>(unit)
        .unwrap()
        .unwrap()
        .translation = stand;
    run(&mut engine, FORMING_TICKS);
    let slot = slot_of(&engine, slotted);
    assert_eq!(slot.status, SlotStatus::InSlot);
    assert_eq!(planar(slot.at, stand), 0.0);
    assert_on_slots(&engine, &[slotted], "the slot under an unassigned member");
    let pushed = planar(position(&engine, extra), stand);
    assert!(
        pushed >= NavClass::default().radius,
        "the unassigned member moved only {pushed} m aside"
    );
    assert_eq!(slot_of(&engine, extra).status, SlotStatus::Unassigned);
}

#[test]
fn a_rejoining_member_that_loses_its_slot_clears_its_rejoin_route() {
    let mut engine = engine_with(&[floor(), wall(26.0, 30.0, 38.0, 30.0)], 8);
    let world = engine.world_mut();
    let two = formation_of(FormationLayout::Custom(FormationCustom {
        offsets: vec![[0.0, 0.0], [1.5, 0.0]],
    }));
    let unit = spawn_unit(world, [32.0, 0.0, 34.0], two);
    let keeper = spawn_member(world, unit, [32.0, 0.0, 34.0]);
    let member = spawn_member(world, unit, [32.0, 0.0, 26.0]);
    run(&mut engine, 3);
    let slot = slot_of(&engine, member);
    assert_eq!(slot.status, SlotStatus::Rejoining);
    assert!(!slot.rejoin.is_empty());
    // Down to one slot: the solve places members in ascending entity order, so `member` loses it.
    let one = formation_of(FormationLayout::Custom(FormationCustom {
        offsets: vec![[0.0, 0.0]],
    }));
    engine.world_mut().insert(unit, one).unwrap();
    run(&mut engine, 1);
    assert!(slot_of(&engine, keeper).slot.is_some());
    let slot = slot_of(&engine, member);
    assert_eq!(slot.status, SlotStatus::Unassigned);
    assert!(slot.rejoin.is_empty(), "rejoin {:?}", slot.rejoin);
    assert_eq!(slot.rejoin_index, 0);
    assert_eq!(slot.rejoin_goal, None);
}
