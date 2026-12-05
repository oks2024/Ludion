//! `attack_places_step` over the real engine: seating by bearing, the attack limit, release by
//! despawn, clear and switch, demotion, fairness, the codes, and determinism.

use ludion_core::codes::code;
use ludion_core::diagnostics::DiagnosticCode;
use ludion_core::ids::EntityId;
use ludion_core::math::{cos, sin};
use ludion_ecs::{SystemCtx, World};
use ludion_engine::components::{AttackPlaces, AttackRing, AttackState, Attacker};
use ludion_engine::diagnostics::Diagnostics;
use ludion_engine::{Engine, EngineBuilder, Transform, attack_places, attack_places_step};
use ludion_protocol::command::EngineRestoreParams;
use ludion_protocol::{Command, ResponseBody};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Walks an entity around `centre` at `radius`, `speed` radians per tick from `phase`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
struct Orbit {
    centre: [f32; 3],
    radius: f32,
    phase: f32,
    speed: f32,
}

fn mover(world: &mut World, ctx: &SystemCtx) {
    let tick = ctx.game_time.ticks() as f32;
    let mut ids: Vec<EntityId> = world.query_ids::<(&Orbit,)>().map(|(id, _)| id).collect();
    ids.sort();
    for id in ids {
        let orbit = world.component::<Orbit>(id).unwrap().clone();
        let angle = orbit.phase + orbit.speed * tick;
        world.component_mut::<Transform>(id).unwrap().translation = [
            orbit.centre[0] + orbit.radius * cos(angle),
            orbit.centre[1],
            orbit.centre[2] + orbit.radius * sin(angle),
        ];
    }
}

fn none(_: &mut World, _: &SystemCtx) {}

/// The test game: `mover`, then `pre`, then the step when `step` is set.
fn game_with<F>(step: bool, pre: F) -> EngineBuilder
where
    F: Fn(&mut World, &SystemCtx) + Send + Sync + 'static,
{
    let builder = Engine::builder()
        .components(|reg| {
            reg.register::<Orbit>("Orbit")?;
            reg.register::<Patience>("Patience")?;
            attack_places::register(reg)
        })
        .system("mover", mover)
        .system("pre", pre);
    if step {
        builder.system("attack_places", attack_places_step)
    } else {
        builder
    }
}

fn boot_with<F>(pre: F) -> Engine
where
    F: Fn(&mut World, &SystemCtx) + Send + Sync + 'static,
{
    let mut engine = game_with(true, pre).build().expect("boots");
    engine
        .load_inline_scene("format: 1\nentities: []\n")
        .unwrap();
    engine
}

fn boot() -> Engine {
    boot_with(none)
}

fn at(p: [f32; 3]) -> Transform {
    Transform {
        translation: p,
        ..Transform::default()
    }
}

fn places(limit: u32, radius: f32, count: u32) -> AttackPlaces {
    AttackPlaces {
        limit,
        ring: AttackRing { radius, count },
    }
}

fn target(world: &mut World, p: [f32; 3], places: AttackPlaces) -> EntityId {
    let e = world.spawn();
    world.insert(e, at(p)).unwrap();
    world.insert(e, places).unwrap();
    e
}

fn attacker(world: &mut World, p: [f32; 3], target: EntityId) -> EntityId {
    let e = world.spawn();
    world.insert(e, at(p)).unwrap();
    world
        .insert(
            e,
            Attacker {
                target: Some(target),
                ..Attacker::default()
            },
        )
        .unwrap();
    e
}

/// An attacker walking a circle of `radius` around `centre`.
fn orbiter(
    world: &mut World,
    centre: [f32; 3],
    radius: f32,
    i: usize,
    target: EntityId,
) -> EntityId {
    let e = attacker(world, centre, target);
    world
        .insert(
            e,
            Orbit {
                centre,
                radius,
                phase: i as f32 * 0.37,
                speed: 0.05 + (i % 3) as f32 * 0.02,
            },
        )
        .unwrap();
    e
}

