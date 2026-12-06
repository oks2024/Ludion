//! `nav_steer` honours `AiRate`: a `reduced` or `group_only` agent is planned and steered on its
//! phase tick (or when its next point is within one period's travel) and coasts at its last
//! velocity in between; `full` or no rate steers exactly as before; formation and movement-unit
//! members steer every tick. Hash traces match across thread counts and a mid-run restore.
//!
//! Agents are spawned in code on a 64 x 64 m floor; the schedule is `spatial3d_rebuild` →
//! `nav_update` → (`formation_step`) → `nav_steer` → the nav tests' `mover`.

use ludion_ai::{AiLevel, AiRate, Group, GroupMember};
use ludion_core::ids::EntityId;
use ludion_ecs::World;
use ludion_engine::components::{Formation, FormationCustom, FormationLayout, NavGroup};
use ludion_engine::{
    CheckpointConfig, Engine, NavAgent, NavAvoidance, NavConfig, NavGoal, NavRoute, NavRouteStatus,
    NavSteering, Transform, TransformHierarchy, formation, formation_step, nav_steer, nav_update,
};
use ludion_protocol::Command;
use ludion_protocol::command::EngineRestoreParams;
use ludion_spatial::{SpatialVolume, spatial3d};

use crate::formation::formation_of;
use crate::nav::{Block, block, mover, scene, snapshot_of, trace};

const DT: f32 = 1.0 / 60.0;

fn floor() -> Block {
    block([32.0, -0.5, 32.0], [32.0, 0.5, 32.0])
}

/// A 2 m tall wall across `z = 20` from `x = 0` to `x = 16`: a walker from `(10, 10)` to `(10, 30)`
/// turns the corner at its east end.
fn wall() -> Block {
    block([8.0, 1.0, 20.0], [8.0, 1.0, 0.5])
}

fn builder(with_formation: bool) -> ludion_engine::EngineBuilder {
    let builder = Engine::builder()
        .components(|reg| {
            formation::register(reg)?;
            reg.register::<AiRate>("AiRate")?;
            Ok(())
        })
        .nav(NavConfig {
            y_min: -2.0,
            y_max: 8.0,
            max_path_requests_per_tick: 8,
            ..NavConfig::default()
        })
        .checkpoints(CheckpointConfig::default())
        .system(
            "spatial3d_rebuild",
            spatial3d::rebuild::<Transform, TransformHierarchy>,
        )
        .system("nav_update", nav_update);
    let builder = if with_formation {
        builder.system("formation_step", formation_step)
    } else {
        builder
    };
    builder
        .system("nav_steer", nav_steer)
        .system("mover", mover)
}

fn engine(blocks: &[Block], with_formation: bool) -> Engine {
    let mut engine = builder(with_formation).build().expect("boots");
    engine.load_inline_scene(&scene(blocks)).unwrap();
    engine
}

fn walker(target: [f32; 3]) -> NavAgent {
    NavAgent {
        target,
        speed: 4.0,
        arrive_radius: 0.1,
        neighbor_layers: 2,
        ..NavAgent::default()
    }
}

fn spawn(world: &mut World, at: [f32; 3], agent: NavAgent) -> EntityId {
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
            SpatialVolume {
                layers: 2,
                ..SpatialVolume::default()
            },
        )
        .unwrap();
    world.insert(id, agent).unwrap();
    id
}

fn spawn_routed(world: &mut World, at: [f32; 3], goal: [f32; 3]) -> EntityId {
    let id = spawn(world, at, walker(at));
    world
        .insert(
            id,
            NavGoal {
                at: goal,
                ..NavGoal::default()
            },
        )
        .unwrap();
    id
}

fn rate(level: AiLevel, period_ticks: u32) -> AiRate {
    AiRate {
        level,
        period_ticks,
    }
}

fn steering(engine: &Engine, id: EntityId) -> Option<NavSteering> {
    engine.world().get::<NavSteering>(id).unwrap().copied()
}

