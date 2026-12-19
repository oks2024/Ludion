//! Agent avoidance: `NavAgent.avoidance` swaps separation for an ORCA velocity. Head-on passes, priority,
//! classes, blockers, obstacles, identity for agents without it, thread-count invariance, restore and `L1528`.

use ludion_core::par;
use ludion_engine::{
    Engine, Nav, NavAgent, NavClass, NavConfig, NavObstacle, NavObstacleState, NavSteering,
    Transform,
};
use ludion_nav::NodeMark;
use ludion_protocol::Command;
use ludion_protocol::command::EngineRestoreParams;

use crate::nav::{
    agent, config, ground, mover, run, scene, seq, snapshot_of, steering_builder, target_yaml,
    trace,
};

/// A walking avoider heading for `goal`; `avoidance` is the body of the `avoidance:` map (already indented
/// by 10 spaces, empty for `{}`).
fn avoider(n: usize, at: [f32; 3], goal: [f32; 3], speed: f32, avoidance: &str) -> String {
    let avoidance = if avoidance.is_empty() {
        "        avoidance: {}\n".to_string()
    } else {
        format!("        avoidance:\n{avoidance}")
    };
    let fields = format!(
        "        speed: {speed:?}\n        neighbor_layers: 2\n{}{avoidance}",
        target_yaml(goal)
    );
    agent(n, at, &fields)
}

fn build_with(config: NavConfig, yaml: &str) -> Engine {
    let mut engine = steering_builder()
        .nav(config)
        .system("mover", mover)
        .build()
        .expect("boots");
    engine.load_inline_scene(yaml).unwrap();
    engine
}

fn open_room(agents: &str) -> String {
    scene(&[ground()]) + agents
}

fn positions(engine: &mut Engine) -> Vec<[f32; 3]> {
    let mut all: Vec<_> = engine
        .world_mut()
        .query_ids::<(&Transform, &NavAgent)>()
        .map(|(id, (t, _))| (id, t.translation))
        .collect();
    all.sort_by_key(|(id, _)| *id);
    all.into_iter().map(|(_, p)| p).collect()
}

fn dist_xz(a: [f32; 3], b: [f32; 3]) -> f32 {
    ludion_core::math::hypot(a[0] - b[0], a[2] - b[2])
}

/// Runs `ticks`, returning the smallest centre distance between agents 0 and 1 and each one's greatest
/// z deviation from its start.
fn cross(engine: &mut Engine, ticks: usize) -> (f32, [f32; 2]) {
    let start = positions(engine);
    let mut min = f32::MAX;
    let mut deviation = [0.0f32; 2];
    for _ in 0..ticks {
        engine.advance_live();
        let now = positions(engine);
        min = min.min(dist_xz(now[0], now[1]));
        for i in 0..2 {
            deviation[i] = deviation[i].max((now[i][2] - start[i][2]).abs());
        }
    }
    (min, deviation)
}

const LEFT: [f32; 3] = [3.0, 0.0, 12.5];
const RIGHT: [f32; 3] = [21.0, 0.0, 12.5];

fn head_on(a: &str, b: &str) -> String {
    open_room(&(avoider(0, LEFT, RIGHT, 6.0, a) + &avoider(1, RIGHT, LEFT, 6.0, b)))
}

#[test]
fn two_walkers_pass_head_on_and_arrive() {
    let radius = "          radius: 0.5\n";
    let mut engine = build_with(config(), &head_on(radius, radius));
    let (min, _) = cross(&mut engine, 400);
    assert!(min >= 1.0 - 0.05, "minimum centre distance {min}");
    let end = positions(&mut engine);
    assert!(
        dist_xz(end[0], RIGHT) < 1.5 && dist_xz(end[1], LEFT) < 1.5,
        "{end:?}"
    );
}