fn get(engine: &Engine, e: EntityId) -> Attacker {
    engine.world().component::<Attacker>(e).unwrap().clone()
}

fn in_state(engine: &Engine, ids: &[EntityId], state: AttackState) -> Vec<EntityId> {
    let mut found: Vec<EntityId> = ids
        .iter()
        .copied()
        .filter(|&e| get(engine, e).state == state)
        .collect();
    found.sort_by_key(|&e| (get(engine, e).since, e));
    found
}

fn run(engine: &mut Engine, ticks: u64) {
    for _ in 0..ticks {
        engine.advance_live();
    }
}

fn reported(engine: &Engine, code: DiagnosticCode) -> usize {
    engine
        .world()
        .resource::<Diagnostics>()
        .unwrap()
        .reported(code)
        .count()
}

/// Checks one target's crowd: `attacking`, `waiting` and `refused` counts, distinct places for the
/// holders, a point exactly for the holders.
fn assert_counts(engine: &Engine, ids: &[EntityId], counts: [usize; 3]) {
    let states = [
        AttackState::Attacking,
        AttackState::Waiting,
        AttackState::Refused,
    ];
    let found = states.map(|s| in_state(engine, ids, s).len());
    assert_eq!(found, counts, "attacking, waiting, refused");
    let mut held: Vec<u32> = Vec::new();
    for &e in ids {
        let a = get(engine, e);
        let holder = matches!(a.state, AttackState::Attacking | AttackState::Waiting);
        assert_eq!(a.place.is_some(), holder, "{e:?}: {a:?}");
        assert_eq!(a.point.is_some(), holder, "{e:?}: {a:?}");
        held.extend(a.place);
    }
    let total = held.len();
    held.sort();
    held.dedup();
    assert_eq!(held.len(), total, "holders share a place");
}

fn crowd_of(engine: &mut Engine, n: usize, limit: u32, count: u32) -> (EntityId, Vec<EntityId>) {
    let world = engine.world_mut();
    let t = target(world, [0.0; 3], places(limit, 1.6, count));
    let ids = (0..n)
        .map(|i| orbiter(world, [0.0; 3], 6.0, i, t))
        .collect();
    (t, ids)
}

#[test]
fn a_hundred_attackers_split_into_limit_attackers_ring_waiters_and_refused() {
    let mut engine = boot();
    let (_, ids) = crowd_of(&mut engine, 100, 4, 8);
    for _ in 0..30 {
        run(&mut engine, 1);
        assert_counts(&engine, &ids, [4, 4, 92]);
    }
}

#[test]
fn the_point_is_the_ring_place_around_the_target() {
    let mut engine = boot();
    let world = engine.world_mut();
    let t = target(world, [10.0, 2.0, -4.0], places(1, 2.0, 4));
    let e = attacker(world, [10.0, 0.0, 0.0], t);
    run(&mut engine, 1);
    let a = get(&engine, e);
    assert_eq!(a.place, Some(1), "+z of the target");
    let point = a.point.unwrap();
    assert!((point[0] - 10.0).abs() < 1e-5, "{point:?}");
    assert_eq!(point[1], 2.0);
    assert!((point[2] - -2.0).abs() < 1e-5, "{point:?}");
    assert_eq!(a.holding, Some(t));
}

#[test]
fn raising_the_limit_admits_the_earliest_waiters_next_tick() {
    let mut engine = boot();
    let (t, ids) = crowd_of(&mut engine, 20, 4, 8);
    run(&mut engine, 5);
    let earliest: Vec<EntityId> = in_state(&engine, &ids, AttackState::Waiting)[..2].to_vec();
    engine
        .world_mut()
        .component_mut::<AttackPlaces>(t)
        .unwrap()
        .limit = 6;
    run(&mut engine, 1);
    assert_counts(&engine, &ids, [6, 2, 12]);
    for e in earliest {
        assert_eq!(get(&engine, e).state, AttackState::Attacking, "{e:?}");
    }
}