fn route(engine: &Engine, id: EntityId) -> Option<NavRoute> {
    engine.world().get::<NavRoute>(id).unwrap().cloned()
}

fn position(engine: &Engine, id: EntityId) -> [f32; 3] {
    engine
        .world()
        .get::<Transform>(id)
        .unwrap()
        .unwrap()
        .translation
}

fn planar(a: [f32; 3], b: [f32; 3]) -> f32 {
    ludion_core::math::hypot(a[0] - b[0], a[2] - b[2])
}

/// The gameplay tick the next `advance_live` runs at.
fn now(engine: &Engine) -> u64 {
    engine.game_frame().as_u64()
}

/// One tick of `ids`' `NavSteering` and `NavRoute`.
type Frame = Vec<(EntityId, Option<NavSteering>, Option<NavRoute>)>;

fn record(engine: &mut Engine, ids: &[EntityId], ticks: usize) -> Vec<Frame> {
    (0..ticks)
        .map(|_| {
            engine.advance_live();
            ids.iter()
                .map(|&id| (id, steering(engine, id), route(engine, id)))
                .collect()
        })
        .collect()
}

/// Routed avoiders around the wall, flow walkers and a flyer.
fn mixed(world: &mut World) -> Vec<EntityId> {
    let mut ids = Vec::new();
    for i in 0..6 {
        let x = 6.0 + 2.0 * i as f32;
        let id = spawn_routed(world, [x, 0.0, 10.0], [x, 0.0, 30.0]);
        world.get_mut::<NavAgent>(id).unwrap().unwrap().avoidance = Some(NavAvoidance::default());
        ids.push(id);
    }
    for i in 0..6 {
        let x = 6.0 + 2.0 * i as f32;
        ids.push(spawn(world, [x, 0.0, 50.0], walker([60.0 - x, 0.0, 60.0])));
    }
    ids.push(spawn(
        world,
        [4.0, 2.0, 4.0],
        NavAgent {
            flying: true,
            ..walker([50.0, 5.0, 50.0])
        },
    ));
    ids
}

#[test]
fn full_or_absent_rate_steers_identically() {
    let runs: Vec<Vec<Frame>> = [false, true]
        .into_iter()
        .map(|rated| {
            let mut engine = engine(&[floor(), wall()], false);
            let world = engine.world_mut();
            let ids = mixed(world);
            if rated {
                for &id in &ids {
                    world.insert(id, AiRate::default()).unwrap();
                }
            }
            record(&mut engine, &ids, 240)
        })
        .collect();
    assert_eq!(runs[0], runs[1]);
    for frame in &runs[1] {
        for (id, s, _) in frame {
            assert_eq!(s.and_then(|s| s.steered), None, "{id:?}");
        }
    }
    let last = runs[0].last().unwrap();
    assert!(
        last.iter().any(|(_, _, r)| r.is_some()),
        "routes were planned"
    );
}

#[test]
fn reduced_agents_steer_on_their_phase() {
    let mut engine = engine(&[floor()], false);
    let world = engine.world_mut();
    let ids: Vec<EntityId> = (0..4)
        .map(|i| {
            let id = spawn(
                world,
                [4.0, 0.0, 4.0 + 6.0 * i as f32],
                walker([60.0, 0.0, 60.0]),
            );
            world.insert(id, rate(AiLevel::Reduced, 4)).unwrap();
            id
        })
        .collect();
    let frames = record(&mut engine, &ids, 60);
    for (k, &id) in ids.iter().enumerate() {
        let mut stamps: Vec<u64> = Vec::new();
        let mut last: Option<NavSteering> = None;
        for frame in &frames {
            let s = frame[k].1;
            let stamp = s.and_then(|s| s.steered);
            if let Some(t) = stamp.filter(|&t| stamps.last() != Some(&t)) {
                stamps.push(t);
            } else if stamps.len() >= 3 {
                assert_eq!(s, last, "{id:?} coasts between steers");
                assert_ne!(s.unwrap().velocity, [0.0; 3], "{id:?} keeps moving");
            }
            last = s;
        }
        assert!(stamps.len() >= 12, "{id:?}: {stamps:?}");
        assert_eq!(stamps[0], 0, "{id:?} steers on its first tick");
        let phased = &stamps[1..];
        for w in phased.windows(2) {
            assert_eq!(w[1] - w[0], 4, "{id:?}: {stamps:?}");
        }
        for t in phased {
            assert_eq!(t % 4, u64::from(id.index()) % 4, "{id:?}: {stamps:?}");
        }
    }
}