#[test]
fn flyers_on_a_walkers_layer_take_none_of_its_neighbour_slots() {
    let one_slot = "          radius: 0.5\n          max_neighbors: 1\n";
    let mut agents =
        avoider(0, LEFT, RIGHT, 6.0, one_slot) + &avoider(1, RIGHT, LEFT, 6.0, one_slot);
    // Parked flyers just beside the lane, always nearer a walker than the other one is.
    for i in 0..37 {
        let at = [LEFT[0] + 0.5 * i as f32, 0.0, LEFT[2] + 0.3];
        agents += &agent(
            2 + i,
            at,
            "        flying: true\n        speed: 0.0\n        neighbor_layers: 0\n",
        );
    }
    let mut engine = build_with(config(), &open_room(&agents));
    let parked = positions(&mut engine).split_off(2);
    let (min, _) = cross(&mut engine, 400);
    assert!(min >= 1.0 - 0.05, "minimum centre distance {min}");
    let end = positions(&mut engine);
    assert!(
        dist_xz(end[0], RIGHT) < 1.5 && dist_xz(end[1], LEFT) < 1.5,
        "{end:?}"
    );
    assert_eq!(end[2..], parked[..]);
}

#[test]
fn the_higher_priority_agent_deviates_less() {
    let radius = "          radius: 0.5\n";
    let high = format!("{radius}          priority: 1\n");
    let mut engine = build_with(config(), &head_on(&high, radius));
    let (min, deviation) = cross(&mut engine, 400);
    assert!(min >= 1.0 - 0.05, "minimum centre distance {min}");
    assert!(
        deviation[0] < deviation[1],
        "priority 1 deviated {} and priority 0 {}",
        deviation[0],
        deviation[1]
    );
}

#[test]
fn the_default_radius_is_the_class_radius() {
    let class = |name: &str, radius: f32| NavClass {
        name: name.into(),
        radius,
        ..NavClass::default()
    };
    let config = NavConfig {
        classes: vec![class("walker", 0.4), class("forklift", 1.0)],
        ..config()
    };
    let forklift = avoider(0, LEFT, RIGHT, 6.0, "")
        .replace("        speed:", "        class: forklift\n        speed:");
    let walker = avoider(1, RIGHT, LEFT, 6.0, "")
        .replace("        speed:", "        class: walker\n        speed:");
    let mut engine = build_with(config, &open_room(&(forklift + &walker)));
    let (min, _) = cross(&mut engine, 400);
    assert!(
        min >= 1.4 - 0.05,
        "a forklift and a walker stayed {min} apart"
    );
}

#[test]
fn an_avoider_beside_a_blocker_wall_never_stands_on_a_blocked_node() {
    let wall = "  - name: wall\n    components:\n      Transform:\n        translation:\n"
        .to_string()
        + &seq([12.0, 1.0, 5.0], 10)
        + "      NavBlocker:\n        shape:\n          box:\n            half_extents:\n"
        + &seq([0.5, 1.0, 5.0], 14);
    let radius = "          radius: 0.5\n";
    let yaml = head_on(radius, radius).replace("12.5\n", "11.0\n") + &wall;
    let mut engine = build_with(config(), &yaml);
    run(&mut engine, 2);
    for tick in 0..400 {
        engine.advance_live();
        let positions = positions(&mut engine);
        let grid = engine.world().resource::<Nav>().unwrap().grid().unwrap();
        for p in positions {
            if let Some(node) = grid.node_at([p[0], p[1] + 0.6, p[2]]) {
                assert_ne!(grid.mark(node), NodeMark::Block, "tick {tick}: {p:?}");
            }
        }
    }
}

fn crowd(extra: &str) -> String {
    let mut agents = String::new();
    for n in 0..8 {
        let at = [4.0 + 1.0 * (n % 4) as f32, 0.0, 4.0 + 1.0 * (n / 4) as f32];
        let fields = format!(
            "        speed: 3.0\n        neighbor_layers: 2\n{}",
            target_yaml([6.0, 0.0, 8.0])
        );
        agents += &agent(n, at, &fields);
    }
    open_room(&(agents + extra))
}

#[test]
fn agents_without_avoidance_ignore_a_far_avoider() {
    let far = avoider(99, [22.0, 0.0, 22.0], [22.0, 0.0, 2.0], 3.0, "");
    let mut alone = build_with(config(), &crowd(""));
    let mut with = build_with(config(), &crowd(&far));
    run(&mut alone, 120);
    run(&mut with, 120);
    let a = positions(&mut alone);
    let b = positions(&mut with);
    assert_eq!(a[..], b[..a.len()], "separation-only agents are unchanged");
}

fn crossing() -> Engine {
    let mut agents = String::new();
    for n in 0..6 {
        let z = 8.0 + 1.6 * n as f32;
        agents += &avoider(n, [3.0, 0.0, z], [21.0, 0.0, z + 0.05], 5.0, "");
        agents += &avoider(n + 6, [21.0, 0.0, z + 0.8], [3.0, 0.0, z + 0.75], 5.0, "");
    }
    build_with(config(), &open_room(&agents))
}