/// Frees an attacking holder's place by `release`, then checks the earliest waiter attacks and
/// the earliest refused is seated on the freed place.
fn released_place_goes_to_the_queue(release: impl Fn(&mut World, EntityId, EntityId)) {
    let mut engine = boot();
    let (_, ids) = crowd_of(&mut engine, 20, 4, 8);
    let other = target(engine.world_mut(), [50.0, 0.0, 0.0], places(1, 1.0, 4));
    run(&mut engine, 5);
    let holder = in_state(&engine, &ids, AttackState::Attacking)[0];
    let freed = get(&engine, holder).place;
    let waiter = in_state(&engine, &ids, AttackState::Waiting)[0];
    let refused = in_state(&engine, &ids, AttackState::Refused)[0];
    release(engine.world_mut(), holder, other);
    run(&mut engine, 1);
    let rest: Vec<EntityId> = ids.iter().copied().filter(|&e| e != holder).collect();
    assert_counts(&engine, &rest, [4, 4, 11]);
    assert_eq!(get(&engine, waiter).state, AttackState::Attacking);
    let seated = get(&engine, refused);
    assert_eq!(seated.state, AttackState::Waiting);
    assert_eq!(seated.place, freed);
}

#[test]
fn despawning_an_attacker_frees_its_place() {
    released_place_goes_to_the_queue(|world, holder, _| world.despawn(holder).unwrap());
}

#[test]
fn clearing_the_target_frees_the_place_and_idles_the_attacker() {
    released_place_goes_to_the_queue(|world, holder, _| {
        world.component_mut::<Attacker>(holder).unwrap().target = None;
    });
}

#[test]
fn switching_target_frees_the_place_and_queues_on_the_new_target() {
    let mut engine = boot();
    let (_, ids) = crowd_of(&mut engine, 6, 1, 4);
    let other = target(engine.world_mut(), [50.0, 0.0, 0.0], places(1, 1.0, 4));
    run(&mut engine, 3);
    let holder = in_state(&engine, &ids, AttackState::Attacking)[0];
    engine
        .world_mut()
        .component_mut::<Attacker>(holder)
        .unwrap()
        .target = Some(other);
    run(&mut engine, 1);
    let moved = get(&engine, holder);
    assert_eq!(moved.holding, Some(other));
    assert_eq!(
        moved.state,
        AttackState::Attacking,
        "alone on the new target"
    );
    let rest: Vec<EntityId> = ids.iter().copied().filter(|&e| e != holder).collect();
    assert_counts(&engine, &rest, [1, 3, 1]);
}

#[test]
fn a_cleared_attacker_is_idle_with_no_runtime_state() {
    let mut engine = boot();
    let (_, ids) = crowd_of(&mut engine, 3, 1, 4);
    run(&mut engine, 2);
    engine
        .world_mut()
        .component_mut::<Attacker>(ids[0])
        .unwrap()
        .target = None;
    run(&mut engine, 1);
    assert_eq!(get(&engine, ids[0]), Attacker::default());
}

/// The attacking count each tick, as seen by a system scheduled before the step.
#[derive(Default)]
struct SeenAttacking(Vec<usize>);

fn observe(world: &mut World, _: &SystemCtx) {
    let attacking = world
        .query_ids::<(&Attacker,)>()
        .filter(|(_, (a,))| a.state == AttackState::Attacking)
        .count();
    if world.resource::<SeenAttacking>().is_none() {
        world.insert_resource(SeenAttacking::default());
    }
    world
        .resource_mut::<SeenAttacking>()
        .unwrap()
        .0
        .push(attacking);
}