/// The corner walker's run: per tick, the gameplay tick, whether it steered, its period when gated,
/// and its position and route before and after.
struct CornerRun {
    ticks: Vec<CornerTick>,
    agent: EntityId,
}

struct CornerTick {
    now: u64,
    steered: bool,
    period: Option<u32>,
    before: [f32; 3],
    route_before: Option<NavRoute>,
    route: Option<NavRoute>,
}

/// Walks the corner under `levels`: each `(from, level, period)` applies from gameplay tick `from` on.
fn corner_run(levels: &[(u64, AiLevel, u32)], ticks: usize) -> CornerRun {
    let mut engine = engine(&[floor(), wall()], false);
    let agent = spawn_routed(engine.world_mut(), [10.0, 0.0, 10.0], [10.0, 0.0, 30.0]);
    let mut out = Vec::new();
    let mut period = None;
    for _ in 0..ticks {
        let now = now(&engine);
        if let Some(&(_, level, p)) = levels.iter().rev().find(|(from, _, _)| *from <= now) {
            let world = engine.world_mut();
            world.insert(agent, rate(level, p)).unwrap();
            period = (level != AiLevel::Full).then_some(p);
        }
        let before = position(&engine, agent);
        let route_before = route(&engine, agent);
        engine.advance_live();
        let steered = match period {
            None => true,
            Some(_) => steering(&engine, agent).and_then(|s| s.steered) == Some(now),
        };
        out.push(CornerTick {
            now,
            steered,
            period,
            before,
            route_before,
            route: route(&engine, agent),
        });
    }
    CornerRun { ticks: out, agent }
}

fn arrival(run: &CornerRun) -> Option<u64> {
    run.ticks
        .iter()
        .find(|t| {
            t.route
                .as_ref()
                .is_some_and(|r| r.status == NavRouteStatus::Arrived)
        })
        .map(|t| t.now)
}

#[test]
fn turn_wake_steers_near_a_waypoint() {
    let period = 8;
    let run = corner_run(&[(0, AiLevel::Reduced, period)], 900);
    let phase = u64::from(run.agent.index()) % u64::from(period);
    let reach = 0.1 + 4.0 * period as f32 * DT;
    let mut wakes = 0;
    for t in run.ticks.iter().filter(|t| t.steered && t.now % 8 != phase) {
        let Some(route) = &t.route_before else {
            continue; // a goal walker without a route yet wakes to plan it
        };
        let next = route.waypoints[(route.index as usize).min(route.waypoints.len() - 1)];
        assert!(
            planar(t.before, next) <= reach + 1e-4,
            "an off-phase steer at tick {} is {} m from its next point",
            t.now,
            planar(t.before, next)
        );
        wakes += 1;
    }
    assert!(wakes > 0, "the walker woke near a waypoint");
    assert!(arrival(&run).is_some(), "the walker arrived");
}

#[test]
fn reduced_agents_arrive() {
    let full = arrival(&corner_run(&[], 900)).expect("the full-rate walker arrives");
    for period in [4, 8] {
        let reduced = arrival(&corner_run(&[(0, AiLevel::Reduced, period)], 900))
            .unwrap_or_else(|| panic!("the p={period} walker arrives"));
        // Coasting may cut a little short or long of a corner; a quarter of the trip plus one
        // period is a generous ceiling for "still arrives".
        let bound = (full as f32 * 1.25).ceil() as u64 + u64::from(period);
        assert!(
            reduced <= bound,
            "p={period}: arrived at tick {reduced}, full rate at {full}"
        );
    }
}

