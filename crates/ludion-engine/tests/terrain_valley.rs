//! The committed river valley (`examples/terrain/river-valley.yaml`), about 1 km across with a
//! ford, a deep channel and a bridge deck, proves request 0004's sim half: rays, nav floors and the
//! baked grid agree on the ground; a class with a water limit crosses only at the ford or on the
//! deck; a 100-member unit and a row of character motors walk the slopes and cross on the deck.

use std::ops::Deref;
use std::path::{Path, PathBuf};

use ludion_ai::{Group, GroupMember};
use ludion_core::codes::code;
use ludion_core::ids::EntityId;
use ludion_core::math::hypot;
use ludion_ecs::{SystemCtx, World};
use ludion_engine::components::{
    FormationSlot, GroupRouteStatus, NavGroup, NavGroupGoal, NavGroupRoute,
};
use ludion_engine::{
    Engine, EngineBuilder, Nav, NavClass, NavConfig, Transform, TransformHierarchy, formation,
    formation_step, move_character, nav_group_step, nav_steer, nav_update, water_depth_at,
};
use ludion_nav::{NavGrid, NodeId, PathOptions, PathStatus, find_path, floor_node};
use ludion_physics::{CharacterMotor, MoveReport, PhysicsWorld, QueryFilter};
use ludion_spatial::{SpatialVolume, spatial3d};
use ludion_terrain::HeightGrid;

use crate::formation::{block, planar, position, reported};
use crate::nav::mover;
use crate::nav_group::member_agent;

const SCENE_FILE: &str = "river-valley.yaml";
const TERRAIN_FILE: &str = "river-valley.terrain.yaml";

/// The deck's walkable top, and its extent: `x` within `DECK_HALF_X`, `z` within `DECK_Z`.
const DECK_TOP: f32 = 2.55;
const DECK_HALF_X: f32 = 20.0;
const DECK_Z: [f32; 2] = [-44.0, -36.0];
/// The river's `width / 2 + bank`.
const REACH: f32 = 12.0;
const FORD_Z: [f32; 2] = [54.0, 66.0];
/// The water the wading class takes.
const LIMIT: f32 = 0.5;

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

/// A scratch copy of the fixture, the project root the bake cache writes under.
fn fixture(name: &str) -> Scratch {
    let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/terrain");
    let dir = std::env::temp_dir().join(format!("ludion-valley-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for file in [SCENE_FILE, TERRAIN_FILE] {
        std::fs::copy(from.join(file), dir.join(file)).unwrap();
    }
    Scratch(dir)
}

fn bake(dir: &Path) -> HeightGrid {
    let text = std::fs::read_to_string(dir.join(TERRAIN_FILE)).unwrap();
    let doc = ludion_terrain::parse(&text).expect("a valid terrain");
    ludion_terrain::bake(&doc, &|file| Err(format!("no file {file}"))).expect("bakes")
}

/// The height of the ground; the terrain sits at the origin.
fn ground(grid: &HeightGrid, x: f32, z: f32) -> f32 {
    grid.sample(x, z).expect("on the grid")
}

/// The fixture scene plus `entities`.
fn loaded(builder: EngineBuilder, dir: &Path, entities: &str) -> Engine {
    let scene = std::fs::read_to_string(dir.join(SCENE_FILE)).unwrap() + entities;
    let mut engine = builder
        .project_root(dir.to_path_buf())
        .build()
        .expect("boots");
    engine.load_inline_scene(&scene).expect("loads");
    engine
}

fn on_deck(x: f32, z: f32) -> bool {
    x.abs() <= DECK_HALF_X && (DECK_Z[0]..=DECK_Z[1]).contains(&z)
}

fn physics(engine: &Engine) -> &PhysicsWorld {
    engine.world().resource::<PhysicsWorld>().expect("physics")
}

/// A nav window over the crossings only.
fn window() -> NavConfig {
    NavConfig {
        origin: [-100.0, -110.0],
        cell_size: 1.0,
        nx: 200,
        nz: 200,
        y_min: -2.0,
        y_max: 60.0,
        ..NavConfig::default()
    }
}

fn nav_engine(name: &str, config: NavConfig) -> (Scratch, Engine, HeightGrid) {
    let dir = fixture(name);
    let builder = Engine::builder()
        .nav(config)
        .system("nav_update", nav_update);
    let mut engine = loaded(builder, &dir, "");
    for _ in 0..3 {
        engine.advance_live();
    }
    let grid = bake(&dir);
    (dir, engine, grid)
}

fn grid_of<'a>(engine: &'a Engine, class: &str) -> &'a NavGrid {
    let nav = engine.world().resource::<Nav>().unwrap();
    nav.grid_for(class).expect("the grid is built")
}