#[test]
fn lowering_the_limit_demotes_the_latest_admitted_at_the_step() {
    let mut engine = boot_with(observe);
    let (t, ids) = crowd_of(&mut engine, 8, 1, 8);
    run(&mut engine, 1);
    let mut admitted = in_state(&engine, &ids, AttackState::Attacking);
    for limit in 2..=4 {
        engine
            .world_mut()
            .component_mut::<AttackPlaces>(t)
            .unwrap()
            .limit = limit;
        run(&mut engine, 1);
        let now = in_state(&engine, &ids, AttackState::Attacking);
        let fresh: Vec<EntityId> = now
            .iter()
            .copied()
            .filter(|e| !admitted.contains(e))
            .collect();
        assert_eq!(fresh.len(), 1, "one admission per tick");
        admitted.extend(fresh);
    }
    let sinces: Vec<u64> = admitted.iter().map(|&e| get(&engine, e).since).collect();
    assert!(sinces.windows(2).all(|w| w[0] < w[1]), "{sinces:?}");

    engine
        .world_mut()
        .component_mut::<AttackPlaces>(t)
        .unwrap()
        .limit = 1;
    let held: Vec<Option<u32>> = admitted.iter().map(|&e| get(&engine, e).place).collect();
    run(&mut engine, 1);
    assert_eq!(
        in_state(&engine, &ids, AttackState::Attacking),
        vec![admitted[0]],
        "the earliest admitted keeps attacking"
    );
    for (&e, place) in admitted[1..].iter().zip(&held[1..]) {
        let a = get(&engine, e);
        assert_eq!(a.state, AttackState::Waiting, "{e:?}");
        assert_eq!(a.place, *place, "a demoted attacker keeps its place");
    }
    let seen = &engine.world().resource::<SeenAttacking>().unwrap().0;
    assert_eq!(
        seen[seen.len() - 1],
        4,
        "a system before the step sees the old states"
    );
}

#[test]
fn two_targets_resolve_independently_and_a_despawned_target_idles_its_attackers() {
    let mut engine = boot();
    let world = engine.world_mut();
    let a = target(world, [0.0; 3], places(2, 1.5, 4));
    let b = target(world, [40.0, 0.0, 0.0], places(1, 1.5, 3));
    let mut on_a = Vec::new();
    let mut on_b = Vec::new();
    for i in 0..10 {
        on_a.push(orbiter(world, [0.0; 3], 5.0, i, a));
        on_b.push(orbiter(world, [40.0, 0.0, 0.0], 5.0, i, b));
    }
    run(&mut engine, 5);
    assert_counts(&engine, &on_a, [2, 2, 6]);
    assert_counts(&engine, &on_b, [1, 2, 7]);
    let before: Vec<Attacker> = on_a.iter().map(|&e| get(&engine, e)).collect();

    engine.world_mut().despawn(b).unwrap();
    run(&mut engine, 1);
    for &e in &on_b {
        assert_eq!(
            get(&engine, e),
            Attacker {
                target: Some(b),
                ..Attacker::default()
            }
        );
    }
    let after: Vec<Attacker> = on_a.iter().map(|&e| get(&engine, e)).collect();
    assert_eq!(after, before, "target a is untouched");
}

/// Remembers the target an attacker cleared, to re-set it the next tick.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
struct Patience {
    #[schemars(with = "Option<ludion_ecs::EntityRefSchema>")]
    target: Option<EntityId>,
}

/// Clears the target of an attacker that has attacked 3 ticks, and re-sets it the tick after.
fn rotate(world: &mut World, ctx: &SystemCtx) {
    let now = ctx.game_time.ticks();
    let mut ids: Vec<EntityId> = world
        .query_ids::<(&Patience,)>()
        .map(|(id, _)| id)
        .collect();
    ids.sort();
    for id in ids {
        let attacker = world.component::<Attacker>(id).unwrap().clone();
        let stored = world.component::<Patience>(id).unwrap().target;
        let a = world.component_mut::<Attacker>(id).unwrap();
        if attacker.target.is_none() {
            a.target = stored;
        } else if attacker.state == AttackState::Attacking && now - attacker.since >= 3 {
            a.target = None;
        }
    }
}

