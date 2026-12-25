//! The `Terrain` component at the engine level: the baked grid is what a ray hits and a motor walks
//! on, its content key is all the world hash covers of it, its layers answer surface queries, and a
//! snapshot restore or a checkpoint restore keeps it.

use ludion_testkit::{ScratchDir, Scratched};
use std::path::Path;

use ludion_core::codes::code;
use ludion_core::ids::EntityId;
use ludion_ecs::{SystemCtx, World};
use ludion_engine::{
    CheckpointConfig, Checkpoints, Diagnostics, Engine, EngineBuilder, Name, Nav, NavClass,
    NavConfig, RestoreOutcome, Transform, builtin_registry, move_character, nav_update,
    scene_terrain_diagnostics, water_depth_at,
};
use ludion_physics::{CharacterMotor, PhysicsWorld, QueryFilter};
use ludion_protocol::command::EngineRestoreParams;
use ludion_protocol::{Command, ResponseBody};
use ludion_sim::WorldHash;
use ludion_terrain::HeightGrid;

const SOURCE: &str = "ground.terrain.yaml";
/// Where the scenes put the terrain's centre.
const AT: [f32; 3] = [10.0, 2.0, -4.0];

/// A 64 m square of gentle noise with a hill around local `(8, -6)`, rock above 4 m and grass below.
fn document(side: u32, noise: f32) -> String {
    let spacing = 64.0 / (side - 1) as f32;
    format!(
        "format: 1
kind: terrain
size:
  - {side}
  - {side}
spacing: {spacing:?}
seed: 11
heights:
  - op: noise
    type: smooth
    scale: 30.0
    height: {noise:?}
  - op: stamp
    at:
      - 8.0
      - -6.0
    radius: 10.0
    height: 8.0
layers:
  - name: grass
    material: {{}}
    surface: grass
    rule:
      height:
        min: -100.0
        max: 4.0
  - name: rock
    material: {{}}
    surface: rock
    rule:
      height:
        min: 4.0
        max: 100.0
"
    )
}

fn bake(text: &str) -> HeightGrid {
    let doc = ludion_terrain::parse(text).expect("a valid terrain");
    ludion_terrain::bake(&doc, &|file| Err(format!("no file {file}"))).expect("bakes")
}

/// The world height of the ground at world `(x, z)`.
fn ground(grid: &HeightGrid, x: f32, z: f32) -> f32 {
    AT[1] + grid.sample(x - AT[0], z - AT[2]).expect("on the grid")
}

fn fresh_dir(name: &str, text: &str) -> ScratchDir {
    let dir = ScratchDir::new(&format!("terrain-{name}"));
    std::fs::write(dir.join(SOURCE), text).unwrap();
    dir
}

fn terrain_entity(name: &str, walls: bool) -> String {
    let [x, y, z] = AT;
    format!(
        "  - name: {name}
    components:
      Transform:
        translation:
          - {x:?}
          - {y:?}
          - {z:?}
      Terrain:
        source: {SOURCE}
        edge_walls: {walls}
"
    )
}