#[test]
fn the_fixture_has_a_ford_and_a_deep_channel() {
    let dir = fixture("premises");
    let grid = bake(&dir);
    let engine = loaded(Engine::builder(), &dir, "");
    let depth = |x: f32, z: f32| water_depth_at(engine.world(), x, z);
    let ford = depth(0.0, 0.5 * (FORD_Z[0] + FORD_Z[1]));
    assert!((ford - 0.3).abs() <= 1e-3, "{ford} at the ford");
    for z in [-100.0, 0.5 * (DECK_Z[0] + DECK_Z[1])] {
        assert!(depth(0.0, z) >= 2.0, "{} at z {z}", depth(0.0, z));
    }
    assert_eq!(depth(-200.0, 150.0), 0.0, "the hill is dry");
    for x in [-DECK_HALF_X, DECK_HALF_X] {
        for z in DECK_Z {
            assert_eq!(ground(&grid, x, z), 2.5, "the floor under ({x}, {z})");
        }
    }
}

#[test]
fn ray_and_nav_floors_match_the_grid() {
    let (_dir, engine, grid) = nav_engine("heights", window());

    let mut seed = 1u32;
    let mut next = || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 16) as f32 / 65_535.0 * 198.0 + 1.0
    };
    let mut checked = 0;
    while checked < 200 {
        let (x, z) = (-100.0 + next(), -110.0 + next());
        if on_deck(x, z) {
            continue;
        }
        let hits = physics(&engine)
            .ray_cast([x, 60.0, z], [0.0, -1.0, 0.0], 100.0, &QueryFilter::new())
            .unwrap();
        let want = ground(&grid, x, z);
        assert!(
            (hits[0].point[1] - want).abs() <= 1e-4 * want.abs().max(1.0),
            "({x}, {z}): hit {} want {want}",
            hits[0].point[1]
        );
        checked += 1;
    }

    let nav = grid_of(&engine, "");
    let mut nodes = 0;
    for i in 0..200 {
        for j in 0..200 {
            for n in nav.column_nodes(i, j) {
                let [x, y, z] = nav.node_pos(NodeId(n));
                if on_deck(x, z) {
                    continue;
                }
                let want = ground(&grid, x, z);
                assert!(
                    (y - want).abs() <= 1e-3,
                    "node at ({x}, {z}): {y} want {want}"
                );
                nodes += 1;
            }
        }
    }
    assert!(nodes > 30_000, "only {nodes} nodes");
}

/// The node heights in the column at `(x, z)`.
fn floors(grid: &NavGrid, [x, z]: [f32; 2]) -> Vec<f32> {
    let (i, j) = grid.cell_of([x, 0.0, z]).expect("on the nav grid");
    grid.column_nodes(i, j)
        .map(|n| grid.node_pos(NodeId(n))[1])
        .collect()
}

/// The path across the river at `z`, west bank to east bank.
fn crossing(engine: &Engine, class: &str, z: f32) -> Vec<[f32; 3]> {
    let grid = grid_of(engine, class);
    let at = |x: f32| grid.node_at([x, 3.0, z]).expect("a bank node");
    let options = PathOptions {
        max_expanded: 100_000,
        ..PathOptions::default()
    };
    let found = find_path(grid, at(-30.0), at(30.0), &options);
    assert_eq!(found.status, PathStatus::Complete, "{class} at z {z}");
    found.nodes.into_iter().map(|n| grid.node_pos(n)).collect()
}