#[test]
fn level_changes_never_stall() {
    let levels = [
        (0, AiLevel::Full, 4),
        (30, AiLevel::Reduced, 8),
        (60, AiLevel::Reduced, 4),
        (90, AiLevel::GroupOnly, 4),
        (120, AiLevel::Full, 4),
    ];
    let run = corner_run(&levels, 900);
    let mut last_steer: Option<u64> = None;
    let mut routed = false;
    for t in &run.ticks {
        if t.steered {
            if let (Some(last), Some(p)) = (last_steer, t.period) {
                assert!(
                    t.now - last <= u64::from(p),
                    "tick {}: {} ticks since the last steer at period {p}",
                    t.now,
                    t.now - last
                );
            }
            last_steer = Some(t.now);
        } else if let (Some(last), Some(p)) = (last_steer, t.period) {
            assert!(t.now - last < u64::from(p), "tick {}: stalled", t.now);
        }
        if routed {
            let r = t.route.as_ref().expect("the route is kept");
            assert_ne!(r.status, NavRouteStatus::Planning, "tick {}", t.now);
        }
        routed |= t
            .route
            .as_ref()
            .is_some_and(|r| r.status != NavRouteStatus::Planning);
    }
    assert!(arrival(&run).is_some(), "the walker arrived");
}

#[test]
fn an_unstamped_gated_agent_steers_at_once() {
    let mut engine = engine(&[floor()], false);
    // The grid is built on the first tick; spawn after it so a full-rate walker would move at once.
    engine.advance_live();
    let world = engine.world_mut();
    // Two consecutive indices: at period 8 at least one is off its phase on the spawn tick.
    let ids: Vec<EntityId> = (0..2)
        .map(|i| {
            let id = spawn(
                world,
                [4.0, 0.0, 4.0 + 6.0 * i as f32],
                walker([60.0, 0.0, 60.0]),
            );
            world.insert(id, rate(AiLevel::Reduced, 8)).unwrap();
            id
        })
        .collect();
    let first = now(&engine);
    engine.advance_live();
    for id in ids {
        let s = steering(&engine, id).expect("steered on its first tick");
        assert_ne!(s.velocity, [0.0; 3], "{id:?}");
        assert_eq!(s.steered, Some(first), "{id:?}");
    }
}

#[test]
fn a_switch_from_full_steers_on_the_switch_tick() {
    // Two consecutive switch ticks: at period 8 at least one is off the walker's phase.
    for at in [30, 31] {
        let run = corner_run(
            &[(0, AiLevel::Full, 8), (at, AiLevel::Reduced, 8)],
            at as usize + 1,
        );
        let t = &run.ticks[at as usize];
        assert_eq!(t.now, at);
        assert!(t.steered, "switch at tick {at}");
    }
}

#[test]
fn a_goal_moved_to_another_cell_replans_off_phase() {
    let period = 8u32;
    let mut engine = engine(&[floor()], false);
    let agent = spawn_routed(engine.world_mut(), [10.0, 0.0, 10.0], [10.0, 0.0, 50.0]);
    engine
        .world_mut()
        .insert(agent, rate(AiLevel::Reduced, period))
        .unwrap();
    let phase = u64::from(agent.index()) % u64::from(period);
    // Far from its only waypoint, on a tick three past its phase: nothing but the goal can wake it.
    while now(&engine) < 20 || now(&engine) % u64::from(period) != (phase + 3) % u64::from(period) {
        engine.advance_live();
    }
    let r = route(&engine, agent).expect("routed");
    assert_eq!(r.status, NavRouteStatus::Following);
    let moved = [30.0, 0.0, 50.0];
    engine
        .world_mut()
        .get_mut::<NavGoal>(agent)
        .unwrap()
        .unwrap()
        .at = moved;
    let tick = now(&engine);
    engine.advance_live();
    assert_eq!(route(&engine, agent).expect("routed").goal, moved);
    assert_eq!(steering(&engine, agent).unwrap().steered, Some(tick));
}