#[test]
fn every_attacker_gets_a_turn_in_since_then_id_order() {
    let mut engine = boot_with(rotate);
    let world = engine.world_mut();
    let t = target(world, [0.0; 3], places(2, 1.5, 4));
    let ids: Vec<EntityId> = (0..20)
        .map(|i| {
            let e = orbiter(world, [0.0; 3], 4.0, i, t);
            world.insert(e, Patience { target: Some(t) }).unwrap();
            e
        })
        .collect();
    let mut first: Vec<EntityId> = Vec::new();
    for _ in 0..60 {
        run(&mut engine, 1);
        for e in in_state(&engine, &ids, AttackState::Attacking) {
            assert!(in_state(&engine, &ids, AttackState::Attacking).len() <= 2);
            if !first.contains(&e) {
                first.push(e);
            }
        }
    }
    assert_eq!(first.len(), ids.len(), "every attacker attacked");
    let mut sorted = first.clone();
    sorted.sort();
    assert_eq!(first, sorted, "first admissions follow (since, id)");
}

#[test]
fn places_follow_the_bearing_and_ties_go_to_the_lower_id() {
    let mut engine = boot();
    let world = engine.world_mut();
    let t = target(world, [0.0; 3], places(0, 1.0, 4));
    let minus_z = attacker(world, [0.0, 0.0, -5.0], t);
    let minus_x = attacker(world, [-5.0, 0.0, 0.0], t);
    let plus_z = attacker(world, [0.0, 0.0, 5.0], t);
    let plus_x = attacker(world, [5.0, 0.0, 0.0], t);
    run(&mut engine, 1);
    for (e, place) in [(plus_x, 0), (plus_z, 1), (minus_x, 2), (minus_z, 3)] {
        assert_eq!(get(&engine, e).place, Some(place), "{e:?}");
        assert_eq!(get(&engine, e).state, AttackState::Waiting);
    }

    let mut engine = boot();
    let world = engine.world_mut();
    let t = target(world, [0.0; 3], places(0, 1.0, 4));
    let low = attacker(world, [5.0, 0.0, 1.0], t);
    let high = attacker(world, [3.0, 0.0, 0.2], t);
    run(&mut engine, 1);
    assert_eq!(
        get(&engine, low).place,
        Some(0),
        "the lower id wins the tie"
    );
    assert_eq!(get(&engine, high).place, Some(1), "the next-nearest place");

    let mut engine = boot();
    let world = engine.world_mut();
    let t = target(world, [0.0; 3], places(0, 1.0, 4));
    let on = attacker(world, [0.0; 3], t);
    run(&mut engine, 1);
    assert_eq!(
        get(&engine, on).place,
        Some(0),
        "on the target: the lowest place"
    );
}

#[test]
fn a_held_place_stays_put_while_its_holder_walks_around_the_ring() {
    let mut engine = boot();
    let (_, ids) = crowd_of(&mut engine, 4, 2, 4);
    for (i, &e) in ids.iter().enumerate() {
        engine.world_mut().component_mut::<Orbit>(e).unwrap().speed = 0.4 + i as f32 * 0.1;
    }
    run(&mut engine, 1);
    let held: Vec<Option<u32>> = ids.iter().map(|&e| get(&engine, e).place).collect();
    assert!(held.iter().all(Option::is_some));
    for _ in 0..40 {
        run(&mut engine, 1);
        let now: Vec<Option<u32>> = ids.iter().map(|&e| get(&engine, e).place).collect();
        assert_eq!(now, held, "no reshuffle");
    }
}

