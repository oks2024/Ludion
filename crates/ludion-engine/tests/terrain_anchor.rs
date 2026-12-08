//! A unit walks one long straight leg over a 5 m hill: the leg's line passes metres under the crest,
//! and the route anchor still stands on the ground, takes a goal set at it, and replans from where
//! it is.

use std::ops::Deref;
use std::path::{Path, PathBuf};

use ludion_core::codes::code;
use ludion_core::ids::EntityId;
use ludion_core::math::hypot;
use ludion_engine::components::{GroupRouteStatus, NavGroup, NavGroupRoute};
use ludion_engine::{
    Engine, EngineBuilder, Nav, NavConfig, Transform, TransformHierarchy, formation,
    nav_group_step, nav_update,
};
use ludion_protocol::command::EngineRestoreParams;
use ludion_protocol::{Command, ResponseBody};
use ludion_spatial::spatial3d;
use ludion_terrain::HeightGrid;

use crate::formation::{planar, reported};

const SCENE: &str = "\
format: 1
seed: 7
physics:
  space: free
entities:
  - name: ground
    components:
      Transform: {}
      Terrain:
        source: hill.terrain.yaml
";

const TERRAIN: &str = "\
format: 1
kind: terrain
size:
  - 129
  - 129
spacing: 1.0
heights:
  - op: clamp
    min: 0.0
    max: 0.0
  - op: stamp
    at:
      - 0.0
      - 0.0
    radius: 30.0
    height: 5.0
";

const CELL: f32 = 1.0;
const SPEED: f32 = 10.0;
/// The 100 m march takes about 600 ticks.
const CAP: u64 = 1200;
const START: [f32; 2] = [-50.0, 0.0];
const GOAL: [f32; 2] = [50.0, 0.0];

/// A scratch directory, removed on drop so a failing test leaves nothing behind.
struct Scratch(PathBuf);