#[test]
fn a_crossing_is_the_same_at_any_thread_count() {
    let one = par::with_threads(1, || trace(&mut crossing(), 120));
    let many = par::with_threads(8, || trace(&mut crossing(), 120));
    assert_eq!(one, many);
    assert_ne!(one[0], one[119], "the crowd moved");
}

#[test]
fn a_restore_mid_crossing_rejoins_the_trace() {
    let whole = trace(&mut crossing(), 160);
    let mut first = crossing();
    trace(&mut first, 70);
    let snapshot = snapshot_of(&mut first);
    let mut resumed = crossing();
    resumed
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .unwrap();
    assert_eq!(trace(&mut resumed, 90), whole[70..]);
}

#[test]
fn invalid_avoidance_is_refused_with_l1528() {
    for bad in [
        "        avoidance:\n          radius: 0.0\n",
        "        avoidance:\n          horizon_s: -1.0\n",
        "        avoidance:\n          max_neighbors: 17\n",
        "        avoidance:\n          max_neighbors: 0\n",
        "        flying: true\n        avoidance: {}\n",
    ] {
        let yaml = format!(
            "{}  - name: bad\n    components:\n      NavAgent:\n{bad}",
            scene(&[ground()])
        );
        let mut engine = steering_builder().nav(config()).build().unwrap();
        let error = engine.load_inline_scene(&yaml).unwrap_err();
        assert!(format!("{error:?}").contains("L1528"), "{bad}: {error:?}");
    }
}

/// Metres per second the test drives a [`NavObstacle`] along +z.
const OBSTACLE_SPEED: f32 = 1.5;

/// The test's own mover for obstacles: constant speed along +z, after `nav_steer` like any game mover.
fn obstacle_mover(world: &mut ludion_ecs::World, ctx: &ludion_ecs::SystemCtx) {
    let ids: Vec<_> = world
        .query_ids::<(&NavObstacle,)>()
        .map(|(id, _)| id)
        .collect();
    for id in ids {
        if let Ok(Some(transform)) = world.get_mut::<Transform>(id) {
            transform.translation[2] += OBSTACLE_SPEED * ctx.dt;
        }
    }
}

fn obstacle_yaml(at: [f32; 3], extra: &str) -> String {
    format!(
        "  - name: forklift
    components:
      Transform:
        translation:
{}      NavObstacle:
{extra}",
        seq(at, 10)
    )
}

/// One avoider walking east along z = 12.5 while a forklift obstacle drives north across its lane.
fn obstacle_crossing(avoider_fields: &str) -> Engine {
    let walker = avoider(0, LEFT, RIGHT, 2.5, avoider_fields);
    let yaml = open_room(
        &(walker
            + &obstacle_yaml(
                [12.0, 0.0, 5.0],
                "        radius: 1.0
",
            )),
    );
    let mut engine = steering_builder()
        .nav(config())
        .system("mover", mover)
        .system("obstacle_mover", obstacle_mover)
        .build()
        .expect("boots");
    engine.load_inline_scene(&yaml).unwrap();
    engine
}

fn obstacle_state(engine: &mut Engine) -> NavObstacleState {
    let id = engine
        .world_mut()
        .query_ids::<(&NavObstacle,)>()
        .map(|(id, _)| id)
        .next()
        .unwrap();
    *engine
        .world()
        .get::<NavObstacleState>(id)
        .unwrap()
        .expect("nav_steer wrote the state")
}

#[test]
fn an_avoider_yields_to_a_moving_obstacle() {
    let mut engine = obstacle_crossing("");
    let mut min = f32::MAX;
    for tick in 0..300 {
        engine.advance_live();
        let agent = positions(&mut engine)[0];
        let at = engine
            .world_mut()
            .query_ids::<(&Transform, &NavObstacle)>()
            .map(|(_, (t, _))| t.translation)
            .next()
            .unwrap();
        min = min.min(dist_xz(agent, at));
        if tick >= 2 {
            let v = obstacle_state(&mut engine).velocity;
            assert!(
                (v[2] - OBSTACLE_SPEED).abs() < 1e-4 && v[0].abs() < 1e-4,
                "tick {tick}: state velocity {v:?}"
            );
        }
    }
    assert!(min >= 1.5 - 0.05, "minimum centre distance {min}");
}

