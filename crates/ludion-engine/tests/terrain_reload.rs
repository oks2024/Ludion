//! Live reload of the scene's terrain: `asset.reload` of its document or of a file it reads rebuilds
//! the drawn ground, the physics heightfield, the surface cells, the water depth and the nav, and
//! the result equals a cold load of the edited files.

use std::path::{Path, PathBuf};

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::ids::EntityId;
use ludion_ecs::{SystemCtx, World};
use ludion_engine::{
    Engine, EngineBuilder, Nav, NavClass, NavConfig, Transform, move_character, nav_update,
    water_depth_at,
};
use ludion_nav::{NodeId, PathOptions, find_path};
use ludion_physics::{CharacterMotor, PhysicsWorld, QueryFilter};
use ludion_protocol::command::{AssetReloadParams, TerrainSampleParams};
use ludion_protocol::{Command, ResponseBody};

const SOURCE: &str = "ground.terrain.yaml";
const AT: [f32; 3] = [10.0, 2.0, -4.0];

/// A 129-point terrain over a PNG, `noise` metres of noise and a river whose water stands at `level`.
fn document(noise: f32, level: f32) -> String {
    format!(
        "format: 1
kind: terrain
size:
  - 129
  - 129
spacing: 0.5
seed: 3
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
      - {level:?}
heights:
  - op: image
    file: h.png
    low: 1.0
    high: 3.0
  - op: noise
    type: smooth
    scale: 20.0
    height: {noise:?}
  - op: path
    path: river
    mode: cut
    depth: 1.5
layers:
  - name: grass
    material: {{}}
    surface: grass
    rule:
      height:
        min: -100.0
        max: 2.0
  - name: rock
    material: {{}}
    surface: rock
    rule:
      height:
        min: 2.0
        max: 100.0
"
    )
}

fn gray16(side: u32, value: impl Fn(u32, u32) -> u16) -> Vec<u8> {
    let raw: Vec<u8> = (0..side * side)
        .flat_map(|i| value(i % side, i / side).to_be_bytes())
        .collect();
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, side, side);
    encoder.set_color(png::ColorType::Grayscale);
    encoder.set_depth(png::BitDepth::Sixteen);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&raw)
        .unwrap();
    bytes
}

/// A gradient across the map; `tilt` changes its direction so two versions differ.
fn heights_png(tilt: u32) -> Vec<u8> {
    gray16(33, |x, z| ((x * 1500 + z * tilt * 700) % 60000) as u16)
}

fn fresh_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "ludion-terrain-reload-{}-{name}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_version(dir: &Path, noise: f32, level: f32, tilt: u32) {
    std::fs::write(dir.join(SOURCE), document(noise, level)).unwrap();
    std::fs::write(dir.join("h.png"), heights_png(tilt)).unwrap();
}

fn scene() -> String {
    let [x, y, z] = AT;
    format!(
        "format: 1
seed: 5
physics:
  space: free
  surfaces:
    - grass
    - rock
entities:
  - name: ground
    components:
      Transform:
        translation:
          - {x:?}
          - {y:?}
          - {z:?}
      Terrain:
        source: {SOURCE}
        edge_walls: true
"
    )
}

fn nav_config() -> NavConfig {
    let class = |name: &str, max_water_depth: Option<f32>| NavClass {
        name: name.into(),
        max_water_depth,
        ..NavClass::default()
    };
    NavConfig {
        origin: [AT[0] - 12.0, AT[2] - 16.0],
        nx: 24,
        nz: 32,
        y_min: -2.0,
        y_max: 20.0,
        classes: vec![class("wader", Some(0.5)), class("walker", None)],
        ..NavConfig::default()
    }
}

fn builder(dir: &Path) -> EngineBuilder {
    Engine::builder()
        .project_root(dir.to_path_buf())
        .nav(nav_config())
        .system("nav_update", nav_update)
}

fn engine(dir: &Path) -> Engine {
    let mut engine = builder(dir).build().expect("boots");
    engine.load_inline_scene(&scene()).expect("loads");
    engine
}

fn tick(engine: &mut Engine, ticks: usize) {
    for _ in 0..ticks {
        engine.advance_live();
    }
}

fn reload(engine: &mut Engine, path: &str) -> Result<Vec<String>, Diagnostic> {
    match engine
        .execute(Command::AssetReload(AssetReloadParams {
            path: Some(path.to_string()),
        }))?
        .body
    {
        ResponseBody::AssetsReloaded { paths, .. } => Ok(paths),
        other => panic!("expected AssetsReloaded, got {other:?}"),
    }
}

