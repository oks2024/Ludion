//! Flyer steering behaviours: arrive, pursue, flee, evade, orbit, the turn cap and the planar rule.

use ludion_ai::{AiLevel, AiRate};
use ludion_core::codes::code;
use ludion_core::ids::EntityId;
use ludion_core::math::acos;
use ludion_core::par;
use ludion_ecs::World;
use ludion_engine::diagnostics::Diagnostics;
use ludion_engine::{
    Engine, NavAgent, NavBehaviour, NavSteering, Transform, TransformHierarchy, nav_steer,
};
use ludion_physics::{ThrustMotor, ThrustPlane};
use ludion_protocol::Command;
use ludion_protocol::command::EngineRestoreParams;
use ludion_spatial::{Plane, spatial3d};

use crate::nav::{
    agent, ground, run, scene, seq, snapshot_of, steering_builder, target_yaml, trace,
};

/// Applies a flyer's steering in 3D: `pos += velocity * dt`.
fn mover_3d(world: &mut World, ctx: &ludion_ecs::SystemCtx) {
    let moves: Vec<_> = world
        .query_ids::<(&Transform, &NavSteering, &NavAgent)>()
        .filter(|(_, (_, _, a))| a.flying)
        .map(|(id, (t, s, _))| (id, t.translation, s.velocity))
        .collect();
    for (id, at, v) in moves {
        let next = std::array::from_fn(|i| at[i] + v[i] * ctx.dt);
        world.get_mut::<Transform>(id).unwrap().unwrap().translation = next;
    }
}

/// [`crate::nav::mover`]'s planar step for walkers only (the ground here is flat).
fn walker_mover(world: &mut World, ctx: &ludion_ecs::SystemCtx) {
    let moves: Vec<_> = world
        .query_ids::<(&Transform, &NavSteering, &NavAgent)>()
        .filter(|(_, (_, _, a))| !a.flying)
        .map(|(id, (t, s, _))| (id, t.translation, s.velocity))
        .collect();
    for (id, at, v) in moves {
        let next = [at[0] + v[0] * ctx.dt, at[1], at[2] + v[2] * ctx.dt];
        world.get_mut::<Transform>(id).unwrap().unwrap().translation = next;
    }
}

#[test]
fn existing_agents_hash_as_before() {
    let flyer = format!(
        "        flying: true\n        speed: 5.0\n        neighbor_layers: 2\n{}",
        target_yaml([16.0, 4.0, 14.0])
    );
    let walker = format!("        speed: 4.0\n{}", target_yaml([18.0, 0.0, 6.0]));
    let mut yaml = scene(&[ground()]);
    yaml += &agent(0, [4.0, 3.0, 12.0], &flyer);
    yaml += &agent(1, [4.4, 3.2, 12.1], &flyer);
    yaml += &agent(2, [3.0, 0.0, 3.0], &walker);
    let mut engine = steering_builder()
        .nav(crate::nav::config())
        .system("mover_3d", mover_3d)
        .system("walker_mover", walker_mover)
        .build()
        .expect("boots");
    engine.load_inline_scene(&yaml).unwrap();
    let hashes = trace(&mut engine, 120);
    let folded = (hashes[119], hashes.iter().fold(0, |a, h| a ^ h));
    assert_eq!(folded, (6277925245880169724, 16578248965856605762));
}

/// The scene's first entity, at `at`: what the agents after it chase.
fn mark(at: [f32; 3]) -> String {
    format!(
        "  - name: t\n    components:\n      Transform:\n        translation:\n{}",
        seq(at, 10)
    )
}

const CHASE_MARK: &str = "        target_entity:\n          index: 0\n          generation: 0\n";

/// A flyer with no separation, so only its behaviour moves it.
fn flyer(behaviour: &str, extra: &str) -> String {
    format!(
        "        flying: true\n        neighbor_layers: 0\n        behaviour: {behaviour}\n{extra}"
    )
}

