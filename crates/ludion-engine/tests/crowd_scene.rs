//! The 2,000-soldier crowd scene (`crowd_driver.rs`) on the check config: its shape, that both motor
//! modes walk, plan reachable routes, skin every soldier and keep soldiers apart, and that a run is
//! repeatable across runs, thread counts and a mid-run snapshot restore. With the fight on: the
//! fighters meet, swing and hit in front of the camera while everyone else keeps marching.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use ludion_core::par;
use ludion_engine::extract_observer::{ExtractObserver, ExtractPhase, SkinCounts};
use ludion_engine::{Engine, NavConfig, NavRoute, NavRouteStatus, Transform};
use ludion_physics::CharacterMotor;
use ludion_protocol::command::EngineRestoreParams;
use ludion_protocol::{Command, ResponseBody};
use serde_json::Value;

use ludion_core::ids::EntityId;
use ludion_core::math::glam::Vec4;
use ludion_ecs::World;

use crate::crowd_driver::{
    CrowdConfig, CrowdFighter, FIGHTERS, MAP, Motors, REACH, SOLDIERS, UNIT_SIZE, UNITS_PER_SIDE,
    build, slots, soldiers,
};

const WALK_TICKS: usize = 60;
/// Ticks of the repeatability traces; the snapshot is taken at [`SNAPSHOT_AT`].
const TRACE_TICKS: usize = 90;
const SNAPSHOT_AT: usize = 60;
/// Soldiers that must have moved, or hold a live route, after [`WALK_TICKS`].
const MOST: usize = 1900;
/// The closest two soldiers' centres may come.
const MIN_GAP: f32 = 0.2;

fn step(engine: &mut Engine, ticks: usize) {
    for _ in 0..ticks {
        engine.advance_live();
    }
}

fn positions(engine: &mut Engine) -> Vec<[f32; 3]> {
    let world = engine.world_mut();
    soldiers(world)
        .into_iter()
        .map(|id| {
            world
                .get::<Transform>(id)
                .ok()
                .flatten()
                .expect("every soldier has a Transform")
                .translation
        })
        .collect()
}

fn distance_xz(a: [f32; 3], b: [f32; 3]) -> f32 {
    let (dx, dz) = (a[0] - b[0], a[2] - b[2]);
    ludion_core::math::sqrt(dx * dx + dz * dz)
}

#[test]
fn the_crowd_holds_its_shape() {
    for (motors, expected) in [(Motors::All, SOLDIERS), (Motors::Fighters, FIGHTERS)] {
        let mut engine = build(CrowdConfig::check(motors));
        let world = engine.world_mut();
        assert_eq!(soldiers(world).len(), SOLDIERS);
        assert_eq!(
            world.query_ids::<(&CharacterMotor,)>().count(),
            expected,
            "{motors:?}"
        );
    }

    let mut units: BTreeMap<(usize, usize), usize> = BTreeMap::new();
    for slot in slots() {
        *units.entry((slot.side, slot.unit)).or_default() += 1;
    }
    assert_eq!(units.len(), 2 * UNITS_PER_SIDE);
    assert!(units.values().all(|&n| n == UNIT_SIZE), "{units:?}");
    assert_eq!(slots().iter().filter(|s| s.fighter).count(), FIGHTERS);

    let (bench, defaults) = (CrowdConfig::bench(Motors::All), NavConfig::default());
    assert_eq!(
        bench.cell_size, defaults.cell_size,
        "the bench keeps the default cell"
    );
    assert_eq!(bench.path_requests, defaults.max_path_requests_per_tick);
}

fn walks(motors: Motors) {
    let mut engine = build(CrowdConfig::check(motors));
    let before = positions(&mut engine);
    step(&mut engine, WALK_TICKS);
    let after = positions(&mut engine);
    let moved = before
        .iter()
        .zip(&after)
        .filter(|(a, b)| distance_xz(**a, **b) > 1.0)
        .count();
    assert!(
        moved >= MOST,
        "{motors:?}: {moved} of {SOLDIERS} soldiers moved more than 1 m in {WALK_TICKS} ticks"
    );
    let half = MAP / 2.0;
    for (n, p) in after.iter().enumerate() {
        assert!(
            p.iter().all(|c| c.is_finite()),
            "{motors:?}: soldier {n} at {p:?}"
        );
        assert!(
            p[0].abs() <= half && p[2].abs() <= half,
            "{motors:?}: soldier {n} left the map at {p:?}"
        );
    }
}

#[test]
fn every_soldier_walks_with_motors() {
    walks(Motors::All);
}