#[test]
fn a_wading_class_crosses_at_the_ford_or_on_the_deck_never_in_deep_water() {
    let class = |name: &str, max_water_depth: Option<f32>| NavClass {
        name: name.into(),
        max_water_depth,
        ..NavClass::default()
    };
    let config = NavConfig {
        classes: vec![class("wader", Some(LIMIT)), class("walker", None)],
        ..window()
    };
    let (_dir, engine, _) = nav_engine("crossings", config);
    let depth = |p: [f32; 3]| water_depth_at(engine.world(), p[0], p[2]);
    let deck_node = |p: [f32; 3]| on_deck(p[0], p[2]) && (p[1] - DECK_TOP).abs() <= 1e-3;

    let (wader, walker) = (grid_of(&engine, "wader"), grid_of(&engine, "walker"));
    let ford = floors(wader, [0.5, 60.5]);
    assert!(ford.len() == 1 && ford[0] < 2.0, "{ford:?}");
    assert!(floors(wader, [0.5, -99.5]).is_empty());
    assert_eq!(floors(walker, [0.5, -99.5]).len(), 1);
    let deck = floors(wader, [0.5, -39.5]);
    assert!(
        deck.len() == 1 && (deck[0] - DECK_TOP).abs() <= 1e-3,
        "{deck:?}"
    );

    for z in [60.0, -40.0, -100.0] {
        let path = crossing(&engine, "wader", z);
        for &p in path.iter().filter(|p| p[0].abs() < REACH) {
            assert!(depth(p) <= LIMIT || deck_node(p), "from z {z}: {p:?}");
        }
        let middle: Vec<_> = path.iter().filter(|p| p[0].abs() < 1.0).collect();
        let over_deck = middle.iter().any(|&&p| deck_node(p));
        let over_ford = middle
            .iter()
            .any(|p| (FORD_Z[0]..=FORD_Z[1]).contains(&p[2]));
        assert!(over_deck || over_ford, "from z {z}: {middle:?}");
        if z == -40.0 {
            assert!(over_deck, "{middle:?}");
        }
    }

    let straight = crossing(&engine, "walker", -100.0);
    assert!(straight.iter().any(|&p| depth(p) > LIMIT));
}

/// Sends one unit over the river at `z` from the west bank to the east and back, checking every tick
/// that its anchor stands on a nav floor, and while over the river on the exact node `floor` accepts.
fn anchor_crosses(
    name: &str,
    max_water_depth: Option<f32>,
    z: f32,
    floor: impl Fn(&HeightGrid, [f32; 3]) -> bool,
) {
    /// 60 m at 10 m/s is about 360 ticks.
    const CAP: u64 = 600;
    let dir = fixture(name);
    let grid = bake(&dir);
    let builder = Engine::builder()
        .components(formation::register)
        .nav(NavConfig {
            max_water_depth,
            ..window()
        })
        .system(
            "spatial3d_rebuild",
            spatial3d::rebuild::<Transform, TransformHierarchy>,
        )
        .system("nav_update", nav_update)
        .system("nav_group_step", nav_group_step);
    let mut engine = loaded(builder, &dir, "");

    let bank = |x: f32| [x, ground(&grid, x, z), z];
    let goal = |x: f32| NavGroupGoal {
        at: Some(bank(x)),
        entity: None,
    };
    let world = engine.world_mut();
    let unit = world.spawn();
    let transform = Transform {
        translation: bank(-30.0),
        ..Transform::default()
    };
    world.insert(unit, transform).unwrap();
    let mut group = NavGroup::new(goal(30.0));
    group.speed = 10.0;
    world.insert(unit, group).unwrap();

    for end in [30.0, -30.0] {
        engine
            .world_mut()
            .get_mut::<NavGroup>(unit)
            .unwrap()
            .unwrap()
            .goal = goal(end);
        let mut mid_river = false;
        let mut arrived = false;
        for tick in 1..=CAP {
            engine.advance_live();
            let Some(route) = engine.world().get::<NavGroupRoute>(unit).unwrap() else {
                continue;
            };
            let anchor = route.anchor;
            let [x, _, az] = anchor;
            let nav = grid_of(&engine, "");
            if x.abs() < REACH {
                assert!(
                    floor_node(nav, anchor).is_some() && floor(&grid, anchor),
                    "to x {end}, tick {tick}: the anchor {anchor:?} is off its floor, one of {:?}",
                    floors(nav, [x, az])
                );
                mid_river |= x.abs() < 1.0;
            } else {
                assert!(
                    nav.node_at(anchor).is_some(),
                    "to x {end}, tick {tick}: no floor under the anchor {anchor:?}"
                );
            }
            // The old goal's `Arrived` still stands on the tick the goal is moved.
            if route.status == GroupRouteStatus::Arrived && planar(anchor, bank(end)) < 2.0 {
                arrived = true;
                break;
            }
        }
        assert!(arrived, "to x {end}: not arrived after {CAP} ticks");
        assert!(mid_river, "to x {end}: did not cross at z {z}");
    }
}