/// Flyers only: the given entities, the mark (if any) moving from `start` at `velocity`.
fn sky(entities: &str, start: [f32; 3], velocity: [f32; 3]) -> Engine {
    let slide = move |world: &mut World, ctx: &ludion_ecs::SystemCtx| {
        let all: Vec<_> = world
            .query_ids::<(&Transform,)>()
            .map(|(id, _)| id)
            .collect();
        for id in all {
            if world.has::<NavAgent>(id) {
                continue;
            }
            let t = ctx.frame.as_u64() as f32 * ctx.dt;
            let at = std::array::from_fn(|i| start[i] + velocity[i] * t);
            world.get_mut::<Transform>(id).unwrap().unwrap().translation = at;
        }
    };
    let mut engine = Engine::builder()
        .system(
            "spatial3d_rebuild",
            spatial3d::rebuild::<Transform, TransformHierarchy>,
        )
        .system("slide", slide)
        .system("nav_steer", nav_steer)
        .system("mover_3d", mover_3d)
        .build()
        .expect("boots");
    engine.load_inline_scene(&(scene(&[]) + entities)).unwrap();
    engine
}

/// The agents' ids in scene order.
fn agents(engine: &mut Engine) -> Vec<EntityId> {
    let mut ids: Vec<_> = engine
        .world_mut()
        .query_ids::<(&NavAgent,)>()
        .map(|(id, _)| id)
        .collect();
    ids.sort();
    ids
}

fn position(engine: &Engine, id: EntityId) -> [f32; 3] {
    engine
        .world()
        .get::<Transform>(id)
        .unwrap()
        .unwrap()
        .translation
}

fn steering(engine: &Engine, id: EntityId) -> NavSteering {
    *engine.world().get::<NavSteering>(id).unwrap().unwrap()
}

fn mark_id(engine: &mut Engine) -> EntityId {
    let ids: Vec<_> = engine
        .world_mut()
        .query_ids::<(&Transform,)>()
        .map(|(id, _)| id)
        .collect();
    let agents = agents(engine);
    ids.into_iter().find(|id| !agents.contains(id)).unwrap()
}

fn distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    let d: [f32; 3] = std::array::from_fn(|i| a[i] - b[i]);
    (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
}

fn length(v: [f32; 3]) -> f32 {
    distance(v, [0.0; 3])
}

#[test]
fn arrive_slows_and_stops_at_the_radius() {
    let fields = flyer("arrive", &target_yaml([10.0, 0.0, 0.0]));
    let mut engine = sky(&agent(0, [0.0; 3], &fields), [0.0; 3], [0.0; 3]);
    let a = agents(&mut engine)[0];
    let mut speeds = Vec::new();
    for _ in 0..900 {
        engine.advance_live();
        let d = distance(position(&engine, a), [10.0, 0.0, 0.0]);
        let speed = length(steering(&engine, a).velocity);
        assert!(position(&engine, a)[0] < 10.0, "no overshoot");
        if d > 4.1 {
            assert!((speed - 4.0).abs() < 1e-4, "full speed at {d}: {speed}");
        }
        speeds.push(speed);
    }
    assert!(speeds.windows(2).all(|w| w[1] <= w[0] + 1e-4));
    assert!(distance(position(&engine, a), [10.0, 0.0, 0.0]) < 0.51);
    assert!(speeds[899] < 0.02);
}

/// Ticks until the agent is within a metre of the mark.
fn catch(behaviour: &str) -> (usize, Engine) {
    let fields = flyer(
        behaviour,
        &format!(
            "        speed: 5.0\n        arrive_radius: 1.0\n{}",
            CHASE_MARK
        ),
    );
    let start = [10.0, 0.0, 0.0];
    let entities = mark(start) + &agent(0, [0.0; 3], &fields);
    let mut engine = sky(&entities, start, [0.0, 0.0, 3.0]);
    let (a, t) = (agents(&mut engine)[0], mark_id(&mut engine));
    // `seek` does not read `target_entity`, so the game writes its `target`.
    for tick in 1..2000 {
        if behaviour == "seek" {
            let at = position(&engine, t);
            engine
                .world_mut()
                .get_mut::<NavAgent>(a)
                .unwrap()
                .unwrap()
                .target = at;
        }
        engine.advance_live();
        if distance(position(&engine, a), position(&engine, t)) <= 1.0 {
            return (tick, engine);
        }
    }
    panic!("{behaviour} never caught the mark");
}

