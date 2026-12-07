//! Water depth per grid point.

mod common;

use common::*;
use ludion_core::par;
use ludion_terrain::{HeightGrid, water_depths};

/// A 33 by 33 grid at 1 m with a river along z through x = 0, `levels` as its water, cut 2 m below.
fn river(levels: &[f32]) -> String {
    let water: String = levels.iter().map(|l| format!("      - {l:?}\n")).collect();
    format!(
        "{}paths:
  - name: river
    points:
      - - 0.0
        - -16.0
      - - 0.0
        - 16.0
    width: 4.0
    bank: 3.0
    water:
{water}heights:
  - op: path
    path: river
    mode: cut
    depth: 2.0
",
        head(33, "1.0")
    )
}

fn depths(text: &str) -> (HeightGrid, Vec<f32>) {
    let grid = bake_text(text);
    let depths = water_depths(&doc(text), &grid).expect("water");
    (grid, depths)
}

/// The index of the point at local `(x, z)` of the 33 by 33 grid.
fn at(x: i32, z: i32) -> usize {
    ((z + 16) * 33 + (x + 16)) as usize
}

#[test]
fn the_depth_is_the_level_above_the_cut_bed() {
    let (grid, depths) = depths(&river(&[1.0]));
    let centre = depths[at(0, 0)];
    assert!((centre - 2.0).abs() < 1e-4, "{centre}");
    assert!((centre - (1.0 - grid.heights()[at(0, 0)])).abs() < 1e-4);
    // The bank reaches 5 m from the centreline; the ground beyond it stays dry although it is
    // below the level.
    assert!(grid.heights()[at(8, 0)] < 1.0);
    assert_eq!(depths[at(8, 0)], 0.0);
}

#[test]
fn a_document_without_water_has_no_depths() {
    let text = river(&[1.0]).replace("    water:\n      - 1.0\n", "");
    assert_eq!(water_depths(&doc(&text), &bake_text(&text)), None);
}

#[test]
fn a_level_per_point_interpolates_along_the_path() {
    let (grid, depths) = depths(&river(&[1.0, 3.0]));
    for (z, level) in [(-16, 1.0), (0, 2.0), (16, 3.0)] {
        let expected = level - grid.heights()[at(0, z)];
        assert!((depths[at(0, z)] - expected).abs() < 1e-4, "z {z}");
    }
}

#[test]
fn depths_are_identical_at_any_thread_count() {
    let files = fixtures();
    let text = layered(65);
    let document = doc(&text);
    let grid = ludion_terrain::bake(&document, &reader(&files)).unwrap();
    let run = |threads| par::with_threads(threads, || water_depths(&document, &grid));
    assert_eq!(run(1), run(8));
}