#[test]
fn every_soldier_walks_with_fighter_motors_only() {
    walks(Motors::Fighters);
}

#[test]
fn every_soldier_routes_to_its_goal() {
    let mut engine = build(CrowdConfig::check(Motors::All));
    step(&mut engine, WALK_TICKS);
    let world = engine.world_mut();
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for id in soldiers(world) {
        let status = world
            .get::<NavRoute>(id)
            .ok()
            .flatten()
            .map(|route| route.status);
        *counts.entry(format!("{status:?}")).or_default() += 1;
        assert_ne!(
            status,
            Some(NavRouteStatus::Unreachable),
            "soldier {id:?} has no route"
        );
    }
    let live = counts.get("Some(Following)").copied().unwrap_or(0)
        + counts.get("Some(Arrived)").copied().unwrap_or(0);
    assert!(
        live >= MOST,
        "route statuses after {WALK_TICKS} ticks: {counts:?}"
    );
}

#[derive(Clone, Default)]
struct Recorder(Arc<Mutex<SkinCounts>>);

impl ExtractObserver for Recorder {
    fn begin(&mut self, _: ExtractPhase) {}
    fn end(&mut self, _: ExtractPhase) {}
    fn skin(&mut self, counts: SkinCounts) {
        *self.0.lock().unwrap() = counts;
    }
}

/// The extract poses every soldier's skin, on the CPU: no GPU device is created.
#[test]
fn every_soldier_is_skinned() {
    let mut engine = build(CrowdConfig::check(Motors::All));
    let recorder = Recorder::default();
    engine.set_extract_observer(Some(Box::new(recorder.clone())));
    step(&mut engine, 2);
    engine.extract_present_scene().expect("extracts");
    let counts = *recorder.0.lock().unwrap();
    assert_eq!(counts.instances, SOLDIERS as u32);
}

/// Pairs of soldiers closer than `limit`, found through a grid of `limit`-sized cells, and the
/// smallest distance among all neighbouring-cell pairs.
fn close_pairs(points: &[[f32; 3]], limit: f32) -> (Vec<(usize, usize)>, f32) {
    let cell = |p: [f32; 3]| ((p[0] / limit).floor() as i32, (p[2] / limit).floor() as i32);
    let mut grid: BTreeMap<(i32, i32), Vec<usize>> = BTreeMap::new();
    for (n, p) in points.iter().enumerate() {
        grid.entry(cell(*p)).or_default().push(n);
    }
    let mut pairs = Vec::new();
    let mut smallest = f32::INFINITY;
    for (n, p) in points.iter().enumerate() {
        let (cx, cz) = cell(*p);
        for dx in -1..=1 {
            for dz in -1..=1 {
                for &m in grid.get(&(cx + dx, cz + dz)).into_iter().flatten() {
                    if m <= n {
                        continue;
                    }
                    let d = distance_xz(*p, points[m]);
                    smallest = smallest.min(d);
                    if d < limit {
                        pairs.push((n, m));
                    }
                }
            }
        }
    }
    (pairs, smallest)
}

#[test]
fn no_two_soldiers_overlap() {
    let mut engine = build(CrowdConfig::check(Motors::All));
    step(&mut engine, WALK_TICKS);
    let (pairs, smallest) = close_pairs(&positions(&mut engine), MIN_GAP);
    assert!(
        pairs.is_empty(),
        "{} pairs of soldiers closer than {MIN_GAP} m after {WALK_TICKS} ticks; the smallest gap is \
         {smallest} m (first pairs, by soldier index: {:?})",
        pairs.len(),
        &pairs[..pairs.len().min(8)]
    );
}

/// Advances `n` live ticks, one `<tick:04> <hash:016x>` line per tick.
fn trace(engine: &mut Engine, n: usize) -> Vec<String> {
    (0..n)
        .map(|tick| {
            engine.advance_live();
            format!("{tick:04} {:016x}", engine.world_hash().unwrap().as_u64())
        })
        .collect()
}

fn fresh_trace() -> Vec<String> {
    trace(&mut build(CrowdConfig::check(Motors::All)), TRACE_TICKS)
}

#[test]
fn two_runs_of_the_crowd_are_identical() {
    assert_eq!(fresh_trace(), fresh_trace());
}

#[test]
fn crowd_hashes_are_thread_count_invariant() {
    // The `par::with_threads` override is thread-local: install it inside each spawned thread.
    #[allow(clippy::disallowed_methods)]
    let [one, two, eight] = std::thread::scope(|scope| {
        [1usize, 2, 8]
            .map(|n| scope.spawn(move || par::with_threads(n, fresh_trace)))
            .map(|handle| {
                handle
                    .join()
                    .unwrap_or_else(|payload| std::panic::resume_unwind(payload))
            })
    });
    assert_eq!(one, two, "the 1-thread and 2-thread crowd traces diverge");
    assert_eq!(one, eight, "the 1-thread and 8-thread crowd traces diverge");
}