#[test]
fn pursue_catches_sooner_than_seek_and_holds_station() {
    let (seeking, _) = catch("seek");
    let (pursuing, mut engine) = catch("pursue");
    assert!(pursuing < seeking, "{pursuing} vs {seeking}");
    let (a, t) = (agents(&mut engine)[0], mark_id(&mut engine));
    run(&mut engine, 300);
    assert!(distance(position(&engine, a), position(&engine, t)) < 1.2);
    let v = steering(&engine, a).velocity;
    assert!(distance(v, [0.0, 0.0, 3.0]) < 0.05, "{v:?}");
}

#[test]
fn flee_and_evade_open_the_distance_differently() {
    let mut ends = Vec::new();
    for behaviour in ["flee", "evade"] {
        // `flee` reads only the point; `evade` the moving mark.
        let fields = if behaviour == "flee" {
            flyer(behaviour, &target_yaml([10.0, 0.0, -5.0]))
        } else {
            flyer(behaviour, CHASE_MARK)
        };
        let start = [10.0, 0.0, -5.0];
        let entities = mark(start) + &agent(0, [0.0; 3], &fields);
        let mut engine = sky(&entities, start, [0.0, 0.0, 3.0]);
        let a = agents(&mut engine)[0];
        run(&mut engine, 60);
        let end = position(&engine, a);
        assert!(
            distance(end, [10.0, 0.0, -5.0]) > distance([0.0; 3], start) + 2.0,
            "{behaviour}: {end:?}"
        );
        ends.push(end);
    }
    assert!(distance(ends[0], ends[1]) > 0.5, "{ends:?}");
}

/// The sign of the last step's turn about +Y, and the horizontal radius.
fn orbit(sense: &str) -> (f32, f32, f32) {
    let fields = flyer("orbit", &format!("        orbit_sense: {sense}\n"));
    let mut engine = sky(&agent(0, [8.0, 1.0, 0.0], &fields), [0.0; 3], [0.0; 3]);
    let a = agents(&mut engine)[0];
    run(&mut engine, 600);
    let before = position(&engine, a);
    run(&mut engine, 1);
    let after = position(&engine, a);
    let turn = before[2] * after[0] - before[0] * after[2];
    let radius = (after[0] * after[0] + after[2] * after[2]).sqrt();
    (turn, radius, after[1])
}

#[test]
fn orbit_settles_on_its_radius_in_its_sense() {
    for (sense, sign) in [("ccw", 1.0f32), ("cw", -1.0)] {
        let (turn, radius, height) = orbit(sense);
        assert!(turn * sign > 0.0, "{sense}: {turn}");
        assert!((radius - 4.0).abs() < 0.4, "{sense}: {radius}");
        assert!(height.abs() < 0.1, "{sense}: {height}");
    }
}

fn add_motor(engine: &mut Engine, id: EntityId, axes: Plane) {
    let motor = ThrustMotor {
        plane: Some(ThrustPlane {
            axes,
            at: 0.0,
            spring: None,
        }),
        ..ThrustMotor::default()
    };
    engine.world_mut().insert(id, motor).unwrap();
}

#[test]
fn a_thrust_plane_keeps_the_steering_in_it() {
    let fields = flyer("seek", &target_yaml([5.0, 6.0, 0.0]));
    let mut engine = sky(&agent(0, [0.0; 3], &fields), [0.0; 3], [0.0; 3]);
    let a = agents(&mut engine)[0];
    add_motor(&mut engine, a, Plane::Xz);
    for _ in 0..30 {
        engine.advance_live();
        assert_eq!(steering(&engine, a).velocity[1], 0.0);
    }
    assert!(position(&engine, a)[0] > 1.0);

    let mut engine = sky(
        &agent(0, [6.0, 0.0, 2.0], &flyer("orbit", "")),
        [0.0; 3],
        [0.0; 3],
    );
    let a = agents(&mut engine)[0];
    add_motor(&mut engine, a, Plane::Xy);
    run(&mut engine, 600);
    let at = position(&engine, a);
    assert_eq!((at[2], steering(&engine, a).velocity[2]), (2.0, 0.0));
    assert!(
        ((at[0] * at[0] + at[1] * at[1]).sqrt() - 4.0).abs() < 0.4,
        "{at:?}"
    );
}