fn physics(engine: &Engine) -> &PhysicsWorld {
    engine.world().resource::<PhysicsWorld>().expect("physics")
}

fn digest(engine: &Engine) -> Option<u64> {
    physics(engine).terrain_digest()
}

/// What the world shows of the terrain: ray heights and surfaces, water depths and nav.
fn observe(engine: &Engine) -> String {
    let physics = physics(engine);
    let mut seen = String::new();
    for (x, z) in [
        (-20.0, -20.0),
        (0.0, -9.0),
        (0.5, 10.5),
        (8.0, -6.0),
        (25.0, 20.0),
    ] {
        let (x, z) = (AT[0] + x, AT[2] + z);
        let hit = physics
            .ray_cast([x, 60.0, z], [0.0, -1.0, 0.0], 100.0, &QueryFilter::new())
            .unwrap()
            .remove(0);
        let surface = hit.surface.and_then(|id| physics.surface_name(id));
        seen += &format!(
            "{x},{z}: y {:?} surface {surface:?} water {:?}\n",
            hit.point[1],
            water_depth_at(engine.world(), x, z)
        );
    }
    let nav = engine.world().resource::<Nav>().unwrap();
    for class in ["wader", "walker"] {
        let grid = nav.grid_for(class).expect("the grid is built");
        let node = |x: f32, z: f32| {
            let (i, j) = grid
                .cell_of([AT[0] + x, 0.0, AT[2] + z])
                .expect("on the grid");
            grid.column_nodes(i, j).next().map(NodeId)
        };
        seen += &format!("{class}: {} nodes\n", grid.node_count());
        if let (Some(from), Some(to)) = (node(-8.0, -12.0), node(8.0, 12.0)) {
            let path = find_path(grid, from, to, &PathOptions::default());
            let ids: Vec<u32> = path.nodes.iter().map(|n| n.0).collect();
            seen += &format!("{class}: {:?} {ids:?}\n", path.status);
        }
    }
    seen
}

#[test]
fn a_reload_equals_a_cold_load_of_the_edited_files() {
    let dir = fresh_dir("cold-a");
    write_version(&dir, 0.4, 3.0, 1);
    let mut live = engine(&dir);
    tick(&mut live, 3);
    let v1 = digest(&live).expect("a terrain body");
    let seen_v1 = observe(&live);

    write_version(&dir, 0.9, 3.5, 3);
    assert_eq!(reload(&mut live, SOURCE).unwrap(), [SOURCE]);
    assert_eq!(reload(&mut live, "h.png").unwrap(), ["h.png"]);
    tick(&mut live, 3);

    let cold_dir = fresh_dir("cold-b");
    write_version(&cold_dir, 0.9, 3.5, 3);
    let mut cold = engine(&cold_dir);
    tick(&mut cold, 6);

    assert_ne!(digest(&live), Some(v1), "the reload rebuilt the body");
    assert_ne!(observe(&live), seen_v1);
    assert_eq!(digest(&live), digest(&cold));
    assert_eq!(observe(&live), observe(&cold));
    assert_eq!(live.world_hash().unwrap(), cold.world_hash().unwrap());
}

#[test]
fn a_png_only_edit_rebuilds_and_an_unrelated_file_does_not() {
    let dir = fresh_dir("png");
    write_version(&dir, 0.4, 3.0, 1);
    let mut live = engine(&dir);
    tick(&mut live, 3);
    let before = digest(&live);

    assert!(reload(&mut live, "other/unrelated.png").unwrap().is_empty());
    assert!(reload(&mut live, "notes.yaml").unwrap().is_empty());
    tick(&mut live, 1);
    assert_eq!(digest(&live), before);

    std::fs::write(dir.join("h.png"), heights_png(5)).unwrap();
    assert_eq!(reload(&mut live, "h.png").unwrap(), ["h.png"]);
    tick(&mut live, 3);
    assert_ne!(digest(&live), before);
}

#[test]
fn a_bad_edit_keeps_the_last_good_terrain_and_fixing_it_reloads() {
    let dir = fresh_dir("bad");
    write_version(&dir, 0.4, 3.0, 1);
    let mut live = engine(&dir);
    tick(&mut live, 3);
    let before = digest(&live);
    let seen = observe(&live);

    std::fs::write(
        dir.join(SOURCE),
        "format: 1\nkind: terrain\nsize: nonsense\n",
    )
    .unwrap();
    let error = reload(&mut live, SOURCE).expect_err("a broken document is refused");
    assert_eq!(error.code, code::TERRAIN_UNAVAILABLE);
    tick(&mut live, 3);
    assert_eq!(digest(&live), before);
    assert_eq!(observe(&live), seen);

    std::fs::write(dir.join(SOURCE), document(0.9, 3.5)).unwrap();
    assert_eq!(reload(&mut live, SOURCE).unwrap(), [SOURCE]);
    tick(&mut live, 3);
    assert_ne!(digest(&live), before);
}

