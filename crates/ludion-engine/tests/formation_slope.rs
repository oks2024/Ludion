//! An arrived block turns about its route anchor on a grade long enough that its rear ranks stand
//! more than one nav step above or below its front.

use std::ops::Deref;
use std::path::{Path, PathBuf};

use ludion_core::ids::EntityId;
use ludion_core::par;
use ludion_engine::{
    Engine, NavConfig, Transform, TransformHierarchy, formation, formation_slot_world,
    formation_step, nav_group_step, nav_steer, nav_update,
};
use ludion_nav::{floor_node, line_node_from};
use ludion_spatial::spatial3d;
use ludion_terrain::HeightGrid;

use crate::formation::block;
use crate::nav::{mover, trace};
use crate::nav_group::{
    assert_frame_on_anchor, formation_state, nav, planar, route, spawn_formed, turn_and_settle,
    walk_until_arrived,
};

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
        source: grade.terrain.yaml
";

/// A uniform 8% rise along `+z`: the image's rows climb evenly from `low` to `high` over 128 m.
const TERRAIN: &str = "\
format: 1
kind: terrain
size:
  - 129
  - 129
spacing: 1.0
heights:
  - op: image
    file: grade.png
    low: 0.0
    high: 10.24
";

const START: [f32; 2] = [0.5, -20.0];
const GOAL: [f32; 2] = [0.5, 20.0];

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

/// A 2 × 129 16-bit grey PNG whose row `r` holds `r / 128` of full scale.
fn ramp_png() -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, 2, 129);
    encoder.set_color(png::ColorType::Grayscale);
    encoder.set_depth(png::BitDepth::Sixteen);
    let data: Vec<u8> = (0..129u32)
        .flat_map(|row| {
            let v = ((row * 65_535) / 128) as u16;
            [v.to_be_bytes(), v.to_be_bytes()].concat()
        })
        .collect();
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(&data).unwrap();
    writer.finish().unwrap();
    bytes
}

fn fixture(name: &str) -> Scratch {
    let dir = std::env::temp_dir().join(format!("ludion-grade-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("grade.terrain.yaml"), TERRAIN).unwrap();
    std::fs::write(dir.join("grade.png"), ramp_png()).unwrap();
    Scratch(dir)
}

fn bake(dir: &Path) -> HeightGrid {
    let doc = ludion_terrain::parse(TERRAIN).expect("a valid terrain");
    ludion_terrain::bake(&doc, &|file| {
        std::fs::read(dir.join(file)).map_err(|e| e.to_string())
    })
    .expect("bakes")
}

fn loaded(dir: &Path) -> Engine {
    let mut engine = Engine::builder()
        .components(formation::register)
        .nav(NavConfig {
            origin: [-64.0, -64.0],
            cell_size: 1.0,
            nx: 128,
            nz: 128,
            y_min: -2.0,
            y_max: 20.0,
            ..NavConfig::default()
        })
        .system(
            "spatial3d_rebuild",
            spatial3d::rebuild::<Transform, TransformHierarchy>,
        )
        .system("nav_update", nav_update)
        .system("nav_group_step", nav_group_step)
        .system("formation_step", formation_step)
        .system("nav_steer", nav_steer)
        .system("mover", mover)
        .project_root(dir.to_path_buf())
        .build()
        .expect("boots");
    engine.load_inline_scene(SCENE).expect("loads");
    engine
}

/// A 5×5 block ordered up the grade, with `facing` to take at its goal.
fn marching_up(dir: &Path, facing: f32) -> (Engine, EntityId, Vec<EntityId>, [f32; 3]) {
    let grid = bake(dir);
    let on_ground = |x: f32, z: f32| [x, grid.sample(x, z).expect("on the grid"), z];
    let rise = on_ground(0.5, 20.0)[1] - on_ground(0.5, 15.0)[1];
    assert!((rise - 0.4).abs() < 0.01, "the grade rises {rise} m in 5 m");
    let mut engine = loaded(dir);
    let goal = on_ground(GOAL[0], GOAL[1]);
    let (unit, members) = spawn_formed(
        engine.world_mut(),
        on_ground(START[0], START[1]),
        block(5),
        serde_json::json!({ "goal": { "at": goal }, "speed": 3.0, "facing_deg": facing }),
        25,
        4.0,
    );
    for &m in &members {
        let t = engine.world_mut().get_mut::<Transform>(m).unwrap().unwrap();
        t.translation = on_ground(t.translation[0], t.translation[2]);
    }
    (engine, unit, members, goal)
}

/// Every slot is reached by walking the grid from the anchor.
fn assert_slots_reached(engine: &Engine, unit: EntityId) {
    let grid = nav(engine).grid().unwrap();
    let anchor = route(engine, unit).anchor;
    let from = floor_node(grid, anchor)
        .or_else(|| grid.node_at(anchor))
        .expect("the anchor stands on a floor");
    for s in 0..formation_state(engine, unit).slots.len() {
        let p = formation_slot_world(engine.world(), unit, s as u32).unwrap();
        assert!(
            line_node_from(grid, from, anchor, p).is_some(),
            "slot {s} at {p:?} is not reached from the anchor {anchor:?}"
        );
    }
}

fn turns_on_the_grade(name: &str, facing: f32) {
    let dir = fixture(name);
    let (mut engine, unit, members, goal) = marching_up(&dir, facing);
    assert!(walk_until_arrived(&mut engine, unit, 3000, |_, _| {}));
    turn_and_settle(&mut engine, unit, &members, |engine| {
        assert_slots_reached(engine, unit);
    });
    let done = route(&engine, unit);
    let state = formation_state(&engine, unit);
    assert_frame_on_anchor(&state, &done);
    assert!(planar(state.origin, done.anchor) < 1e-3);
    assert!(
        planar(done.anchor, goal) < 0.75,
        "the anchor is at {:?}, its goal at {goal:?}",
        done.anchor
    );
    assert_eq!(state.heading_deg, facing);
}

#[test]
fn an_arrived_90_turn_on_a_slope_pivots_on_its_anchor() {
    turns_on_the_grade("quarter", 90.0);
}

#[test]
fn an_arrived_about_face_on_a_slope_pivots_on_its_anchor() {
    turns_on_the_grade("about", 180.0);
}

#[test]
fn slope_turn_traces_the_same_at_1_and_8_threads() {
    let dir = fixture("threads");
    // Through arrival and 300 ticks of the turn.
    let run = || {
        let (mut engine, unit, _, _) = marching_up(&dir, 90.0);
        let mut hashes = Vec::new();
        let mut arrived = 0;
        while arrived < 300 {
            hashes.extend(trace(&mut engine, 1));
            let route = engine
                .world()
                .get::<ludion_engine::components::NavGroupRoute>(unit);
            if route
                .unwrap()
                .is_some_and(|r| r.status == ludion_engine::components::GroupRouteStatus::Arrived)
            {
                arrived += 1;
            }
            assert!(hashes.len() < 3300, "the unit arrives");
        }
        assert_eq!(formation_state(&engine, unit).heading_deg, 90.0);
        hashes
    };
    assert_eq!(par::with_threads(1, run), par::with_threads(8, run));
}