#[test]
fn a_disabled_obstacle_is_ignored_but_keeps_tracking() {
    let mut engine = obstacle_crossing("");
    let id = engine
        .world_mut()
        .query_ids::<(&NavObstacle,)>()
        .map(|(id, _)| id)
        .next()
        .unwrap();
    engine
        .world_mut()
        .get_mut::<NavObstacle>(id)
        .unwrap()
        .unwrap()
        .enabled = false;
    run(&mut engine, 60);
    let v = obstacle_state(&mut engine).velocity;
    assert!((v[2] - OBSTACLE_SPEED).abs() < 1e-4, "{v:?}");
}

#[test]
fn an_obstacle_crossing_is_the_same_at_any_thread_count() {
    let one = par::with_threads(1, || trace(&mut obstacle_crossing(""), 200));
    let many = par::with_threads(8, || trace(&mut obstacle_crossing(""), 200));
    assert_eq!(one, many);
}

#[test]
fn a_restore_mid_pass_keeps_the_obstacle_state() {
    let whole = trace(&mut obstacle_crossing(""), 160);
    let mut first = obstacle_crossing("");
    trace(&mut first, 70);
    let state = obstacle_state(&mut first);
    let snapshot = snapshot_of(&mut first);
    let mut resumed = obstacle_crossing("");
    resumed
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .unwrap();
    assert_eq!(obstacle_state(&mut resumed), state);
    assert_eq!(trace(&mut resumed, 90), whole[70..]);
}

#[test]
fn a_far_obstacle_leaves_separation_only_agents_unchanged() {
    let far = obstacle_yaml(
        [22.0, 0.0, 22.0],
        "        radius: 1.0
",
    );
    let mut alone = build_with(config(), &crowd(""));
    let mut with = build_with(config(), &crowd(&far));
    run(&mut alone, 120);
    run(&mut with, 120);
    assert_eq!(positions(&mut alone), positions(&mut with));
}

#[test]
fn an_invalid_obstacle_radius_is_refused_with_l1528() {
    for bad in ["radius: 0.0", "radius: -1.0"] {
        let yaml = format!(
            "{}  - name: bad
    components:
      NavObstacle:
        {bad}
",
            scene(&[ground()])
        );
        let mut engine = steering_builder().nav(config()).build().unwrap();
        let error = engine.load_inline_scene(&yaml).unwrap_err();
        assert!(format!("{error:?}").contains("L1528"), "{bad}: {error:?}");
    }
}

#[test]
fn a_dense_overlapping_crowd_never_exceeds_its_speed() {
    const SPEED: f32 = 4.0;
    const DT: f32 = 1.0 / 60.0;
    // Fifty spots on a sunflower spiral, two agents exactly on each, the pair heading opposite ways.
    let mut agents = String::new();
    for n in 0..100 {
        let k = (n / 2) as f32;
        let r = 3.0 * ludion_core::math::sqrt((k + 0.5) / 50.0);
        let angle = k * 2.399963;
        let at = [
            12.0 + r * ludion_core::math::cos(angle),
            0.0,
            12.0 + r * ludion_core::math::sin(angle),
        ];
        let goal = [if n % 2 == 0 { 21.0 } else { 3.0 }, 0.0, 12.0];
        agents += &avoider(n, at, goal, SPEED, "");
    }
    let mut engine = build_with(config(), &open_room(&agents));
    let mut last = positions(&mut engine);
    for tick in 0..240 {
        engine.advance_live();
        let mut steering: Vec<_> = engine
            .world_mut()
            .query_ids::<(&NavSteering, &NavAgent)>()
            .map(|(id, (s, _))| (id, s.velocity))
            .collect();
        steering.sort_by_key(|(id, _)| *id);
        for (id, v) in steering {
            let speed = ludion_core::math::hypot(v[0], v[2]);
            assert!(speed <= SPEED + 1e-3, "tick {tick}: {id:?} steers {v:?}");
        }
        let now = positions(&mut engine);
        for (i, (&from, &to)) in last.iter().zip(&now).enumerate() {
            let step = dist_xz(from, to);
            assert!(
                step <= SPEED * DT + 1e-3,
                "tick {tick}: agent {i} moved {step} m, {from:?} -> {to:?}"
            );
        }
        last = now;
    }
}