fn refused_scene(ring: &str, pointer: &str) {
    let mut engine = game_with(true, none).build().expect("boots");
    let scene = format!(
        "format: 1\nentities:\n  - name: target\n    components:\n      AttackPlaces:\n        ring:\n          {ring}\n"
    );
    let errors = engine
        .load_inline_scene(&scene)
        .expect_err("a bad ring is refused");
    let path = format!("/entities/0/components/AttackPlaces/ring/{pointer}");
    assert!(
        errors
            .iter()
            .any(|d| d.code == code::ATTACK_PLACES_INVALID && d.path.as_deref() == Some(&path)),
        "{errors:?}"
    );
}

#[test]
fn a_scene_with_ring_radius_0_is_refused_with_l4129() {
    refused_scene("radius: 0", "radius");
}

#[test]
fn a_scene_with_ring_count_0_is_refused_with_l4129() {
    refused_scene("count: 0", "count");
}

#[test]
fn an_attacker_naming_a_plain_entity_stays_idle_and_reports_l4130_once() {
    let mut engine = boot();
    let world = engine.world_mut();
    let plain = world.spawn();
    world.insert(plain, at([0.0; 3])).unwrap();
    let e = attacker(world, [3.0, 0.0, 0.0], plain);
    let f = attacker(world, [-3.0, 0.0, 0.0], plain);
    run(&mut engine, 5);
    for e in [e, f] {
        assert_eq!(
            get(&engine, e),
            Attacker {
                target: Some(plain),
                ..Attacker::default()
            }
        );
    }
    assert_eq!(reported(&engine, code::ATTACK_TARGET_MISSING_PLACES), 1);
}

/// Changes limits and despawns an attacker at fixed ticks.
fn script(world: &mut World, ctx: &SystemCtx) {
    let tick = ctx.game_time.ticks();
    let mut targets: Vec<EntityId> = world
        .query_ids::<(&AttackPlaces,)>()
        .map(|(id, _)| id)
        .collect();
    targets.sort();
    let mut set_limit = |i: usize, limit: u32| {
        if let Some(&t) = targets.get(i) {
            world.component_mut::<AttackPlaces>(t).unwrap().limit = limit;
        }
    };
    match tick {
        12 => set_limit(0, 5),
        24 => set_limit(1, 0),
        36 => set_limit(0, 2),
        44 => set_limit(1, 3),
        _ => {}
    }
    if tick == 20 || tick == 40 {
        let mut attacking: Vec<EntityId> = world
            .query_ids::<(&Attacker,)>()
            .filter(|(_, (a,))| a.state == AttackState::Attacking)
            .map(|(id, _)| id)
            .collect();
        attacking.sort();
        if let Some(&e) = attacking.first() {
            world.despawn(e).unwrap();
        }
    }
}

fn mixed_crowd(world: &mut World, with_attack: bool) {
    let a = world.spawn();
    world.insert(a, at([0.0; 3])).unwrap();
    let b = world.spawn();
    world.insert(b, at([20.0, 0.0, 0.0])).unwrap();
    world
        .insert(
            b,
            Orbit {
                centre: [20.0, 0.0, 0.0],
                radius: 3.0,
                phase: 0.0,
                speed: 0.1,
            },
        )
        .unwrap();
    if with_attack {
        world.insert(a, places(3, 1.5, 8)).unwrap();
        world.insert(b, places(2, 2.0, 6)).unwrap();
    }
    for i in 0..48 {
        let (centre, t) = if i % 2 == 0 {
            ([0.0; 3], a)
        } else {
            ([20.0, 0.0, 0.0], b)
        };
        let e = world.spawn();
        world.insert(e, at(centre)).unwrap();
        world
            .insert(
                e,
                Orbit {
                    centre,
                    radius: 4.0 + (i % 5) as f32,
                    phase: i as f32 * 0.41,
                    speed: 0.03 * (1 + i % 4) as f32,
                },
            )
            .unwrap();
        if with_attack {
            world
                .insert(
                    e,
                    Attacker {
                        target: Some(t),
                        ..Attacker::default()
                    },
                )
                .unwrap();
        }
    }
}

type Row = Vec<(EntityId, AttackState, Option<u32>)>;

