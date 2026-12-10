//! Navigation on a 1 km terrain: what the grid costs to build and what 100-member units cost to
//! walk, on two scenes through one code path.
//!
//! - **gallery** (`examples/gallery/terrain-valley.yaml`, 1025 x 1025 at 1 m): four units, two a
//!   bank, cross the river. The default nav class has no water limit, so they wade the bed (the scene
//!   has no bridge). Its report is checked against `budgets/pinned-<box>-terrain-nav.toml` when the
//!   platform is pinned and the file exists.
//! - **river-valley** (`examples/terrain/river-valley.yaml`, 513 x 513 at 2 m): one unit a bank under
//!   a 0.5 m water limit, so the deep channel is dropped and the bridge deck carries them, which is
//!   asserted. Reported only: no budget.
//!
//! Each scene measures the cold first build (grid only, and with the units' coarse layer), the full
//! and region rebuilds, the node count, and a `profile_engine` report of the walking units. The
//! gallery's cold builds are asserted under `COLD_BUILD_LIMIT_MS` in release. Prints a table and
//! writes `target/terrain-nav-bench-<os>.json`. Ignored by default; run it explicitly, in release,
//! on an idle pinned machine. `profile_engine` also renders the scene, so it needs a GPU and skips
//! without one:
//!
//! ```text
//! cargo test -p ludion-engine --release --test it -- terrain_nav_bench::needs_gpu_terrain_nav_bench --ignored --nocapture
//! ```
//!
//! The wall-clock spans are observation-only and never feed sim state.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ludion_ai::{Group, GroupMember};
use ludion_core::ids::EntityId;
use ludion_core::math::{atan2, hypot};
use ludion_core::par;
use ludion_ecs::{SystemCtx, World};
use ludion_engine::components::{
    FormationBlock, FormationLayout, GroupRouteStatus, NavGroup, NavGroupRoute,
};
use ludion_engine::{
    Engine, EngineBuilder, Nav, NavConfig, ProfileReport, Transform, TransformHierarchy,
    check_budget, formation, formation_step, nav_group_step, nav_steer, nav_update, profile_engine,
};
use ludion_spatial::{Body, Collider, Shape, SpatialVolume, spatial3d};
use ludion_terrain::HeightGrid;
use serde_json::{Value, json};

use crate::bench_rows::platform_budget;
use crate::crowd_bench::adapter;
use crate::formation::{SPACING, formation_of};
use crate::nav::mover;
use crate::nav_group::member_agent;

const LOAD_RUNS: usize = 3;
const FULL_SAMPLES: usize = 3;
const REGION_SAMPLES: usize = 10;
const PROFILE_FRAMES: u64 = 600;
const PROFILE_WARMUP: u64 = 60;
/// `Plan/terrain.md` wave T2c: a nav build over this calls for tiled building.
const COLD_BUILD_LIMIT_MS: f64 = 2000.0;
const MEMBERS: u32 = 100;
const FILES: u32 = 10;
const SYSTEMS: [&str; 4] = [
    "nav_update",
    "nav_group_step",
    "formation_step",
    "nav_steer",
];

/// River-valley's deck: `x` within `DECK_HALF_X`, `z` within `DECK_Z`, above its water.
const DECK_HALF_X: f32 = 20.0;
const DECK_Z: [f32; 2] = [-44.0, -36.0];
const DECK_WATER: f32 = 2.0;
/// How long a unit that is not yet on the deck after the profile may take to get there.
const DECK_TICKS: usize = 3000;

#[allow(clippy::disallowed_methods)]
fn now() -> Instant {
    Instant::now()
}

#[allow(clippy::disallowed_methods)]
fn lap(start: Instant) -> Duration {
    start.elapsed()
}

fn median(samples: &[f64]) -> f64 {
    let mut s = samples.to_vec();
    s.sort_unstable_by(f64::total_cmp);
    let mid = s.len() / 2;
    if s.len() % 2 == 1 {
        s[mid]
    } else {
        (s[mid - 1] + s[mid]) / 2.0
    }
}

type Laps = Arc<Mutex<Vec<Duration>>>;

fn timed(
    laps: &Laps,
    system: impl Fn(&mut World, &SystemCtx) + Send + Sync + 'static,
) -> impl Fn(&mut World, &SystemCtx) + Send + Sync + 'static {
    let laps = Arc::clone(laps);
    move |world, ctx| {
        let t = now();
        system(world, ctx);
        laps.lock().unwrap().push(lap(t));
    }
}