/// 2,000 skinned soldiers go through the mesh build; the extracted scene is the same at any
/// thread count, bone offsets and instance order included.
#[test]
fn crowd_extract_is_thread_count_invariant() {
    let mut engine = build(CrowdConfig::check(Motors::All));
    step(&mut engine, 3);
    let [one, two, eight] = [1, 2, 8]
        .map(|n| par::with_threads(n, || engine.extract_present_scene().expect("extracts")));
    assert!(one.0.meshes.len() >= SOLDIERS);
    assert!(
        one == two,
        "the 1-thread and 2-thread crowd extracts diverge"
    );
    assert!(
        one == eight,
        "the 1-thread and 8-thread crowd extracts diverge"
    );
}

fn snapshot_of(engine: &mut Engine) -> Value {
    match engine.execute(Command::EngineSnapshot).unwrap().body {
        ResponseBody::Snapshot { snapshot } => snapshot,
        other => panic!("expected a snapshot, got {other:?}"),
    }
}

fn restore(engine: &mut Engine, snapshot: Value) {
    match engine
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .unwrap()
        .body
    {
        ResponseBody::Restored { .. } => {}
        other => panic!("expected a restore, got {other:?}"),
    }
}

/// A snapshot at [`SNAPSHOT_AT`], restored into a freshly built engine, matches the uninterrupted
/// run at the boundary and for every tick after it.
#[test]
fn a_restored_crowd_continues_the_same_trace() {
    let config = CrowdConfig::check(Motors::All);
    let reference = trace(&mut build(config), TRACE_TICKS);

    let mut warm = build(config);
    let first = trace(&mut warm, SNAPSHOT_AT);
    assert_eq!(first, reference[..SNAPSHOT_AT]);
    let document = snapshot_of(&mut warm);

    let mut resumed = build(config);
    restore(&mut resumed, document);
    assert_eq!(
        format!(
            "{:04} {:016x}",
            SNAPSHOT_AT - 1,
            resumed.world_hash().unwrap().as_u64()
        ),
        reference[SNAPSHOT_AT - 1],
        "the restore boundary"
    );
    let rest = trace(&mut resumed, TRACE_TICKS - SNAPSHOT_AT);
    for (offset, (actual, expected)) in rest.iter().zip(&reference[SNAPSHOT_AT..]).enumerate() {
        let tick = SNAPSHOT_AT + offset;
        let expected_hash = expected.split_whitespace().nth(1).unwrap();
        let actual_hash = actual.split_whitespace().nth(1).unwrap();
        assert_eq!(
            actual_hash, expected_hash,
            "the resumed trace diverges at tick {tick}"
        );
    }
}

/// Ticks before the fight checks: every fighter has walked into its lane.
pub const FIGHT_AT: usize = 700;
/// Ticks the fight checks watch: two swing cycles.
pub const FIGHT_WATCH: usize = 96;
/// Fighters that must be fighting, swinging, hit and in view.
pub const MOST_FIGHTERS: usize = 450;
/// The most soldiers of any kind the fight camera may see.
pub const MOST_IN_VIEW: usize = 650;
/// A marching soldier that walks [`MARCH_MIN`] or less while the fighters are watched has stalled.
pub const MARCH_MIN: f32 = 0.5;
/// How far most marching soldiers must walk while the fighters are watched.
const MARCH_FAR: f32 = 3.0;
const MOST_MARCHERS: usize = 1350;
/// The chest height projected for the in-view counts.
const CHEST: f32 = 0.8;
const FIGHT_TRACE_TICKS: usize = FIGHT_AT + 60;
const FIGHT_RESUME_TICKS: usize = 30;

/// Every fighter (`CrowdFighter`), in id order.
pub fn fighters(world: &mut World) -> Vec<EntityId> {
    let mut ids: Vec<EntityId> = world
        .query_ids::<(&CrowdFighter,)>()
        .map(|(id, _)| id)
        .collect();
    ids.sort();
    ids
}

fn fighter(world: &World, id: EntityId) -> CrowdFighter {
    world
        .get::<CrowdFighter>(id)
        .ok()
        .flatten()
        .cloned()
        .expect("a fighter")
}

/// Fighters whose `crowd_fight` holds a target.
pub fn fighters_with_target(world: &mut World) -> usize {
    fighters(world)
        .into_iter()
        .filter(|&id| fighter(world, id).target.is_some())
        .count()
}