fn traces(engine: &mut Engine, ticks: usize) -> (Vec<u64>, Vec<Row>) {
    let mut hashes = Vec::new();
    let mut rows = Vec::new();
    for _ in 0..ticks {
        engine.advance_live();
        hashes.push(engine.world_hash().unwrap().as_u64());
        let mut row: Row = engine
            .world_mut()
            .query_ids::<(&Attacker,)>()
            .map(|(id, (a,))| (id, a.state, a.place))
            .collect();
        row.sort_by_key(|r| r.0);
        rows.push(row);
    }
    (hashes, rows)
}

fn scripted() -> Engine {
    let mut engine = boot_with(script);
    mixed_crowd(engine.world_mut(), true);
    engine
}

#[test]
fn traces_are_identical_at_1_and_8_threads() {
    let runs: Vec<(Vec<u64>, Vec<Row>)> = [1, 8]
        .into_iter()
        .map(|n| ludion_core::par::with_threads(n, || traces(&mut scripted(), 60)))
        .collect();
    assert_eq!(runs[0].0, runs[1].0, "hashes, 1 vs 8 threads");
    assert_eq!(runs[0].1, runs[1].1, "states, 1 vs 8 threads");
    assert!(runs[0].1.windows(2).any(|w| w[0] != w[1]));
}

#[test]
fn snapshot_restore_mid_run_continues_bit_identically() {
    let mut original = scripted();
    traces(&mut original, 30);
    let snapshot = match original.execute(Command::EngineSnapshot).unwrap().body {
        ResponseBody::Snapshot { snapshot } => snapshot,
        other => panic!("expected a snapshot, got {other:?}"),
    };
    let reference = traces(&mut original, 30);

    let mut restored = game_with(true, script).build().expect("boots");
    match restored
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .unwrap()
        .body
    {
        ResponseBody::Restored { .. } => {}
        other => panic!("expected a restore, got {other:?}"),
    }
    assert_eq!(traces(&mut restored, 30), reference);
}

#[test]
fn a_world_without_attack_places_hashes_the_same_with_and_without_the_step() {
    let runs: Vec<Vec<u64>> = [true, false]
        .into_iter()
        .map(|step| {
            let mut engine = game_with(step, none).build().expect("boots");
            engine
                .load_inline_scene("format: 1\nentities: []\n")
                .unwrap();
            mixed_crowd(engine.world_mut(), false);
            traces(&mut engine, 40).0
        })
        .collect();
    assert_eq!(runs[0], runs[1]);
}

fn set_target(engine: &mut Engine, e: EntityId, t: Option<EntityId>) {
    engine
        .world_mut()
        .component_mut::<Attacker>(e)
        .unwrap()
        .target = t;
}

#[test]
fn an_earlier_wait_beats_a_lower_id() {
    let mut engine = boot();
    let world = engine.world_mut();
    let t = target(world, [0.0; 3], places(1, 1.0, 1));
    let h = attacker(world, [3.0, 0.0, 0.0], t);
    let lo = attacker(world, [3.0, 0.0, 0.0], t);
    let hi = attacker(world, [3.0, 0.0, 0.0], t);
    assert!(lo < hi);
    set_target(&mut engine, lo, None);
    set_target(&mut engine, hi, None);
    run(&mut engine, 1);
    assert_eq!(get(&engine, h).state, AttackState::Attacking);

    set_target(&mut engine, hi, Some(t));
    run(&mut engine, 2);
    set_target(&mut engine, lo, Some(t));
    run(&mut engine, 2);
    let (a_lo, a_hi) = (get(&engine, lo), get(&engine, hi));
    assert_eq!(a_lo.state, AttackState::Refused);
    assert_eq!(a_hi.state, AttackState::Refused);
    assert!(a_hi.since < a_lo.since, "{a_hi:?} {a_lo:?}");

    engine.world_mut().despawn(h).unwrap();
    run(&mut engine, 1);
    let a_hi = get(&engine, hi);
    assert_eq!(a_hi.state, AttackState::Attacking);
    assert_eq!(a_hi.place, Some(0));
    assert_eq!(get(&engine, lo).state, AttackState::Refused);
}