#[test]
fn an_anchor_crosses_on_the_deck_over_the_bed_both_ways() {
    let z = 0.5 * (DECK_Z[0] + DECK_Z[1]);
    let (_dir, engine, _) = nav_engine("stacked", window());
    let stacked = floors(grid_of(&engine, ""), [0.5, z + 0.5]);
    assert_eq!(stacked.len(), 2, "a bed under the deck: {stacked:?}");
    anchor_crosses("deck", None, z, |_, [x, y, z]| {
        on_deck(x, z) && (y - DECK_TOP).abs() <= 1e-3
    });
}

#[test]
fn a_wading_anchor_crosses_on_the_ford_bed_both_ways() {
    let z = 0.5 * (FORD_Z[0] + FORD_Z[1]);
    anchor_crosses("ford", Some(LIMIT), z, |grid, [x, y, az]| {
        // The anchor takes its cell's floor, sampled at the cell centre.
        let bed = ground(grid, x.floor() + 0.5, az.floor() + 0.5);
        (FORD_Z[0]..=FORD_Z[1]).contains(&az) && (y - bed).abs() <= 1e-3
    });
}

const MEMBERS: u64 = 100;
const ARRIVE_RADIUS: f32 = 0.1;
/// The unit settles across the river in 3543 ticks.
const CROSS_TICKS: u64 = 5300;
/// And then up the east flank in 336 more.
const CLIMB_TICKS: u64 = 500;
/// What every member gains on the east flank.
const MEMBER_CLIMB: f32 = 5.0;

/// How far under the ground a member may stand. `mover` puts it on its nav cell's floor, sampled
/// at the cell centre, so only a slope can sink it, by the slope times the offset to that centre.
fn sink_allowed(grid: &HeightGrid, x: f32, z: f32) -> f32 {
    // The window's cells are 1 m on whole metres.
    let (cx, cz) = (x.floor() + 0.5, z.floor() + 0.5);
    let slope = |x: f32, z: f32| {
        const E: f32 = 0.05;
        let dx = ground(grid, x + E, z) - ground(grid, x - E, z);
        let dz = ground(grid, x, z + E) - ground(grid, x, z - E);
        hypot(dx, dz) / (2.0 * E)
    };
    0.05 + slope(x, z).max(slope(cx, cz)) * hypot(cx - x, cz - z)
}

/// Ticks until the unit has arrived and every member holds its slot, checking every member every
/// tick. Returns whether a member was seen on the deck over deep water.
fn march(
    engine: &mut Engine,
    grid: &HeightGrid,
    unit: EntityId,
    members: &[EntityId],
    cap: u64,
) -> bool {
    let mut seen_over_deep = false;
    for tick in 1..=cap {
        engine.advance_live();
        for &id in members {
            let [x, y, z] = position(engine, id);
            assert!(
                y >= ground(grid, x, z) - sink_allowed(grid, x, z),
                "tick {tick}: {id:?} under the ground at ({x}, {y}, {z}), ground {}",
                ground(grid, x, z)
            );
            if water_depth_at(engine.world(), x, z) > LIMIT {
                assert!(
                    on_deck(x, z) && (y - DECK_TOP).abs() <= 0.05,
                    "tick {tick}: {id:?} in deep water at ({x}, {y}, {z})"
                );
                seen_over_deep = true;
            }
        }
        let route = engine.world().get::<NavGroupRoute>(unit).unwrap();
        let settled = route.is_some_and(|r| r.status == GroupRouteStatus::Arrived)
            && members.iter().all(|&id| {
                let slot = engine.world().get::<FormationSlot>(id).unwrap();
                slot.is_some_and(|slot| {
                    planar(position(engine, id), slot.at) <= ARRIVE_RADIUS + 0.1
                })
            });
        if settled {
            return seen_over_deep;
        }
    }
    panic!("not settled after {cap} ticks");
}