fn motor_entity(feet: [f32; 3]) -> String {
    let [x, y, z] = feet;
    format!(
        "  - name: hero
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
}

fn scene(entities: &str) -> String {
    format!(
        "format: 1
seed: 5
physics:
  space: free
  surfaces:
    - grass
    - rock
entities:
{entities}"
    )
}

/// A terrain with a motor standing on it at world `(x, z)`.
fn walker_scene(grid: &HeightGrid, [x, z]: [f32; 2], walls: bool) -> String {
    let feet = [x, ground(grid, x, z) + 0.05, z];
    scene(&(terrain_entity("ground", walls) + &motor_entity(feet)))
}

/// Walks the motor toward +x; the first tick has no physics world yet.
fn walk(world: &mut World, _ctx: &SystemCtx) {
    let hero = world
        .query_ids::<(&CharacterMotor,)>()
        .next()
        .map(|(entity, _)| entity);
    if let Some(hero) = hero {
        let _ = move_character(world, hero, [0.08, -0.1, 0.0]);
    }
}

fn builder(dir: &Path) -> EngineBuilder {
    Engine::builder()
        .project_root(dir.to_path_buf())
        .system("walk", walk)
}

fn loaded(builder: EngineBuilder, scene: &str) -> Engine {
    let mut engine = builder.build().expect("boots");
    engine.load_inline_scene(scene).expect("loads");
    engine
}

fn trace(engine: &mut Engine, ticks: usize) -> Vec<u64> {
    (0..ticks)
        .map(|_| {
            engine.advance_live();
            engine.world_hash().unwrap().as_u64()
        })
        .collect()
}

fn physics(engine: &Engine) -> &PhysicsWorld {
    engine
        .world()
        .resource::<PhysicsWorld>()
        .expect("the scene has physics")
}

fn snapshot_restore(from: &mut Engine, into: &mut Engine) {
    let snapshot = match from.execute(Command::EngineSnapshot).unwrap().body {
        ResponseBody::Snapshot { snapshot } => snapshot,
        other => panic!("expected a snapshot, got {other:?}"),
    };
    let restore = Command::EngineRestore(EngineRestoreParams { snapshot });
    match into.execute(restore).unwrap().body {
        ResponseBody::Restored { .. } => {}
        other => panic!("expected a restore, got {other:?}"),
    }
}

#[test]
fn a_downward_ray_hits_the_baked_ground() {
    let text = document(129, 1.5);
    let grid = bake(&text);
    let dir = fresh_dir("ray", &text);
    let mut engine = loaded(builder(&dir), &scene(&terrain_entity("ground", true)));
    trace(&mut engine, 1);

    let mut seed = 1u32;
    let mut next = || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 16) as f32 / 65_535.0 * 62.0 - 31.0
    };
    for _ in 0..50 {
        let (x, z) = (AT[0] + next(), AT[2] + next());
        let hits = physics(&engine)
            .ray_cast([x, 60.0, z], [0.0, -1.0, 0.0], 100.0, &QueryFilter::new())
            .unwrap();
        let want = ground(&grid, x, z);
        assert_eq!(hits[0].entity, EntityId::new(0, 0));
        assert!(
            (hits[0].point[1] - want).abs() <= 1e-4 * want.abs().max(1.0),
            "({x}, {z}): hit {} want {want}",
            hits[0].point[1]
        );
    }
}

#[test]
fn a_downward_ray_on_an_edge_or_a_corner_hits_the_ground_not_a_wall() {
    let text = document(129, 1.5);
    let grid = bake(&text);
    let dir = fresh_dir("edges", &text);
    let mut engine = loaded(builder(&dir), &scene(&terrain_entity("ground", true)));
    trace(&mut engine, 1);

    let [half_x, half_z] = grid.extent().map(|extent| extent / 2.0);
    for x in [-half_x, 3.3, half_x] {
        for z in [-half_z, -5.7, half_z] {
            let (x, z) = (AT[0] + x, AT[2] + z);
            let hits = physics(&engine)
                .ray_cast([x, 90.0, z], [0.0, -1.0, 0.0], 200.0, &QueryFilter::new())
                .unwrap();
            let want = ground(&grid, x, z);
            assert!(
                (hits[0].point[1] - want).abs() <= 1e-4 * want.abs().max(1.0),
                "({x}, {z}): hit {} want {want}",
                hits[0].point[1]
            );
        }
    }
}

#[test]
fn the_edge_walls_stop_a_motor_and_without_them_it_leaves() {
    let text = document(129, 1.0);
    let grid = bake(&text);
    let edge = AT[0] + grid.extent()[0] / 2.0;
    for (walls, name) in [(true, "walled"), (false, "open")] {
        let dir = fresh_dir(name, &text);
        let scene = walker_scene(&grid, [edge - 4.0, AT[2] + 10.0], walls);
        let mut engine = loaded(builder(&dir), &scene);
        trace(&mut engine, 150);
        let hero = EntityId::new(1, 0);
        let x = engine
            .world()
            .get::<Transform>(hero)
            .unwrap()
            .unwrap()
            .translation[0];
        if walls {
            assert!(x > edge - 1.0 && x < edge, "stopped at {x}, edge {edge}");
        } else {
            assert!(x > edge + 1.0, "still at {x}, edge {edge}");
        }
    }
}