fn last_ms(laps: &Laps) -> f64 {
    laps.lock().unwrap().last().unwrap().as_secs_f64() * 1_000.0
}

struct Placement {
    start: [f32; 2],
    goal: [f32; 2],
    side: u32,
}

/// One measured scene. The `Terrain` entity sits at the origin.
struct Fixture {
    name: &'static str,
    /// Repo-relative; `scene_file` and `terrain_files` are relative to it.
    scene_dir: &'static str,
    scene_file: &'static str,
    /// The recipe first.
    terrain_files: &'static [&'static str],
    nav: NavConfig,
    placements: Vec<Placement>,
    /// Where the region rebuild's block drops, on a hill.
    block: [f32; 2],
    /// Assert that a unit's members cross on the bridge deck.
    deck: bool,
}

/// The nav window over a 1024 m terrain centred on the origin.
fn window(y_min: f32, y_max: f32, max_water_depth: Option<f32>) -> NavConfig {
    NavConfig {
        origin: [-512.0, -512.0],
        cell_size: 1.0,
        nx: 1024,
        nz: 1024,
        y_min,
        y_max,
        max_water_depth,
        ..NavConfig::default()
    }
}

fn gallery() -> Fixture {
    let unit = |start, goal, side| Placement { start, goal, side };
    Fixture {
        name: "gallery",
        scene_dir: "examples/gallery",
        scene_file: "terrain-valley.yaml",
        terrain_files: &["terrain/valley.terrain.yaml"],
        // Heights 3.27..91.54 m (`ludion terrain check`).
        nav: window(1.0, 94.0, None),
        placements: vec![
            unit([-40.0, -192.0], [255.0, -192.0], 0),
            unit([-30.0, 128.0], [279.0, 128.0], 0),
            unit([-12.0, -96.0], [-312.0, -96.0], 1),
            unit([-10.0, 320.0], [-310.0, 320.0], 1),
        ],
        block: [-190.0, 40.0],
        deck: false,
    }
}

fn river_valley() -> Fixture {
    Fixture {
        name: "river-valley",
        scene_dir: "examples/terrain",
        scene_file: "river-valley.yaml",
        terrain_files: &["river-valley.terrain.yaml"],
        // Heights -0.50..43.23 m (`ludion terrain check`); the deck's top is 2.55 m.
        nav: window(-2.5, 45.5, Some(0.5)),
        placements: vec![
            Placement {
                start: [-40.0, -40.0],
                goal: [200.0, -40.0],
                side: 0,
            },
            Placement {
                start: [60.0, -40.0],
                goal: [-200.0, -40.0],
                side: 1,
            },
        ],
        block: [-200.0, 150.0],
        deck: true,
    }
}

/// A scratch copy of a fixture, the project root the bake cache writes under; removed on drop.
struct Scratch(PathBuf);

impl Scratch {
    fn new(fixture: &Fixture) -> Self {
        let from = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(fixture.scene_dir);
        let dir = std::env::temp_dir().join(format!(
            "ludion-terrain-nav-{}-{}",
            std::process::id(),
            fixture.name
        ));
        let _ = std::fs::remove_dir_all(&dir);
        for file in std::iter::once(&fixture.scene_file).chain(fixture.terrain_files) {
            let to = dir.join(file);
            std::fs::create_dir_all(to.parent().unwrap()).unwrap();
            std::fs::copy(from.join(file), to).unwrap();
        }
        Scratch(dir)
    }

    fn bake(&self, fixture: &Fixture) -> HeightGrid {
        let recipe = self.0.join(fixture.terrain_files[0]);
        let text = std::fs::read_to_string(&recipe).unwrap();
        let doc = ludion_terrain::parse(&text).expect("a valid terrain");
        let base = recipe.parent().unwrap();
        ludion_terrain::bake(&doc, &|file| {
            std::fs::read(base.join(file)).map_err(|e| format!("{file}: {e}"))
        })
        .expect("bakes")
    }