/// Two reduced avoiders at period 8 meeting head-on in a 3 m corridor (six body radii).
#[test]
fn reduced_avoiders_pass_head_on() {
    const LEFT: [f32; 3] = [3.0, 0.0, 12.5];
    const RIGHT: [f32; 3] = [21.0, 0.0, 12.5];
    // The full-rate head-on test's slack: avoidance resolves contact over a few ticks.
    const OVERLAP_TOLERANCE: f32 = 0.05;
    let corridor = [
        floor(),
        block([12.0, 1.0, 10.75], [12.0, 1.0, 0.25]),
        block([12.0, 1.0, 14.25], [12.0, 1.0, 0.25]),
    ];
    let mut engine = engine(&corridor, false);
    let world = engine.world_mut();
    let radius = 0.5;
    let ids: Vec<EntityId> = [(LEFT, RIGHT), (RIGHT, LEFT)]
        .into_iter()
        .map(|(from, to)| {
            let id = spawn(
                world,
                from,
                NavAgent {
                    speed: 6.0,
                    avoidance: Some(NavAvoidance {
                        radius: Some(radius),
                        ..NavAvoidance::default()
                    }),
                    ..walker(to)
                },
            );
            world.insert(id, rate(AiLevel::Reduced, 8)).unwrap();
            id
        })
        .collect();
    for _ in 0..400 {
        engine.advance_live();
        let d = planar(position(&engine, ids[0]), position(&engine, ids[1]));
        assert!(
            d >= 2.0 * radius - OVERLAP_TOLERANCE,
            "tick {}: centre distance {d}",
            now(&engine)
        );
    }
    assert!(planar(position(&engine, ids[0]), RIGHT) < 1.5);
    assert!(planar(position(&engine, ids[1]), LEFT) < 1.5);
}

fn velocities(engine: &mut Engine, id: EntityId, ticks: usize) -> Vec<Option<NavSteering>> {
    (0..ticks)
        .map(|_| {
            engine.advance_live();
            steering(engine, id)
        })
        .collect()
}

#[test]
fn formation_members_are_exempt() {
    let runs: Vec<Vec<Option<NavSteering>>> = [false, true]
        .into_iter()
        .map(|rated| {
            let mut engine = engine(&[floor()], true);
            let world = engine.world_mut();
            let unit = world.spawn();
            world
                .insert(
                    unit,
                    Transform {
                        translation: [32.0, 0.0, 44.0],
                        ..Transform::default()
                    },
                )
                .unwrap();
            world.insert(unit, Group::default()).unwrap();
            let single: Formation = formation_of(FormationLayout::Custom(FormationCustom {
                offsets: vec![[0.0, 0.0]],
            }));
            world.insert(unit, single).unwrap();
            let member = spawn(world, [30.0, 0.0, 30.0], walker([30.0, 0.0, 30.0]));
            world
                .insert(
                    member,
                    GroupMember {
                        group: Some(unit),
                        role: 0,
                    },
                )
                .unwrap();
            if rated {
                world.insert(member, rate(AiLevel::Reduced, 4)).unwrap();
            }
            velocities(&mut engine, member, 120)
        })
        .collect();
    assert_eq!(runs[0], runs[1]);
    assert!(
        runs[1]
            .iter()
            .all(|s| s.is_none_or(|s| s.steered.is_none()))
    );
    assert!(
        runs[1]
            .iter()
            .any(|s| s.is_some_and(|s| s.velocity != [0.0; 3]))
    );
}