#[test]
fn a_hundred_strong_unit_walks_the_slope_and_crosses_on_the_bridge() {
    let dir = fixture("unit");
    let grid = bake(&dir);
    let builder = Engine::builder()
        .components(formation::register)
        .nav(NavConfig {
            max_water_depth: Some(LIMIT),
            ..window()
        })
        .system(
            "spatial3d_rebuild",
            spatial3d::rebuild::<Transform, TransformHierarchy>,
        )
        .system("nav_update", nav_update)
        .system("nav_group_step", nav_group_step)
        .system("formation_step", formation_step)
        .system("nav_steer", nav_steer)
        .system("mover", mover);
    let mut engine = loaded(builder, &dir, "");

    let on_ground = |x: f32, z: f32| [x, ground(&grid, x, z), z];
    let at = |translation| Transform {
        translation,
        ..Transform::default()
    };
    let world = engine.world_mut();
    let unit = world.spawn();
    world.insert(unit, at(on_ground(-80.0, -40.0))).unwrap();
    world.insert(unit, Group::default()).unwrap();
    world.insert(unit, block(10)).unwrap();
    let goal = NavGroupGoal {
        at: Some(on_ground(70.0, -40.0)),
        entity: None,
    };
    world.insert(unit, NavGroup::new(goal)).unwrap();
    let members: Vec<EntityId> = (0..MEMBERS)
        .map(|i| {
            let (x, z) = (-92.4 + 1.2 * (i % 10) as f32, -45.4 + 1.2 * (i / 10) as f32);
            let id = world.spawn();
            world.insert(id, at(on_ground(x, z))).unwrap();
            let member = GroupMember {
                group: Some(unit),
                role: 0,
            };
            world.insert(id, member).unwrap();
            let volume = SpatialVolume {
                layers: 2,
                ..SpatialVolume::default()
            };
            world.insert(id, volume).unwrap();
            world.insert(id, member_agent(4.0)).unwrap();
            id
        })
        .collect();

    let seen_over_deep = march(&mut engine, &grid, unit, &members, CROSS_TICKS);
    assert!(seen_over_deep, "no member crossed on the deck");

    let heights: Vec<f32> = members.iter().map(|&id| position(&engine, id)[1]).collect();
    let up = NavGroupGoal {
        at: Some([88.0, ground(&grid, 88.0, -40.0), -40.0]),
        entity: None,
    };
    engine
        .world_mut()
        .get_mut::<NavGroup>(unit)
        .unwrap()
        .unwrap()
        .goal = up;
    march(&mut engine, &grid, unit, &members, CLIMB_TICKS);
    for (&id, from) in members.iter().zip(heights) {
        let to = position(&engine, id)[1];
        assert!(to - from >= MEMBER_CLIMB, "{id:?} climbed {from} to {to}");
    }
    assert_eq!(reported(&engine, code::FORMATION_MEMBER_STRANDED), 0);
}

const MOTORS: usize = 10;

#[derive(Default)]
struct Reports(Vec<(EntityId, MoveReport)>);

/// One move per motor per tick; the first tick has no physics world yet.
fn walk(world: &mut World, _ctx: &SystemCtx) {
    let mut motors: Vec<EntityId> = world
        .query_ids::<(&CharacterMotor,)>()
        .map(|(id, _)| id)
        .collect();
    motors.sort();
    let reports = motors
        .into_iter()
        .filter_map(|id| Some((id, move_character(world, id, [0.08, -0.1, 0.0]).ok()?)))
        .collect();
    world.insert_resource(Reports(reports));
}