impl Deref for Scratch {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn fixture(name: &str) -> Scratch {
    let dir = std::env::temp_dir().join(format!("ludion-anchor-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("hill.terrain.yaml"), TERRAIN).unwrap();
    Scratch(dir)
}

fn bake() -> HeightGrid {
    let doc = ludion_terrain::parse(TERRAIN).expect("a valid terrain");
    ludion_terrain::bake(&doc, &|file| Err(format!("no file {file}"))).expect("bakes")
}

fn ground(grid: &HeightGrid, [x, z]: [f32; 2]) -> f32 {
    grid.sample(x, z).expect("on the grid")
}

fn on_ground(grid: &HeightGrid, at: [f32; 2]) -> [f32; 3] {
    [at[0], ground(grid, at), at[1]]
}

fn builder(dir: &Path) -> EngineBuilder {
    Engine::builder()
        .components(formation::register)
        .nav(NavConfig {
            origin: [-64.0, -64.0],
            cell_size: CELL,
            nx: 128,
            nz: 128,
            y_min: -2.0,
            y_max: 20.0,
            // One window over the whole march, so the crest is the middle of one leg.
            group_window_sectors: 4,
            ..NavConfig::default()
        })
        .system(
            "spatial3d_rebuild",
            spatial3d::rebuild::<Transform, TransformHierarchy>,
        )
        .system("nav_update", nav_update)
        .system("nav_group_step", nav_group_step)
        .project_root(dir.to_path_buf())
}

fn loaded(dir: &Path) -> Engine {
    let mut engine = builder(dir).build().expect("boots");
    engine.load_inline_scene(SCENE).expect("loads");
    engine
}

fn spawn_unit(engine: &mut Engine, at: [f32; 3], goal: [f32; 3]) -> EntityId {
    let world = engine.world_mut();
    let unit = world.spawn();
    let transform = Transform {
        translation: at,
        ..Transform::default()
    };
    world.insert(unit, transform).unwrap();
    let group: NavGroup =
        serde_json::from_value(serde_json::json!({ "goal": { "at": goal }, "speed": SPEED }))
            .unwrap();
    world.insert(unit, group).unwrap();
    unit
}

fn route(engine: &Engine, unit: EntityId) -> Option<NavGroupRoute> {
    engine.world().get::<NavGroupRoute>(unit).unwrap().cloned()
}

fn group_plans(engine: &Engine) -> u64 {
    engine.world().resource::<Nav>().unwrap().group_plans()
}

/// How far under the ground the anchor may stand: it takes its cell's floor, sampled at the cell
/// centre, so only a slope can sink it, by the slope times the offset to that centre.
fn sink_allowed(grid: &HeightGrid, x: f32, z: f32) -> f32 {
    // The window's cells are 1 m on whole metres.
    let (cx, cz) = (x.floor() + 0.5, z.floor() + 0.5);
    let slope = |x: f32, z: f32| {
        const E: f32 = 0.05;
        let dx = ground(grid, [x + E, z]) - ground(grid, [x - E, z]);
        let dz = ground(grid, [x, z + E]) - ground(grid, [x, z - E]);
        hypot(dx, dz) / (2.0 * E)
    };
    0.05 + slope(x, z).max(slope(cx, cz)) * hypot(cx - x, cz - z)
}

/// A unit on its first route, with the fixture proven to bite: a leg passes well under the hill.
fn marching(name: &str) -> (Scratch, Engine, HeightGrid, EntityId) {
    let dir = fixture(name);
    let grid = bake();
    let mut engine = loaded(&dir);
    let unit = spawn_unit(&mut engine, on_ground(&grid, START), on_ground(&grid, GOAL));
    let mut planned = None;
    for _ in 0..10 {
        engine.advance_live();
        planned = route(&engine, unit).filter(|r| !r.waypoints.is_empty());
        if planned.is_some() {
            break;
        }
    }
    let waypoints = planned.expect("a route").waypoints;
    let under = waypoints
        .windows(2)
        .map(|w| {
            let mid = [0.5 * (w[0][0] + w[1][0]), 0.5 * (w[0][2] + w[1][2])];
            ground(&grid, mid) - 0.5 * (w[0][1] + w[1][1])
        })
        .fold(0.0f32, f32::max);
    assert!(under >= 1.0, "no leg passes under the hill: {waypoints:?}");
    (dir, engine, grid, unit)
}

/// Ticks until the anchor is near the crest and returns it.
fn to_the_crest(engine: &mut Engine, unit: EntityId) -> [f32; 3] {
    for _ in 0..CAP {
        engine.advance_live();
        let anchor = route(engine, unit).expect("a route").anchor;
        if anchor[0].abs() < 3.0 {
            return anchor;
        }
    }
    panic!("never at the crest");
}

#[test]
fn the_anchor_stays_on_the_ground_over_a_rise() {
    let (_dir, mut engine, grid, unit) = marching("sink");
    for tick in 1..=CAP {
        engine.advance_live();
        let route = route(&engine, unit).expect("a route");
        let [x, y, z] = route.anchor;
        let nav = engine.world().resource::<Nav>().unwrap();
        assert!(
            nav.grid().unwrap().node_at(route.anchor).is_some()
                && y >= ground(&grid, [x, z]) - sink_allowed(&grid, x, z),
            "tick {tick}: the anchor ({x}, {y}, {z}) is under the ground {}",
            ground(&grid, [x, z])
        );
        if route.status == GroupRouteStatus::Arrived {
            return;
        }
    }
    panic!("not arrived after {CAP} ticks");
}

#[test]
fn a_goal_at_the_anchor_on_a_rise_resolves() {
    let (_dir, mut engine, grid, unit) = marching("goal");
    let anchor = to_the_crest(&mut engine, unit);
    let other = spawn_unit(&mut engine, on_ground(&grid, [-50.0, 20.0]), anchor);
    for tick in 1..=30 {
        engine.advance_live();
        assert_eq!(
            reported(&engine, code::NAV_GROUP_UNREACHABLE),
            0,
            "tick {tick}: no nav node at {anchor:?}"
        );
        let route = route(&engine, other).expect("a route");
        assert_ne!(route.status, GroupRouteStatus::Unreachable, "tick {tick}");
    }
}

#[test]
fn a_goal_change_on_a_rise_replans_from_where_the_anchor_is() {
    let (_dir, mut engine, grid, unit) = marching("replan");
    let before = to_the_crest(&mut engine, unit);
    let goal = on_ground(&grid, [0.0, 45.0]);
    let plans = group_plans(&engine);
    engine
        .world_mut()
        .get_mut::<NavGroup>(unit)
        .unwrap()
        .unwrap()
        .goal
        .at = Some(goal);
    for _ in 0..10 {
        engine.advance_live();
        if group_plans(&engine) > plans {
            break;
        }
    }
    assert!(group_plans(&engine) > plans, "no replan");
    let replanned = route(&engine, unit).unwrap();
    assert!(
        planar(replanned.anchor, before) < 2.0 * CELL,
        "the anchor jumped from {before:?} to {:?}",
        replanned.anchor
    );
    let end = *replanned.waypoints.last().expect("a window");
    let at_replan = planar(replanned.anchor, end);
    for tick in 1..=CAP {
        engine.advance_live();
        let route = route(&engine, unit).unwrap();
        assert!(
            planar(route.anchor, end) <= at_replan + 2.0 * CELL,
            "tick {tick}: walked back to {:?}",
            route.anchor
        );
        if route.status == GroupRouteStatus::Arrived {
            assert!(
                planar(route.anchor, goal) < 2.0 * CELL,
                "{:?}",
                route.anchor
            );
            return;
        }
    }
    panic!("not arrived after {CAP} ticks");
}

fn trace(engine: &mut Engine, ticks: usize) -> Vec<u64> {
    (0..ticks)
        .map(|_| {
            engine.advance_live();
            engine.world_hash().unwrap().as_u64()
        })
        .collect()
}

#[test]
fn hash_traces_are_identical_at_1_and_8_threads() {
    let traces: Vec<Vec<u64>> = [1, 8]
        .into_iter()
        .map(|n| {
            ludion_core::par::with_threads(n, || {
                let (_dir, mut engine, _, _) = marching(&format!("threads{n}"));
                trace(&mut engine, 300)
            })
        })
        .collect();
    assert_eq!(traces[0], traces[1], "1 vs 8 threads");
    assert!(traces[0].windows(2).any(|w| w[0] != w[1]));
}

#[test]
fn snapshot_restore_mid_march_continues_bit_identically() {
    let (dir, mut original, _, unit) = marching("restore");
    let bits = |engine: &Engine| {
        let route = route(engine, unit).expect("a route");
        route.anchor.map(f32::to_bits)
    };
    for tick in 0.. {
        assert!(tick < CAP, "never near the crest");
        original.advance_live();
        if route(&original, unit).expect("a route").anchor[0] > -10.0 {
            break;
        }
    }
    let at_snapshot = bits(&original);
    let snapshot = match original.execute(Command::EngineSnapshot).unwrap().body {
        ResponseBody::Snapshot { snapshot } => snapshot,
        other => panic!("expected a snapshot, got {other:?}"),
    };
    let reference = trace(&mut original, 200);

    let mut restored = builder(&dir).build().expect("boots");
    match restored
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .unwrap()
        .body
    {
        ResponseBody::Restored { .. } => {}
        other => panic!("expected a restore, got {other:?}"),
    }
    assert_eq!(bits(&restored), at_snapshot);
    assert_eq!(trace(&mut restored, 200), reference);
}