/// A member of a unit with a `Group` and, when `with_nav_group`, a `NavGroup`; rated `reduced` at period 4 when `rated`.
fn unit_member(with_nav_group: bool, rated: bool) -> Vec<Option<NavSteering>> {
    let mut engine = engine(&[floor()], false);
    let world = engine.world_mut();
    let unit = world.spawn();
    world.insert(unit, Group::default()).unwrap();
    if with_nav_group {
        let group: NavGroup =
            serde_json::from_value(serde_json::json!({ "goal": { "at": [50.0, 0.0, 50.0] } }))
                .unwrap();
        world.insert(unit, group).unwrap();
    }
    let member = spawn(world, [10.0, 0.0, 10.0], walker([50.0, 0.0, 50.0]));
    world
        .insert(
            member,
            GroupMember {
                group: Some(unit),
                role: 0,
            },
        )
        .unwrap();
    if rated {
        world.insert(member, rate(AiLevel::Reduced, 4)).unwrap();
    }
    velocities(&mut engine, member, 60)
}

#[test]
fn nav_group_members_without_a_slot_are_exempt() {
    let free = unit_member(true, false);
    let rated = unit_member(true, true);
    assert_eq!(free, rated, "a NavGroup member steers every tick");
    assert!(rated.iter().all(|s| s.is_none_or(|s| s.steered.is_none())));

    let plain = unit_member(false, true);
    assert!(
        plain.iter().any(|s| s.is_some_and(|s| s.steered.is_some())),
        "a plain AI group member is gated"
    );
}

/// 144 agents (more than two steering chunks) at mixed levels: routed avoiders, flow walkers, flyers.
fn crowd(engine: &mut Engine) {
    let world = engine.world_mut();
    for i in 0..144u32 {
        let (row, col) = (i / 12, i % 12);
        let at = [4.0 + 2.0 * col as f32, 0.0, 4.0 + 1.5 * row as f32];
        let id = match i % 4 {
            0 => {
                let id = spawn_routed(world, at, [60.0 - at[0], 0.0, 58.0 - at[2]]);
                world.get_mut::<NavAgent>(id).unwrap().unwrap().avoidance =
                    Some(NavAvoidance::default());
                id
            }
            3 if i % 8 == 3 => spawn(
                world,
                [at[0], 3.0, at[2]],
                NavAgent {
                    flying: true,
                    ..walker([60.0 - at[0], 4.0, 60.0 - at[2]])
                },
            ),
            _ => spawn(world, at, walker([60.0 - at[0], 0.0, 60.0 - at[2]])),
        };
        let level = match i % 3 {
            0 => rate(AiLevel::Full, 4),
            1 => rate(AiLevel::Reduced, 4),
            _ => rate(AiLevel::GroupOnly, 8),
        };
        world.insert(id, level).unwrap();
    }
}

fn booted() -> Engine {
    let mut engine = engine(&[floor(), wall()], false);
    crowd(&mut engine);
    engine
}

#[test]
fn hash_traces_identical_at_1_2_8_threads() {
    let traces: Vec<Vec<u64>> = [1, 2, 8]
        .into_iter()
        .map(|n| ludion_core::par::with_threads(n, || trace(&mut booted(), 120)))
        .collect();
    assert_eq!(traces[0], traces[1], "1 vs 2 threads");
    assert_eq!(traces[0], traces[2], "1 vs 8 threads");
    assert!(traces[0].windows(2).any(|w| w[0] != w[1]));
}

#[test]
fn snapshot_restore_mid_run_continues_bit_identically() {
    let mut original = booted();
    trace(&mut original, 53);
    let snapshot = snapshot_of(&mut original);
    let reference = trace(&mut original, 90);

    let mut restored = engine(&[floor(), wall()], false);
    restored
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .unwrap();
    assert_eq!(trace(&mut restored, 90), reference);
}

#[test]
fn a_carried_nav_steers_rated_agents_as_a_fresh_one() {
    crate::nav_checkpoint::assert_carry_matches_fresh(booted, 53, 88, |_| {}, |_| {});
}