/// The world point at `radius` on the bearing of place `i` of an `n`-place ring around the origin.
fn on_place(i: u32, n: u32, radius: f32) -> [f32; 3] {
    let theta = core::f32::consts::TAU * i as f32 / n as f32;
    [radius * cos(theta), 0.0, radius * sin(theta)]
}

fn set_count(engine: &mut Engine, t: EntityId, count: u32) {
    engine
        .world_mut()
        .component_mut::<AttackPlaces>(t)
        .unwrap()
        .ring
        .count = count;
}

#[test]
fn shrinking_the_ring_refuses_the_holders_of_dropped_places() {
    let mut engine = boot();
    let world = engine.world_mut();
    let t = target(world, [0.0; 3], places(2, 1.5, 8));
    let ids: Vec<EntityId> = (4..8)
        .chain(0..4)
        .map(|i| attacker(world, on_place(i, 8, 5.0), t))
        .collect();
    run(&mut engine, 2);
    for (k, &e) in ids.iter().enumerate() {
        assert_eq!(get(&engine, e).place, Some(((k + 4) % 8) as u32), "{e:?}");
    }
    assert_eq!(
        in_state(&engine, &ids, AttackState::Attacking),
        ids[..2].to_vec(),
        "the earliest admitted sit on dropped places"
    );
    let kept: Vec<Option<u32>> = ids[4..].iter().map(|&e| get(&engine, e).place).collect();

    set_count(&mut engine, t, 4);
    run(&mut engine, 1);
    for &e in &ids[..4] {
        let a = get(&engine, e);
        assert_eq!(a.state, AttackState::Refused, "{e:?}");
        assert_eq!(a.point, None);
    }
    let now: Vec<Option<u32>> = ids[4..].iter().map(|&e| get(&engine, e).place).collect();
    assert_eq!(now, kept, "the remaining holders keep their places");
    assert_eq!(
        in_state(&engine, &ids, AttackState::Attacking),
        ids[4..6].to_vec(),
        "promoted in (since, id) order"
    );
    assert_counts(&engine, &ids, [2, 2, 4]);
}

#[test]
fn a_ring_of_0_places_refuses_everyone_and_restoring_it_reseats() {
    let mut engine = boot();
    let (t, ids) = crowd_of(&mut engine, 12, 2, 8);
    run(&mut engine, 3);
    assert_counts(&engine, &ids, [2, 6, 4]);
    set_count(&mut engine, t, 0);
    run(&mut engine, 1);
    assert_counts(&engine, &ids, [0, 0, 12]);
    set_count(&mut engine, t, 8);
    run(&mut engine, 1);
    assert_counts(&engine, &ids, [2, 6, 4]);
}

#[test]
fn a_target_without_a_pose_idles_its_attackers_and_reports_l4131_once() {
    let mut engine = boot();
    let (t, ids) = crowd_of(&mut engine, 6, 2, 4);
    run(&mut engine, 3);
    let before = ids.iter().map(|&e| get(&engine, e).since).max().unwrap();
    let pose = engine.world_mut().remove::<Transform>(t).unwrap().unwrap();
    run(&mut engine, 4);
    for &e in &ids {
        assert_eq!(
            get(&engine, e),
            Attacker {
                target: Some(t),
                ..Attacker::default()
            }
        );
    }
    assert_eq!(reported(&engine, code::ATTACK_TARGET_NO_POSE), 1);

    engine.world_mut().insert(t, pose).unwrap();
    run(&mut engine, 1);
    assert_counts(&engine, &ids, [2, 2, 2]);
    for &e in &ids {
        assert!(get(&engine, e).since > before, "{e:?} requeued afresh");
    }
}