#[test]
fn a_reload_that_changes_the_terrain_is_refused_while_recording() {
    let dir = fresh_dir("recording");
    write_version(&dir, 0.4, 3.0, 1);
    let mut live = engine(&dir);
    live.set_recording(std::io::sink()).unwrap();

    write_version(&dir, 0.9, 3.5, 3);
    let error = reload(&mut live, SOURCE).expect_err("refused while recording");
    assert_eq!(error.code, code::TERRAIN_RELOAD_RECORDING);
    assert!(
        error.message.contains("while recording"),
        "{}",
        error.message
    );
    tick(&mut live, 3);

    let cold_dir = fresh_dir("recording-cold");
    write_version(&cold_dir, 0.4, 3.0, 1);
    let mut cold = engine(&cold_dir);
    tick(&mut cold, 3);
    assert_eq!(digest(&live), digest(&cold), "the old terrain stays");
    assert!(digest(&live).is_some());
}

#[test]
fn a_terrain_missing_its_png_comes_up_after_the_png_is_written_and_reloaded() {
    let dir = fresh_dir("missing");
    std::fs::write(dir.join(SOURCE), document(0.4, 3.0)).unwrap();
    let mut live = engine(&dir);
    tick(&mut live, 3);
    assert_eq!(digest(&live), None, "no body without its map");

    std::fs::write(dir.join("h.png"), heights_png(1)).unwrap();
    assert_eq!(reload(&mut live, "h.png").unwrap(), ["h.png"]);
    tick(&mut live, 3);
    assert!(digest(&live).is_some());

    let cold_dir = fresh_dir("missing-cold");
    write_version(&cold_dir, 0.4, 3.0, 1);
    let mut cold = engine(&cold_dir);
    tick(&mut cold, 6);
    assert_eq!(digest(&live), digest(&cold));
    assert_eq!(observe(&live), observe(&cold));
}

/// The v2 files with a deeper river cut: the water depth over a flat river is its cut depth.
fn write_deeper(dir: &Path) {
    write_version(dir, 0.9, 3.5, 3);
    std::fs::write(dir.join(SOURCE), deeper_document()).unwrap();
}

fn deeper_document() -> String {
    document(0.9, 3.5).replace("depth: 1.5", "depth: 2.0")
}

/// A point in the river, in world space.
const FORD: [f32; 2] = [AT[0] + 0.5, AT[2] + 10.5];

fn sample(engine: &mut Engine, [x, z]: [f32; 2]) -> Result<ResponseBody, Diagnostic> {
    engine
        .execute(Command::TerrainSample(TerrainSampleParams { x, z }))
        .map(|answer| answer.body)
}

#[test]
fn water_and_sample_reads_match_a_cold_load_before_any_tick() {
    let dir = fresh_dir("reads");
    write_version(&dir, 0.4, 3.0, 1);
    let mut live = engine(&dir);
    tick(&mut live, 3);
    let v1 = water_depth_at(live.world(), FORD[0], FORD[1]);
    write_deeper(&dir);
    reload(&mut live, SOURCE).unwrap();

    let cold_dir = fresh_dir("reads-cold");
    write_deeper(&cold_dir);
    let mut cold = engine(&cold_dir);

    let depth = water_depth_at(live.world(), FORD[0], FORD[1]);
    assert!(depth > 0.0);
    assert_ne!(depth, v1);
    assert_eq!(depth, water_depth_at(cold.world(), FORD[0], FORD[1]));
    assert_eq!(
        format!("{:?}", sample(&mut live, FORD).unwrap()),
        format!("{:?}", sample(&mut cold, FORD).unwrap())
    );
}

fn wade(world: &mut World, _ctx: &SystemCtx) {
    let hero = world
        .query_ids::<(&CharacterMotor,)>()
        .next()
        .map(|(entity, _)| entity);
    if let Some(hero) = hero {
        let _ = move_character(world, hero, [0.0, -0.1, 0.02]);
    }
}

