//! Behavioral proof for the copyable screen-pick example (`crates/ludion/examples/terrain_pick.rs`):
//! the screen centre lands on the river valley's hill, at the height a downward ray finds there.
//!
//! The test compiles the example itself, so it proves the code a game copies.

#[path = "../examples/terrain_pick.rs"]
#[allow(dead_code)]
mod example;

use std::path::{Path, PathBuf};

use example::{HILL_MIN, VIEWPORT, build, pick};
use ludion::prelude::*;

/// The fixture's stamped hill.
const HILL: [f32; 2] = [-200.0, 150.0];
const HILL_RADIUS: f32 = 40.0;

/// A scratch directory, removed on drop so a failing test leaves nothing behind.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn the_screen_centre_picks_the_hill_at_its_height() {
    let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/terrain");
    let dir = std::env::temp_dir().join(format!("ludion-terrain-pick-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let scratch = Scratch(dir);
    let dir = &scratch.0;
    for file in ["river-valley.yaml", "river-valley.terrain.yaml"] {
        std::fs::copy(from.join(file), dir.join(file)).unwrap();
    }
    let mut engine = build(dir).expect("the example builds");
    engine.advance_live();

    let centre = [VIEWPORT.0 as f32 / 2.0, VIEWPORT.1 as f32 / 2.0];
    let hit = pick(&mut engine, centre, VIEWPORT).expect("the centre ray hits");
    let name = engine.world().get::<Name>(hit.entity).unwrap();
    assert_eq!(name.map(|n| n.0.as_str()), Some("valley"));
    let [x, y, z] = hit.point;
    assert!(
        math::hypot(x - HILL[0], z - HILL[1]) <= HILL_RADIUS,
        "{:?}",
        hit.point
    );
    assert!(y > HILL_MIN, "{:?}", hit.point);

    let down = engine
        .world()
        .resource::<PhysicsWorld>()
        .unwrap()
        .ray_cast([x, 100.0, z], [0.0, -1.0, 0.0], 200.0, &QueryFilter::new())
        .unwrap();
    assert!(
        (down[0].point[1] - y).abs() <= 1e-3,
        "{} against {y}",
        down[0].point[1]
    );
}