#[test]
fn a_second_terrain_is_reported_and_gets_no_body() {
    let dir = fresh_dir("two", &document(129, 1.0));
    let text = scene(&(terrain_entity("ground", true) + &terrain_entity("again", true)));
    let checked = ludion_scene::check(&text, &builtin_registry()).unwrap();
    let found = scene_terrain_diagnostics(&dir, &checked);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].code, code::TERRAIN_DUPLICATE);
    assert_eq!(
        found[0].path.as_deref(),
        Some("/entities/1/components/Terrain")
    );

    let mut engine = loaded(builder(&dir), &text);
    trace(&mut engine, 2);
    // The first in the file is the lowest id: the one `check-scene` leaves unreported.
    let owners: Vec<EntityId> = physics(&engine)
        .static_bodies()
        .map(|body| body.entity)
        .collect();
    assert_eq!(owners, [EntityId::new(0, 0)]);
    let owner = engine.world().get::<Name>(owners[0]).unwrap();
    assert_eq!(owner.map(|name| name.0.as_str()), Some("ground"));
    let diagnostics = engine
        .world()
        .resource::<Diagnostics>()
        .expect("something was reported");
    assert_eq!(diagnostics.reported(code::TERRAIN_DUPLICATE).count(), 1);
}

#[test]
fn the_world_hash_covers_the_terrain_by_its_content_key_alone() {
    let hash = |name: &str, noise: f32| {
        let dir = fresh_dir(name, &document(257, noise));
        let mut engine = loaded(builder(&dir), &scene(&terrain_entity("ground", true)));
        trace(&mut engine, 1);
        let registry = builtin_registry();
        let components: usize = registry
            .iter()
            .filter_map(|c| c.serialize(engine.world(), EntityId::new(0, 0)).unwrap())
            .map(|value| value.to_string().len())
            .sum();
        assert!(components > 0 && components < 1024, "{components} bytes");
        // The built-in registry carries no `terrain` digest.
        let without = WorldHash::compute(engine.world(), &registry).unwrap();
        let with = engine.world_hash().unwrap();
        assert_ne!(with, without, "the digest writes bytes");
        with
    };
    assert_ne!(hash("low", 1.0), hash("high", 1.25));

    let floor = "  - name: floor
    components:
      Transform: {}
      Collider:
        shape:
          box:
            half_extents:
              - 5.0
              - 0.5
              - 5.0
        body: static
";
    let dir = fresh_dir("none", &document(129, 1.0));
    let mut engine = loaded(builder(&dir), &scene(floor));
    trace(&mut engine, 1);
    assert_eq!(physics(&engine).terrain_digest(), None);
    assert_eq!(
        engine.world_hash().unwrap(),
        WorldHash::compute(engine.world(), &builtin_registry()).unwrap()
    );
}

#[test]
fn a_hit_reports_the_surface_of_the_layer_under_it_before_and_after_a_restore() {
    let text = document(129, 1.0);
    let dir = fresh_dir("surfaces", &text);
    let mut engine = loaded(builder(&dir), &scene(&terrain_entity("ground", true)));
    trace(&mut engine, 2);

    let check = |engine: &Engine, when: &str| {
        let physics = physics(engine);
        for ([x, z], surface) in [([8.0, -6.0], "rock"), ([-20.0, 20.0], "grass")] {
            let (x, z) = (AT[0] + x, AT[2] + z);
            let filter = QueryFilter::new();
            let hit = physics
                .ray_cast([x, 60.0, z], [0.0, -1.0, 0.0], 100.0, &filter)
                .unwrap()
                .remove(0);
            let name = hit.surface.and_then(|id| physics.surface_name(id));
            assert_eq!(name, Some(surface), "{when}");
            let above = [x, hit.point[1] + 2.0, z];
            let under = physics.surface_under(above, 10.0, &filter).unwrap();
            assert_eq!(under, hit.surface, "{when}");
        }
    };
    check(&engine, "running");

    let mut resumed = loaded(builder(&dir), &scene(&terrain_entity("ground", true)));
    snapshot_restore(&mut engine, &mut resumed);
    check(&resumed, "restored, no step yet");
    trace(&mut resumed, 2);
    check(&resumed, "restored and stepped");
}