/// Fighters with an enemy fighter within [`REACH`], from positions alone.
fn fighters_near_enemy(world: &mut World) -> usize {
    let ids = fighters(world);
    let at: Vec<([f32; 3], u8)> = ids
        .iter()
        .map(|&id| {
            let t = world
                .get::<Transform>(id)
                .ok()
                .flatten()
                .expect("a Transform");
            (t.translation, fighter(world, id).side)
        })
        .collect();
    at.iter()
        .filter(|(p, side)| {
            at.iter()
                .any(|(q, other)| other != side && distance_xz(*p, *q) <= REACH)
        })
        .count()
}

/// How many fighters, and how many soldiers of any kind, have their chest inside the frame of the
/// extracted camera.
pub fn in_view(engine: &mut Engine) -> (usize, usize) {
    let (scene, _) = engine.extract_present_scene().expect("extracts");
    let clip = scene.camera.projection * scene.camera.view;
    let world = engine.world_mut();
    let fighting = fighters(world);
    let (mut fighters_in, mut all_in) = (0, 0);
    for id in soldiers(world) {
        let p = world
            .get::<Transform>(id)
            .ok()
            .flatten()
            .expect("a Transform")
            .translation;
        let c = clip * Vec4::new(p[0], p[1] + CHEST, p[2], 1.0);
        let inside = c.w > 0.0 && c.x.abs() <= c.w && c.y.abs() <= c.w;
        if inside {
            all_in += 1;
            if fighting.binary_search(&id).is_ok() {
                fighters_in += 1;
            }
        }
    }
    (fighters_in, all_in)
}

/// One shared run of the fight: walk in for [`FIGHT_AT`] ticks, then watch [`FIGHT_WATCH`] more.
#[test]
fn the_fighters_fight_in_view_while_the_rest_march() {
    let mut engine = build(CrowdConfig::check(Motors::All).fighting());
    step(&mut engine, FIGHT_AT);

    let world = engine.world_mut();
    let ids = fighters(world);
    assert_eq!(ids.len(), FIGHTERS);
    let near = fighters_near_enemy(world);
    assert!(
        near >= MOST_FIGHTERS,
        "{near} of {FIGHTERS} fighters have an enemy within {REACH} m after {FIGHT_AT} ticks"
    );
    let (fighters_in, all_in) = in_view(&mut engine);
    assert!(
        fighters_in >= MOST_FIGHTERS,
        "{fighters_in} of {FIGHTERS} fighters are in view after {FIGHT_AT} ticks"
    );
    assert!(
        all_in <= MOST_IN_VIEW,
        "{all_in} soldiers are in view after {FIGHT_AT} ticks (at most {MOST_IN_VIEW})"
    );

    let world = engine.world_mut();
    let before: Vec<CrowdFighter> = ids.iter().map(|&id| fighter(world, id)).collect();
    let marchers: Vec<EntityId> = soldiers(world)
        .into_iter()
        .filter(|id| ids.binary_search(id).is_err())
        .collect();
    let mut last = positions(&mut engine);
    let mut walked = vec![0.0f32; SOLDIERS];
    for tick in 0..FIGHT_WATCH {
        engine.advance_live();
        let now = positions(&mut engine);
        for (n, (a, b)) in last.iter().zip(&now).enumerate() {
            walked[n] += distance_xz(*a, *b);
        }
        last = now;
        let world = engine.world_mut();
        for id in soldiers(world) {
            let status = world.get::<NavRoute>(id).ok().flatten().map(|r| r.status);
            assert_ne!(
                status,
                Some(NavRouteStatus::Unreachable),
                "soldier {id:?} has no route at tick {}",
                FIGHT_AT + tick
            );
        }
    }

    let world = engine.world_mut();
    let after: Vec<CrowdFighter> = ids.iter().map(|&id| fighter(world, id)).collect();
    let swung = before
        .iter()
        .zip(&after)
        .filter(|(b, a)| a.swings > b.swings)
        .count();
    let landed = before
        .iter()
        .zip(&after)
        .filter(|(b, a)| a.hits_landed > b.hits_landed)
        .count();
    let hit = before
        .iter()
        .zip(&after)
        .filter(|(b, a)| a.hits_taken > b.hits_taken)
        .count();
    eprintln!("{hit} of {FIGHTERS} fighters were hit in {FIGHT_WATCH} ticks");
    assert!(
        swung >= MOST_FIGHTERS,
        "{swung} of {FIGHTERS} fighters swung in {FIGHT_WATCH} ticks"
    );
    assert!(
        landed >= MOST_FIGHTERS,
        "{landed} of {FIGHTERS} fighters landed a hit in {FIGHT_WATCH} ticks"
    );
    let gained = |f: fn(&CrowdFighter) -> u32| -> u32 {
        before.iter().zip(&after).map(|(b, a)| f(a) - f(b)).sum()
    };
    assert_eq!(
        gained(|f| f.hits_taken),
        gained(|f| f.hits_landed),
        "hits taken and hits landed disagree"
    );
    for side in 0..2 {
        let side_landed: u32 = before
            .iter()
            .zip(&after)
            .filter(|(_, a)| a.side == side)
            .map(|(b, a)| a.hits_landed - b.hits_landed)
            .sum();
        assert!(
            side_landed > 0,
            "side {side} landed no hit in {FIGHT_WATCH} ticks"
        );
    }

    let all = soldiers(world);
    let march: Vec<(EntityId, f32)> = marchers
        .iter()
        .map(|id| (*id, walked[all.binary_search(id).expect("a soldier")]))
        .collect();
    let far = march.iter().filter(|(_, d)| *d > MARCH_FAR).count();
    assert!(
        far >= MOST_MARCHERS,
        "{far} of {} marching soldiers walked more than {MARCH_FAR} m in {FIGHT_WATCH} ticks",
        march.len()
    );
    let idle: Vec<(EntityId, f32)> = march.into_iter().filter(|(_, d)| *d <= MARCH_MIN).collect();
    eprintln!(
        "{} of {} marching soldiers stalled ({MARCH_MIN} m or less in {FIGHT_WATCH} ticks)",
        idle.len(),
        marchers.len()
    );
    assert!(
        idle.is_empty(),
        "{} of {} marching soldiers walked {MARCH_MIN} m or less in {FIGHT_WATCH} ticks; a \
         marcher steered at full speed never stops (first: {:?})",
        idle.len(),
        marchers.len(),
        &idle[..idle.len().min(8)]
    );

    let (pairs, smallest) = close_pairs(&positions(&mut engine), MIN_GAP);
    assert!(
        pairs.is_empty(),
        "{} pairs of soldiers closer than {MIN_GAP} m while fighting; the smallest gap is {smallest} m \
         (first pairs, by soldier index: {:?})",
        pairs.len(),
        &pairs[..pairs.len().min(8)]
    );
}