#[test]
fn motors_walk_the_slope_and_cross_on_the_deck() {
    const SETTLING: usize = 10;
    /// The row is across in 1339 ticks and up the east flank in 2127.
    const MOTOR_TICKS: usize = 3200;
    /// The flank is climbed to `TOP_X`, gaining at least `MOTOR_CLIMB` over the valley floor.
    const TOP_X: f32 = 80.0;
    const MOTOR_CLIMB: f32 = 8.0;
    let dir = fixture("motors");
    let grid = bake(&dir);
    let motors: String = (0..MOTORS)
        .map(|i| {
            let (x, z) = (-90.0, -43.0 + 6.0 * i as f32 / (MOTORS - 1) as f32);
            let y = ground(&grid, x, z) + 0.05;
            format!(
                "  - name: motor{i}
    components:
      Transform:
        translation:
          - {x:?}
          - {y:?}
          - {z:?}
      CharacterMotor:
        radius: 0.28
        height: 0.9
"
            )
        })
        .collect();
    let mut engine = loaded(Engine::builder().system("walk", walk), &dir, &motors);

    // Each motor's height as it leaves the river behind, on the floor before the east flank.
    let mut floor = std::collections::BTreeMap::new();
    let mut climbed = false;
    let mut ticks = 0;
    while ticks < MOTOR_TICKS && !climbed {
        engine.advance_live();
        ticks += 1;
        if ticks <= SETTLING {
            continue;
        }
        let reports = &engine.world().resource::<Reports>().unwrap().0;
        assert_eq!(reports.len(), MOTORS, "tick {ticks}");
        climbed = true;
        for (id, report) in reports {
            let [x, y, z] = position(&engine, *id);
            assert!(
                report.grounded,
                "tick {ticks}: {id:?} airborne at ({x}, {y}, {z})"
            );
            assert!(
                y >= ground(&grid, x, z) - 0.05,
                "tick {ticks}: {id:?} under the ground at ({x}, {y}, {z})"
            );
            if x.abs() < REACH {
                assert!(
                    (y - DECK_TOP).abs() <= 0.05,
                    "tick {ticks}: {id:?} off the deck at ({x}, {y}, {z})"
                );
            }
            if x > REACH + 5.0 {
                floor.entry(*id).or_insert(y);
            }
            climbed &= x > TOP_X;
        }
    }
    assert!(climbed, "not up the flank after {ticks} ticks");
    for (id, from) in floor {
        let to = position(&engine, id)[1];
        assert!(to - from >= MOTOR_CLIMB, "{id:?} climbed {from} to {to}");
    }
}

fn sample(
    engine: &mut Engine,
    x: f32,
    z: f32,
) -> Result<ludion_protocol::ResponseBody, ludion_core::diagnostics::Diagnostic> {
    ludion_engine::dispatch(
        engine,
        ludion_protocol::Command::TerrainSample(ludion_protocol::command::TerrainSampleParams {
            x,
            z,
        }),
    )
    .map(|dispatched| dispatched.body)
}

#[test]
fn terrain_sample_agrees_with_the_ray_the_water_and_the_hill() {
    use ludion_protocol::ResponseBody;
    let dir = fixture("sample");
    let mut engine = loaded(Engine::builder(), &dir, "");
    engine.advance_live();

    // The ford, off the deck: water matches the engine's helper bit for bit, height the ray's hit.
    let (x, z) = (30.0, 0.5 * (FORD_Z[0] + FORD_Z[1]));
    let ResponseBody::TerrainSample {
        height,
        water_depth,
        ..
    } = sample(&mut engine, x, z).expect("samples the ford")
    else {
        panic!("not a terrain sample");
    };
    assert_eq!(
        water_depth.to_bits(),
        water_depth_at(engine.world(), x, z).to_bits()
    );
    let hits = physics(&engine)
        .ray_cast([x, 60.0, z], [0.0, -1.0, 0.0], 100.0, &QueryFilter::new())
        .unwrap();
    assert!(
        (hits[0].point[1] - height).abs() <= 1e-4,
        "ray {} sample {height}",
        hits[0].point[1]
    );

    // The hill stands on a surface and a slope.
    let ResponseBody::TerrainSample {
        surface, slope_deg, ..
    } = sample(&mut engine, -200.0, 150.0).expect("samples the hill")
    else {
        panic!("not a terrain sample");
    };
    assert!(surface.is_some(), "the hill has a surface");
    assert!((0.0..90.0).contains(&slope_deg), "{slope_deg}");

    let outside = sample(&mut engine, 5000.0, 0.0).unwrap_err();
    assert_eq!(outside.code, code::TERRAIN_PROBE_OUTSIDE);
}

#[test]
fn terrain_sample_without_a_terrain_is_l1783() {
    let mut engine = Engine::builder().build().expect("boots");
    engine
        .load_inline_scene("format: 1\nentities: []\n")
        .expect("loads");
    let fault = sample(&mut engine, 0.0, 0.0).unwrap_err();
    assert_eq!(fault.code, code::TERRAIN_ABSENT);
}