#[test]
fn the_trace_of_a_motor_on_terrain_survives_a_snapshot_restore() {
    const TICKS: usize = 120;
    const SNAPSHOT_AT: usize = 50;
    let text = document(129, 1.5);
    let grid = bake(&text);
    let scene = walker_scene(&grid, [AT[0] - 12.0, AT[2] + 8.0], true);
    let engine = |name: &str| {
        let dir = fresh_dir(name, &text);
        let engine = loaded(builder(&dir), &scene);
        dir.holding(engine)
    };

    let reference = trace(&mut engine("reference"), TICKS);
    let distinct: std::collections::BTreeSet<u64> = reference.iter().copied().collect();
    assert!(distinct.len() > 30, "a flat trace proves nothing");

    let mut first = engine("first");
    assert_eq!(trace(&mut first, SNAPSHOT_AT), reference[..SNAPSHOT_AT]);
    let mut resumed = engine("resumed");
    snapshot_restore(&mut first, &mut resumed);
    assert_eq!(
        resumed.world_hash().unwrap().as_u64(),
        reference[SNAPSHOT_AT - 1]
    );
    assert_eq!(
        trace(&mut resumed, TICKS - SNAPSHOT_AT),
        reference[SNAPSHOT_AT..]
    );
}

fn checkpoints(engine: &mut Engine) -> &mut Checkpoints {
    engine
        .world_mut()
        .resource_mut::<Checkpoints>()
        .expect("checkpoints are enabled")
}

#[test]
fn a_checkpoint_restore_on_terrain_keeps_the_nav() {
    let dir = fresh_dir("nav", &document(129, 1.0));
    let config = NavConfig {
        nx: 24,
        nz: 24,
        y_min: -2.0,
        y_max: 20.0,
        ..NavConfig::default()
    };
    let nav_builder = builder(&dir)
        .nav(config)
        .checkpoints(CheckpointConfig::default())
        .system("nav_update", nav_update);
    // No motor: a `CharacterMotorState` carries the absolute tick, which a checkpoint does not rewind.
    let mut engine = loaded(nav_builder, &scene(&terrain_entity("ground", true)));
    let rebuilds = |engine: &Engine| engine.world().resource::<Nav>().unwrap().rebuilds();
    let nodes = |engine: &Engine| {
        let nav = engine.world().resource::<Nav>().unwrap();
        nav.grid().expect("the grid is built").node_count()
    };

    trace(&mut engine, 10);
    engine
        .world_mut()
        .resource_mut::<Nav>()
        .unwrap()
        .request_full_rebuild();
    trace(&mut engine, 2);
    let built = rebuilds(&engine);
    assert_eq!(built, 2, "a fresh nav has sampled once");
    let before = nodes(&engine);
    assert!(before > 0, "the terrain is walkable");

    checkpoints(&mut engine).capture("cp");
    engine.advance_live();
    let after_capture = trace(&mut engine, 8);
    checkpoints(&mut engine).restore("cp");
    engine.advance_live();
    assert!(matches!(
        checkpoints(&mut engine).last_restore(),
        Some(RestoreOutcome::Restored { .. })
    ));
    assert_eq!(rebuilds(&engine), built, "the nav was carried");
    assert_eq!(trace(&mut engine, 8), after_capture);
    assert_eq!(rebuilds(&engine), built, "no re-sample after it");
    assert_eq!(nodes(&engine), before);
}

/// Flat ground at 2 m with a hill around local `(20, 0)` and a flat-bedded river along z through
/// the middle: water at 1 m over a bed at -0.5 m, lifted to 0.7 m by a ford strip around `z = 10`.
fn river_document() -> String {
    "format: 1
kind: terrain
size:
  - 129
  - 129
spacing: 0.5
paths:
  - name: river
    points:
      - - 0.0
        - -32.0
      - - 0.0
        - 32.0
    width: 6.0
    bank: 4.0
    profile: flat
    water:
      - 1.0
heights:
  - op: clamp
    min: 2.0
    max: 2.0
  - op: stamp
    at:
      - 20.0
      - 0.0
    radius: 8.0
    height: 4.0
  - op: path
    path: river
    mode: cut
    depth: 1.5
  - op: pad
    at:
      - 0.0
      - 10.0
    size:
      - 16.0
      - 4.0
    level: 0.7
"
    .to_string()
}

/// World `(x, z)` in the middle of the ford and of the deep channel.
const FORD: [f32; 2] = [AT[0] + 0.5, AT[2] + 10.5];
const CHANNEL: [f32; 2] = [AT[0] + 0.5, AT[2] - 9.5];

/// The nav over the river, with the legacy agent fields.
fn river_nav() -> NavConfig {
    NavConfig {
        origin: [AT[0] - 12.0, AT[2] - 16.0],
        nx: 24,
        nz: 32,
        y_min: -2.0,
        y_max: 20.0,
        ..NavConfig::default()
    }
}