#[test]
fn turn_rate_bounds_the_change_of_direction() {
    let fields = flyer(
        "seek",
        &format!(
            "        turn_rate_deg: 90.0\n{}",
            target_yaml([50.0, 0.0, 0.0])
        ),
    );
    let mut engine = sky(&agent(0, [0.0; 3], &fields), [0.0; 3], [0.0; 3]);
    let a = agents(&mut engine)[0];
    run(&mut engine, 2);
    engine
        .world_mut()
        .get_mut::<NavAgent>(a)
        .unwrap()
        .unwrap()
        .target = [-50.0, 0.0, 0.0];
    let step = 90f32.to_radians() / 60.0;
    let mut last = steering(&engine, a).velocity;
    for _ in 0..180 {
        engine.advance_live();
        let v = steering(&engine, a).velocity;
        let dot: f32 = (0..3).map(|i| v[i] * last[i]).sum();
        let angle = acos((dot / (length(v) * length(last))).clamp(-1.0, 1.0));
        assert!(angle <= step + 1e-3, "{angle} above {step}");
        assert!((length(v) - 4.0).abs() < 1e-3);
        last = v;
    }
    assert!(last[0] < -3.9, "it came about: {last:?}");
}

#[test]
fn a_despawned_target_leaves_the_target_point() {
    let fields = flyer(
        "pursue",
        &format!("{CHASE_MARK}{}", target_yaml([0.0, 0.0, 20.0])),
    );
    let entities = mark([20.0, 0.0, 0.0]) + &agent(0, [0.0; 3], &fields);
    let mut engine = sky(&entities, [20.0, 0.0, 0.0], [0.0; 3]);
    let (a, t) = (agents(&mut engine)[0], mark_id(&mut engine));
    run(&mut engine, 2);
    assert_eq!(steering(&engine, a).tracked, Some(t));
    assert_eq!(steering(&engine, a).tracked_at, [20.0, 0.0, 0.0]);
    assert!(steering(&engine, a).velocity[0] > 3.9);
    engine.world_mut().despawn(t).unwrap();
    run(&mut engine, 1);
    let s = steering(&engine, a);
    assert_eq!((s.tracked, s.tracked_at), (None, [0.0; 3]));
    assert!(s.velocity[2] > 3.9, "{s:?}");
}

#[test]
fn an_evader_with_no_target_holds_still() {
    let start = [20.0, 0.0, 0.0];
    let entities = mark(start) + &agent(0, [0.0; 3], &flyer("evade", CHASE_MARK));
    let mut engine = sky(&entities, start, [0.0; 3]);
    let (a, t) = (agents(&mut engine)[0], mark_id(&mut engine));
    run(&mut engine, 2);
    assert!(steering(&engine, a).velocity[0] < -3.9);
    engine.world_mut().despawn(t).unwrap();
    run(&mut engine, 1);
    assert_eq!(steering(&engine, a).velocity, [0.0; 3]);

    let mut engine = sky(
        &agent(0, [3.0, 0.0, 0.0], &flyer("evade", "")),
        [0.0; 3],
        [0.0; 3],
    );
    let a = agents(&mut engine)[0];
    run(&mut engine, 2);
    assert_eq!(steering(&engine, a).velocity, [0.0; 3]);
}

#[test]
fn a_scene_agent_targeting_itself_is_refused() {
    let mut engine = steering_builder().build().expect("boots");
    let entities = agent(0, [0.0; 3], &flyer("pursue", CHASE_MARK));
    let error = engine
        .load_inline_scene(&(scene(&[]) + &entities))
        .unwrap_err();
    let error = format!("{error:?}");
    assert!(error.contains("L1017"), "{error}");
    assert!(error.contains("/target_entity"), "{error}");
}