/// The fight's trace matches at 1 and 8 threads for [`FIGHT_TRACE_TICKS`], and a snapshot at
/// [`FIGHT_AT`] restored into a fresh engine continues it for [`FIGHT_RESUME_TICKS`].
#[test]
fn the_fight_is_repeatable_across_threads_and_a_restore() {
    let config = CrowdConfig::check(Motors::All).fighting();
    // The `par::with_threads` override is thread-local: install it inside each spawned thread.
    #[allow(clippy::disallowed_methods)]
    let (one, eight, document) = std::thread::scope(|scope| {
        let one = scope.spawn(move || {
            par::with_threads(1, || hashes(trace(&mut build(config), FIGHT_TRACE_TICKS)))
        });
        let eight = scope.spawn(move || {
            par::with_threads(8, || {
                let mut engine = build(config);
                let mut lines = trace(&mut engine, FIGHT_AT);
                let document = snapshot_of(&mut engine);
                lines.extend(trace(&mut engine, FIGHT_TRACE_TICKS - FIGHT_AT));
                (hashes(lines), document)
            })
        });
        let one = one
            .join()
            .unwrap_or_else(|payload| std::panic::resume_unwind(payload));
        let (eight, document) = eight
            .join()
            .unwrap_or_else(|payload| std::panic::resume_unwind(payload));
        (one, eight, document)
    });
    if let Some(tick) = one.iter().zip(&eight).position(|(a, b)| a != b) {
        panic!("the 1-thread and 8-thread fight traces diverge at tick {tick}");
    }
    assert_eq!(one.len(), eight.len());

    let mut resumed = build(config);
    restore(&mut resumed, document);
    let rest = hashes(trace(&mut resumed, FIGHT_RESUME_TICKS));
    for (offset, (actual, expected)) in rest.iter().zip(&one[FIGHT_AT..]).enumerate() {
        assert_eq!(
            actual,
            expected,
            "the resumed fight diverges at tick {}",
            FIGHT_AT + offset
        );
    }
}

/// The hash column of a [`trace`].
fn hashes(lines: Vec<String>) -> Vec<String> {
    lines
        .into_iter()
        .map(|line| line.split_whitespace().nth(1).unwrap().to_owned())
        .collect()
}