fn wading_classes() -> NavConfig {
    let class = |name: &str, max_water_depth: Option<f32>| NavClass {
        name: name.into(),
        max_water_depth,
        ..NavClass::default()
    };
    NavConfig {
        classes: vec![class("wader", Some(0.5)), class("walker", None)],
        ..river_nav()
    }
}

/// An engine over the river scene plus `entities`, ticked until the nav is built.
fn river_engine(name: &str, config: NavConfig, entities: &str) -> Scratched<Engine> {
    let dir = fresh_dir(name, &river_document());
    let nav = builder(&dir).nav(config).system("nav_update", nav_update);
    let entities = terrain_entity("ground", true) + entities;
    let mut engine = loaded(nav, &scene(&entities));
    trace(&mut engine, 3);
    dir.holding(engine)
}

/// The node heights of `class` in the column at world `(x, z)`.
fn floors(engine: &Engine, class: &str, [x, z]: [f32; 2]) -> Vec<f32> {
    let nav = engine.world().resource::<Nav>().unwrap();
    let grid = nav.grid_for(class).expect("the grid is built");
    let (i, j) = grid.cell_of([x, 0.0, z]).expect("on the nav grid");
    grid.column_nodes(i, j)
        .map(|n| grid.node_pos(ludion_nav::NodeId(n))[1])
        .collect()
}

#[test]
fn the_water_depth_is_the_level_above_the_bed() {
    let dir = fresh_dir("river-query", &river_document());
    let mut engine = loaded(builder(&dir), &scene(&terrain_entity("ground", true)));
    for when in ["before the first tick", "running"] {
        let depth = |x: f32, z: f32| water_depth_at(engine.world(), AT[0] + x, AT[2] + z);
        for ([x, z], expected) in [([0.0, -10.0], 1.5), ([0.0, 10.0], 0.3)] {
            let found = depth(x, z);
            assert!(
                (found - expected).abs() <= 1e-3,
                "{when}: {found} at {x}, {z}"
            );
        }
        assert_eq!(depth(20.0, 0.0), 0.0, "{when}: the hill is dry");
        assert_eq!(depth(60.0, 0.0), 0.0, "{when}: off the terrain");
        trace(&mut engine, 1);
    }
}

#[test]
fn a_class_with_a_water_limit_drops_the_deep_channel_and_keeps_the_ford() {
    let engine = river_engine("river-nav", wading_classes(), "");
    for class in ["wader", "walker"] {
        assert_eq!(floors(&engine, class, FORD).len(), 1, "{class} at the ford");
    }
    assert!(floors(&engine, "wader", CHANNEL).is_empty());
    assert_eq!(floors(&engine, "walker", CHANNEL).len(), 1);
}

#[test]
fn the_legacy_field_limits_the_one_class_and_its_absence_limits_nothing() {
    let classed = river_engine("river-classed", wading_classes(), "");
    let grid = |engine: &Engine, class: &str| {
        let nav = engine.world().resource::<Nav>().unwrap();
        nav.grid_for(class).expect("the grid is built").node_count()
    };
    let plain = river_engine("river-plain", river_nav(), "");
    assert_eq!(grid(&plain, ""), grid(&classed, "walker"));
    let limited = NavConfig {
        max_water_depth: Some(0.5),
        ..river_nav()
    };
    let limited = river_engine("river-legacy", limited, "");
    assert_eq!(grid(&limited, ""), grid(&classed, "wader"));
    assert!(grid(&limited, "") < grid(&plain, ""));
}

#[test]
fn a_deck_over_deep_water_stays_walkable() {
    let deck = format!(
        "  - name: deck
    components:
      Transform:
        translation:
          - {:?}
          - 3.5
          - {:?}
      Collider:
        shape:
          box:
            half_extents:
              - 5.0
              - 0.1
              - 2.0
        body: static
",
        AT[0], CHANNEL[1]
    );
    let engine = river_engine("river-deck", wading_classes(), &deck);
    let wader = floors(&engine, "wader", CHANNEL);
    assert_eq!(wader.len(), 1, "{wader:?}");
    assert!((wader[0] - 3.6).abs() < 1e-3, "{wader:?}");
    assert_eq!(floors(&engine, "walker", CHANNEL).len(), 2);
}