#[test]
fn a_motor_wading_after_a_reload_hashes_as_after_a_cold_load() {
    let png = heights_png(3);
    let document_v2 = ludion_terrain::parse(&deeper_document()).unwrap();
    let grid = ludion_terrain::bake(&document_v2, &|_| Ok(png.clone())).unwrap();
    let feet = AT[1] + grid.sample(FORD[0] - AT[0], FORD[1] - AT[2]).unwrap() + 0.05;
    let scene = scene()
        + &format!(
            "  - name: hero
    components:
      Transform:
        translation:
          - {:?}
          - {feet:?}
          - {:?}
      CharacterMotor:
        radius: 0.28
        height: 0.9
",
            FORD[0], FORD[1]
        );
    let wading = |dir: &Path| {
        let mut engine = builder(dir).system("wade", wade).build().expect("boots");
        engine.load_inline_scene(&scene).expect("loads");
        engine
    };

    let dir = fresh_dir("wade");
    write_version(&dir, 0.4, 3.0, 1);
    let mut live = wading(&dir);
    let v1 = water_depth_at(live.world(), FORD[0], FORD[1]);
    write_deeper(&dir);
    reload(&mut live, SOURCE).unwrap();
    reload(&mut live, "h.png").unwrap();
    tick(&mut live, 30);

    let cold_dir = fresh_dir("wade-cold");
    write_deeper(&cold_dir);
    let mut cold = wading(&cold_dir);
    tick(&mut cold, 30);

    let hero = EntityId::new(1, 0);
    let at = |engine: &Engine| {
        let transform = engine.world().get::<Transform>(hero).unwrap();
        transform.expect("the motor").translation
    };
    assert_eq!(at(&live), at(&cold));
    let [x, _, z] = at(&live);
    let depth = water_depth_at(live.world(), x, z);
    assert!(depth > 0.0 && depth != v1, "{depth} {v1}");
    assert_eq!(depth, water_depth_at(cold.world(), x, z));
    assert_eq!(live.world_hash().unwrap(), cold.world_hash().unwrap());
}

/// The v1 document with its noise masked by `mask.png`.
fn masked_document() -> String {
    document(0.4, 3.0).replace(
        "  - op: noise\n",
        "  - op: noise\n    mask:\n      image: mask.png\n",
    )
}

fn write_mask(dir: &Path) {
    std::fs::write(dir.join("mask.png"), gray16(33, |x, _| (x * 1900) as u16)).unwrap();
}

fn cold_masked(name: &str) -> Engine {
    let dir = fresh_dir(name);
    write_version(&dir, 0.4, 3.0, 1);
    write_mask(&dir);
    std::fs::write(dir.join(SOURCE), masked_document()).unwrap();
    let mut cold = engine(&dir);
    tick(&mut cold, 6);
    cold
}

#[test]
fn a_file_only_a_failed_edit_names_triggers_the_reload() {
    let dir = fresh_dir("doc-first");
    write_version(&dir, 0.4, 3.0, 1);
    let mut live = engine(&dir);
    tick(&mut live, 3);
    let before = digest(&live);
    let hash = live.world_hash().unwrap();

    std::fs::write(dir.join(SOURCE), masked_document()).unwrap();
    let error = reload(&mut live, SOURCE).expect_err("the mask is missing");
    assert_eq!(error.code, code::TERRAIN_UNAVAILABLE);
    assert_eq!(digest(&live), before);
    assert_eq!(live.world_hash().unwrap(), hash, "never hashed");

    write_mask(&dir);
    assert_eq!(reload(&mut live, "mask.png").unwrap(), ["mask.png"]);
    tick(&mut live, 3);
    assert_ne!(digest(&live), before);
    assert_eq!(digest(&live), digest(&cold_masked("doc-first-cold")));
}

#[test]
fn a_file_written_before_the_document_names_it_loads_with_the_document() {
    let dir = fresh_dir("file-first");
    write_version(&dir, 0.4, 3.0, 1);
    let mut live = engine(&dir);
    tick(&mut live, 3);
    let before = digest(&live);

    write_mask(&dir);
    assert!(reload(&mut live, "mask.png").unwrap().is_empty());
    std::fs::write(dir.join(SOURCE), masked_document()).unwrap();
    assert_eq!(reload(&mut live, SOURCE).unwrap(), [SOURCE]);
    tick(&mut live, 3);
    assert_ne!(digest(&live), before);
    assert_eq!(digest(&live), digest(&cold_masked("file-first-cold")));
}

#[test]
fn sampling_a_terrain_that_failed_to_load_is_l1781() {
    let dir = fresh_dir("sample-failed");
    std::fs::write(dir.join(SOURCE), document(0.4, 3.0)).unwrap();
    let mut live = engine(&dir);
    for ticks in [0, 3] {
        tick(&mut live, ticks);
        let error = sample(&mut live, FORD).expect_err("no terrain loaded");
        assert_eq!(error.code, code::TERRAIN_UNAVAILABLE);
    }
}
