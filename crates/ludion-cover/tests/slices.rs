//! Only the heights that serve a floor are sliced.

#[allow(dead_code)]
mod common;

use std::sync::Mutex;

use common::{Local, Scene, Thing, V, ground};
use ludion_core::math::tan;
use ludion_cover::{
    CoverConfig, CoverSolid, CoverWorld, Ground, SLICE_STEP, SideSegment, SolidSource, Unit,
    all_runs, reach, unit_runs, units,
};
use ludion_spatial::Shape;

/// A scene that records the heights it is sliced at.
struct Counting<'s> {
    scene: &'s Scene,
    heights: Mutex<Vec<f32>>,
}

struct Counted<'a> {
    local: Local<'a>,
    heights: &'a Mutex<Vec<f32>>,
    origin: f32,
}

impl CoverWorld for Counting<'_> {
    type Local<'a>
        = Counted<'a>
    where
        Self: 'a;
    fn solids(&self) -> &[CoverSolid] {
        self.scene.solids()
    }
    fn local(&self, origin: V, picks: &[usize]) -> Counted<'_> {
        Counted {
            local: self.scene.local(origin, picks),
            heights: &self.heights,
            origin: origin[1],
        }
    }
    fn side_cells(&self, solid: usize, max_tilt_deg: f32) -> Option<Vec<[i32; 2]>> {
        self.scene.side_cells(solid, max_tilt_deg)
    }
}

impl SolidSource for Counted<'_> {
    fn solid_count(&self) -> usize {
        self.local.solid_count()
    }
    fn solid(&self, index: usize) -> CoverSolid {
        self.local.solid(index)
    }
    fn slice(
        &self,
        index: usize,
        height: f32,
        min: [f32; 2],
        max: [f32; 2],
        out: &mut Vec<SideSegment>,
    ) {
        self.heights.lock().unwrap().push(self.origin + height);
        self.local.slice(index, height, min, max, out);
    }
    fn floor_heights(&self, min: V, max: V, slope: f32, out: &mut Vec<[f32; 2]>) {
        self.local.floor_heights(min, max, slope, out);
    }
    fn floor_below(&self, point: V, max_drop: f32) -> Option<Ground> {
        self.local.floor_below(point, max_drop)
    }
    fn body_fits(&self, feet: V, radius: f32, height: f32) -> bool {
        self.local.body_fits(feet, radius, height)
    }
    fn blocked_heights(
        &self,
        from: [f32; 2],
        to: [f32; 2],
        low: f32,
        high: f32,
        out: &mut Vec<[f32; 2]>,
    ) {
        self.local.blocked_heights(from, to, low, high, out);
    }
}

fn sliced(scene: &Scene, unit: Unit) -> (Vec<f32>, usize) {
    let counting = Counting {
        scene,
        heights: Mutex::new(Vec::new()),
    };
    let runs = unit_runs(&counting, unit, &CoverConfig::default()).len();
    (counting.heights.into_inner().unwrap(), runs)
}

#[test]
fn r9_a_tower_on_flat_ground_is_sliced_once() {
    let scene = Scene::new(&[
        ground(20.0),
        Thing::cuboid([0.0, 20.0, 0.0], [1.0, 20.0, 1.0]),
    ]);
    let (heights, runs) = sliced(
        &scene,
        Unit {
            solid: 1,
            cell: None,
        },
    );
    assert_eq!(heights, [0.5]);
    assert_eq!(runs, 4);
}

#[test]
fn r9_a_cell_of_a_steep_terrain_is_sliced_only_about_its_own_relief() {
    const N: u32 = 101;
    let rise = tan(30f32.to_radians());
    let heights: Vec<f32> = (0..N * N)
        .map(|i| (i % N) as f32 * 1000.0 / (N - 1) as f32 * rise)
        .collect();
    let terrain = Shape::Heightfield {
        rows: N,
        cols: N,
        heights,
        scale: [1000.0, 1.0, 1000.0],
    };
    // The ground under the box is the terrain at x = 56: 556 m from its low edge.
    let under = 556.0 * rise;
    let scene = Scene::new(&[
        Thing::new([0.0; 3], terrain),
        Thing::cuboid([56.0, under + 1.0, 88.0], [1.0, 2.0, 1.0]),
    ]);
    let unit = Unit {
        solid: 0,
        cell: Some([3, 5]),
    };
    assert!(units(&scene, 0, &CoverConfig::default()).contains(&unit));
    let (heights, _) = sliced(&scene, unit);
    let side = reach(&CoverConfig::default())[0];
    let floor = |x: f32| (x + 500.0) * rise;
    let (low, high) = (floor(48.0 - side), floor(64.0 + side));
    let half = 0.4;
    for h in &heights {
        let band = h - half - SLICE_STEP * 0.5;
        assert!(
            band + SLICE_STEP >= low - 0.01 && band <= high + 0.01,
            "{h}: floors are from {low} to {high}"
        );
    }
    let most = ((high - low) / SLICE_STEP) as usize + 2;
    assert!(
        heights.len() > 30 && heights.len() <= most,
        "{} of {most}",
        heights.len()
    );
    assert!(!all_runs(&scene, &CoverConfig::default()).is_empty());
}