    /// The fixture's scene in an engine rooted here; nothing has ticked yet.
    fn load(&self, fixture: &Fixture, builder: EngineBuilder) -> Engine {
        let scene = std::fs::read_to_string(self.0.join(fixture.scene_file)).unwrap();
        let mut engine = builder.project_root(self.0.clone()).build().expect("boots");
        engine.load_inline_scene(&scene).expect("loads");
        engine
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn ground(grid: &HeightGrid, [x, z]: [f32; 2]) -> [f32; 3] {
    [x, grid.sample(x, z).expect("on the grid"), z]
}

fn rebuilds(engine: &Engine) -> u64 {
    engine.world().resource::<Nav>().unwrap().rebuilds()
}

/// The `nav_update` lap of the first tick that builds the grid.
fn cold_build(engine: &mut Engine, laps: &Laps) -> f64 {
    for _ in 0..3 {
        let before = rebuilds(engine);
        engine.advance_live();
        if rebuilds(engine) > before {
            return last_ms(laps);
        }
    }
    panic!("the first build ran within 3 ticks");
}

fn spawn_at(world: &mut World, at: [f32; 3]) -> EntityId {
    let id = world.spawn();
    let transform = Transform {
        translation: at,
        ..Transform::default()
    };
    world.insert(id, transform).unwrap();
    id
}

fn add_block(engine: &mut Engine, at: [f32; 3]) -> EntityId {
    let world = engine.world_mut();
    let id = spawn_at(world, at);
    let collider = Collider {
        shape: Shape::Box {
            half_extents: [0.5, 1.5, 4.0],
        },
        body: Body::new_static(),
        layer: None,
        sensor: false,
    };
    world.insert(id, collider).unwrap();
    id
}

struct Build {
    cold_ms: f64,
    full_ms: f64,
    region_ms: f64,
    nodes: usize,
}

/// The grid-only arm: `LOAD_RUNS` cold builds, then full and region rebuilds on the last engine.
fn build_arm(fixture: &Fixture, scratch: &Scratch, heights: &HeightGrid) -> Build {
    let mut cold = Vec::new();
    let mut last = None;
    for _ in 0..LOAD_RUNS {
        let laps = Laps::default();
        let builder = Engine::builder()
            .nav(fixture.nav.clone())
            .system("nav_update", timed(&laps, nav_update));
        let mut engine = scratch.load(fixture, builder);
        cold.push(cold_build(&mut engine, &laps));
        last = Some((engine, laps));
    }
    let (mut engine, laps) = last.unwrap();

    let mut full = Vec::new();
    for _ in 0..FULL_SAMPLES {
        engine
            .world_mut()
            .resource_mut::<Nav>()
            .unwrap()
            .request_full_rebuild();
        let before = rebuilds(&engine);
        engine.advance_live();
        assert!(rebuilds(&engine) > before, "the full rebuild ran");
        full.push(last_ms(&laps));
    }

    let mut at = ground(heights, fixture.block);
    at[1] += 1.5;
    let mut region = Vec::new();
    let mut block: Option<EntityId> = None;
    for _ in 0..REGION_SAMPLES {
        match block.take() {
            Some(id) => engine.world_mut().despawn(id).unwrap(),
            None => block = Some(add_block(&mut engine, at)),
        }
        for _ in 0..2 {
            let before = rebuilds(&engine);
            engine.advance_live();
            if rebuilds(&engine) > before {
                region.push(last_ms(&laps));
            }
        }
    }
    assert!(!region.is_empty(), "the block edits triggered rebuilds");
    if let Some(id) = block {
        engine.world_mut().despawn(id).unwrap();
    }
    for _ in 0..2 {
        engine.advance_live();
    }
    let nav = engine.world().resource::<Nav>().unwrap();
    Build {
        cold_ms: median(&cold),
        full_ms: median(&full),
        region_ms: median(&region),
        nodes: nav.grid().expect("the grid is built").node_count(),
    }
}

/// A 100-member block at `p.start` on the ground, its ranks behind it, bound for `p.goal`.
fn spawn_unit(world: &mut World, heights: &HeightGrid, p: &Placement) -> (EntityId, Vec<EntityId>) {
    let unit = spawn_at(world, ground(heights, p.start));
    world.insert(unit, Group::default()).unwrap();
    let mut f = formation_of(FormationLayout::Block(FormationBlock { files: FILES }));
    f.fill.hold_s = 4.0;
    let d = [p.goal[0] - p.start[0], p.goal[1] - p.start[1]];
    // The slots face the goal from the first tick, so the spawned block already stands on them.
    f.facing_deg = atan2(d[0], d[1]).to_degrees();
    world.insert(unit, f).unwrap();
    let group = json!({
        "goal": { "at": ground(heights, p.goal) },
        "speed": 3.0,
        "side": p.side,
    });
    world
        .insert(unit, serde_json::from_value::<NavGroup>(group).unwrap())
        .unwrap();
    let len = hypot(d[0], d[1]);
    let ahead = [d[0] / len, d[1] / len];
    let centre = 0.5 * (FILES - 1) as f32;
    let members = (0..MEMBERS)
        .map(|i| {
            let file = ((i % FILES) as f32 - centre) * SPACING[0];
            let back = (i / FILES) as f32 * SPACING[1];
            let at = [
                p.start[0] + ahead[1] * file - ahead[0] * back,
                p.start[1] - ahead[0] * file - ahead[1] * back,
            ];
            let id = spawn_at(world, ground(heights, at));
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
    (unit, members)
}

struct Units {
    cold_ms: f64,
    report: ProfileReport,
}

fn on_deck(engine: &Engine, members: &[EntityId]) -> bool {
    members.iter().any(|&m| {
        let [x, y, z] = engine
            .world()
            .get::<Transform>(m)
            .unwrap()
            .unwrap()
            .translation;
        x.abs() <= DECK_HALF_X && (DECK_Z[0]..=DECK_Z[1]).contains(&z) && y > DECK_WATER
    })
}

/// The units arm: the cold build with groups in the world, then the profile of the walking units.
fn units_arm(fixture: &Fixture, scratch: &Scratch, heights: &HeightGrid) -> Units {
    let laps = Laps::default();
    let builder = Engine::builder()
        .components(formation::register)
        .nav(fixture.nav.clone())
        .system(
            "spatial3d_rebuild",
            spatial3d::rebuild::<Transform, TransformHierarchy>,
        )
        .system("nav_update", timed(&laps, nav_update))
        .system("nav_group_step", nav_group_step)
        .system("formation_step", formation_step)
        .system("nav_steer", nav_steer)
        .system("mover", mover);
    let mut engine = scratch.load(fixture, builder);
    let world = engine.world_mut();
    let (units, members): (Vec<_>, Vec<_>) = fixture
        .placements
        .iter()
        .map(|p| spawn_unit(world, heights, p))
        .unzip();
    let cold_ms = cold_build(&mut engine, &laps);
    let grid = engine
        .world()
        .resource::<Nav>()
        .unwrap()
        .grid()
        .expect("the grid is built");
    for p in &fixture.placements {
        for end in [p.start, p.goal] {
            assert!(
                grid.node_at(ground(heights, end)).is_some(),
                "{}: no nav node at {end:?}",
                fixture.name
            );
        }
    }
    let routed = |engine: &Engine| {
        units
            .iter()
            .all(|&u| engine.world().get::<NavGroupRoute>(u).unwrap().is_some())
    };
    for _ in 0..10 {
        if routed(&engine) {
            break;
        }
        engine.advance_live();
    }
    assert!(routed(&engine), "every unit has a route within 10 ticks");

    let report = profile_engine(
        &mut engine,
        format!("terrain-nav-{}", fixture.name),
        PROFILE_FRAMES,
        PROFILE_WARMUP,
    )
    .expect("profiles the units");

    let status: Vec<GroupRouteStatus> = units
        .iter()
        .map(|&u| {
            engine
                .world()
                .get::<NavGroupRoute>(u)
                .unwrap()
                .unwrap()
                .status
        })
        .collect();
    println!(
        "  {}: route status after the profile {status:?}",
        fixture.name
    );
    assert!(
        status.contains(&GroupRouteStatus::Following),
        "{}: the measured ticks are not walking ticks: {status:?}",
        fixture.name
    );
    assert!(
        !status.contains(&GroupRouteStatus::Unreachable),
        "{}: a unit has no route: {status:?}",
        fixture.name
    );
    if fixture.deck {
        let crossed = (0..DECK_TICKS).any(|_| {
            if members.iter().any(|unit| on_deck(&engine, unit)) {
                return true;
            }
            engine.advance_live();
            false
        });
        assert!(crossed, "{}: no member took the deck", fixture.name);
    }
    Units { cold_ms, report }
}

/// A system's median and maximum, in milliseconds.
fn system_row(report: &ProfileReport, name: &str) -> (f64, f64) {
    report
        .sim
        .systems
        .iter()
        .find(|s| s.name == name)
        .map(|s| (s.median_ms, s.tail.as_ref().map_or(0.0, |t| t.max_ms)))
        .unwrap_or_else(|| panic!("the report times {name}"))
}

fn measure(fixture: &Fixture) -> (Build, Units, Value) {
    let scratch = Scratch::new(fixture);
    let heights = scratch.bake(fixture);
    let build = build_arm(fixture, &scratch, &heights);
    let units = units_arm(fixture, &scratch, &heights);

    println!(
        "  {} ({} units of {MEMBERS})",
        fixture.name,
        fixture.placements.len()
    );
    for (label, ms) in [
        ("cold build, grid only", build.cold_ms),
        ("cold build, with units", units.cold_ms),
        ("full rebuild median", build.full_ms),
        ("region rebuild median", build.region_ms),
    ] {
        println!("    {label:<36} {ms:>9.3} ms");
    }
    println!("    {:<36} {:>9}", "nav nodes", build.nodes);
    let mut systems = serde_json::Map::new();
    for name in SYSTEMS {
        let (median, max) = system_row(&units.report, name);
        println!("    {name:<36} median {median:>8.3}  max {max:>8.3} ms");
        systems.insert(name.into(), json!({ "median_ms": median, "max_ms": max }));
    }
    let frame = units.report.sim.frame_total_median_ms;
    println!("    {:<36} median {frame:>8.3} ms", "frame total (sim)");

    let json = json!({
        "cold_grid_only_ms": build.cold_ms,
        "cold_with_units_ms": units.cold_ms,
        "full_rebuild_ms": build.full_ms,
        "region_rebuild_ms": build.region_ms,
        "nodes": build.nodes,
        "units": fixture.placements.len(),
        "members": MEMBERS,
        "systems": systems,
        "frame_total_median_ms": frame,
        "report": units.report,
    });
    (build, units, json)
}

/// The report against the host's `pinned-<box>-terrain-nav.toml`, when one applies; what is over it.
fn budget_gate(report: &ProfileReport) -> Vec<String> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../budgets");
    let Ok(platform) = ludion_testkit::platform_dir() else {
        println!("  no pinned platform here; the terrain-nav budget check is skipped");
        return Vec::new();
    };
    let Some(budget) = platform_budget(&dir, platform, "terrain-nav") else {
        println!("  no terrain-nav budget for {platform}; the budget check is skipped");
        return Vec::new();
    };
    assert_eq!(
        report.sim.threads, budget.threads,
        "the terrain-nav budget was calibrated at another thread count (L4020)"
    );
    let over = check_budget(report, &budget);
    if over.is_empty() {
        println!("  terrain-nav budget: pass");
        return Vec::new();
    }
    over.iter()
        .map(|d| format!("over the terrain-nav budget: {}: {}", d.code, d.message))
        .collect()
}

#[test]
#[ignore = "release-mode benchmark; run explicitly"]
fn needs_gpu_terrain_nav_bench() {
    let adapter = match adapter() {
        Ok(adapter) => adapter,
        Err(d) if ludion_core::require_gpu::is_no_adapter(std::slice::from_ref(&d)) => {
            eprintln!("SKIPPED terrain_nav_bench: no GPU adapter");
            return;
        }
        Err(d) => panic!("renderer init failed: {d:?}"),
    };
    let release = !cfg!(debug_assertions);
    let threads = par::threads();
    println!(
        "terrain nav bench: {}, {threads} threads, {}",
        adapter["name"].as_str().unwrap_or_default(),
        if release { "release" } else { "debug" }
    );
    let (build, units, gallery_json) = measure(&gallery());
    let (_, _, river_json) = measure(&river_valley());

    let os = std::env::consts::OS;
    let json = json!({
        "os": os,
        "adapter": adapter,
        "build": if release { "release" } else { "debug" },
        "threads": threads,
        "gallery": gallery_json,
        "river_valley": river_json,
    });
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target")
        .join(format!("terrain-nav-bench-{os}.json"));
    std::fs::write(
        &path,
        serde_json::to_string_pretty(&json).expect("serializes"),
    )
    .expect("writes the bench report");
    println!("  wrote {}", path.display());

    let mut breaches = Vec::new();
    if release {
        for (label, ms) in [("grid only", build.cold_ms), ("with units", units.cold_ms)] {
            if ms > COLD_BUILD_LIMIT_MS {
                breaches.push(format!(
                    "cold build ({label}) {ms:.0} ms over {COLD_BUILD_LIMIT_MS} ms"
                ));
            }
        }
    }
    breaches.extend(budget_gate(&units.report));
    assert!(breaches.is_empty(), "{}", breaches.join("; "));
}