#[test]
fn a_gated_pursuer_reads_the_target_velocity_over_its_period() {
    let fields = flyer(
        "pursue",
        &format!("        arrive_radius: 3.0\n{CHASE_MARK}"),
    );
    let start = [1.0, 0.0, 0.0];
    let entities = mark(start) + &agent(0, [0.0; 3], &fields);
    let mut engine = sky(&entities, start, [0.0, 0.0, 3.0]);
    let a = agents(&mut engine)[0];
    let rate = AiRate {
        level: AiLevel::Reduced,
        period_ticks: 6,
    };
    engine.world_mut().insert(a, rate).unwrap();
    run(&mut engine, 30);
    let v = steering(&engine, a).velocity;
    assert!(distance(v, [0.0, 0.0, 3.0]) < 0.05, "{v:?}");
}

/// Every behaviour at once around one crossing mark.
fn mixed() -> Engine {
    let start = [10.0, 0.0, -5.0];
    let mut entities = mark(start);
    for (n, behaviour) in ["seek", "arrive", "pursue", "flee", "evade", "orbit"]
        .into_iter()
        .enumerate()
    {
        let fields = format!(
            "        flying: true\n        behaviour: {behaviour}\n        turn_rate_deg: 200.0\n{CHASE_MARK}{}",
            target_yaml([3.0, 2.0, 1.0])
        );
        entities += &agent(n, [0.4 * n as f32, 1.0, 0.2 * n as f32], &fields);
    }
    sky(&entities, start, [0.0, 0.0, 3.0])
}

#[test]
fn a_mixed_flock_repeats_at_any_thread_count_and_after_a_restore() {
    let whole = trace(&mut mixed(), 120);
    assert_eq!(trace(&mut mixed(), 120), whole);
    let one = par::with_threads(1, || trace(&mut mixed(), 120));
    let many = par::with_threads(8, || trace(&mut mixed(), 120));
    assert_eq!((&one, &many), (&whole, &whole));

    let mut first = mixed();
    trace(&mut first, 50);
    let snapshot = snapshot_of(&mut first);
    let mut resumed = mixed();
    resumed
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .unwrap();
    assert_eq!(trace(&mut resumed, 70), whole[50..]);
}

#[test]
fn a_scene_walker_with_a_behaviour_is_refused() {
    let fields = "        behaviour: pursue\n";
    let mut engine = steering_builder().build().expect("boots");
    let error = engine
        .load_inline_scene(&(scene(&[ground()]) + &agent(0, [3.0, 0.0, 3.0], fields)))
        .unwrap_err();
    assert!(format!("{error:?}").contains("L1529"), "{error:?}");
}

#[test]
fn a_walker_given_a_behaviour_from_code_reports_once_and_seeks() {
    let walk = |behaviour: NavBehaviour| {
        let fields = target_yaml([18.0, 0.0, 6.0]);
        let mut engine = steering_builder()
            .nav(crate::nav::config())
            .system("walker_mover", walker_mover)
            .build()
            .expect("boots");
        engine
            .load_inline_scene(&(scene(&[ground()]) + &agent(0, [3.0, 0.0, 3.0], &fields)))
            .unwrap();
        let a = agents(&mut engine)[0];
        engine
            .world_mut()
            .get_mut::<NavAgent>(a)
            .unwrap()
            .unwrap()
            .behaviour = behaviour;
        run(&mut engine, 30);
        let reports = engine
            .world()
            .resource::<Diagnostics>()
            .unwrap()
            .reported(code::NAV_FLYER_ONLY)
            .count();
        (position(&engine, a), steering(&engine, a), reports)
    };
    let (seek_at, seek, none) = walk(NavBehaviour::Seek);
    let (flee_at, flee, one) = walk(NavBehaviour::Flee);
    assert_eq!((flee_at, flee), (seek_at, seek));
    assert_eq!((none, one), (0, 1));
}
