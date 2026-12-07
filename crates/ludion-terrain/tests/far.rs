//! The far grid: its shape, its agreement with the recipe and its seam with the walkable ground.

mod common;

use common::*;
use ludion_terrain::{FarGrid, bake, bake_far};

const NOISE: &str = "seed: 5\nheights:\n  - op: noise\n    type: smooth\n    scale: 30.0\n    height: 6.0\n  - op: noise\n    type: ridged\n    scale: 11.0\n    height: 2.0\n";

/// A `size` grid at 1 m of noise with a ring of `width` metres at `spacing`.
fn ringed(size: u32, width: &str, spacing: &str) -> String {
    format!(
        "{}{NOISE}far:\n  width: {width}\n  spacing: {spacing}\n",
        head(size, "1.0")
    )
}

fn far(text: &str) -> FarGrid {
    bake_far(&doc(text), &reader(&Files::new()))
        .unwrap_or_else(|e| panic!("{e:#?}"))
        .expect("a far block")
}

#[test]
fn the_size_covers_the_ring_rounded_up_and_centred() {
    // 32 m walkable plus 2 x 10 m is 52 m: 13 cells of 4 m, then 18 of 3 m.
    let grid = far(&ringed(33, "10.0", "4.0"));
    assert_eq!(grid.heights().size(), [14, 14]);
    assert_eq!(grid.heights().extent(), [52.0, 52.0]);
    assert_eq!(grid.weights().size(), [14, 14]);
    assert_eq!(grid.walk_extent(), [32.0, 32.0]);
    assert_eq!(grid.walk_origin(), [-16.0, -16.0]);
    let grid = far(&ringed(33, "10.0", "3.0"));
    assert_eq!(grid.heights().size(), [19, 19]);
    assert_eq!(grid.heights().extent(), [54.0, 54.0]);
    assert_eq!(grid.heights().point(0, 0)[0], -27.0);
}

#[test]
fn outside_the_walkable_square_the_ring_is_the_recipe_and_inside_it_is_the_ground() {
    let text = ringed(33, "16.0", "2.0");
    let ring = far(&text);
    let walk = bake(&doc(&text), &reader(&Files::new())).unwrap();
    let larger = bake_text(&format!("{}{NOISE}", head(33, "2.0")));
    let heights = ring.heights();
    assert_eq!(heights.size(), larger.size());
    let (mut inside, mut outside) = (0, 0);
    for iz in 0..33 {
        for ix in 0..33 {
            let [x, h, z] = heights.point(ix, iz);
            let expected = if x.abs() <= 16.0 && z.abs() <= 16.0 {
                inside += 1;
                walk.sample_bilinear(x, z).unwrap()
            } else {
                outside += 1;
                larger.height(ix, iz)
            };
            assert_eq!(h.to_bits(), expected.to_bits(), "at {x}, {z}");
        }
    }
    assert_eq!((inside, outside), (17 * 17, 33 * 33 - 17 * 17));
}

#[test]
fn a_document_without_a_ring_has_no_far_grid() {
    let text = format!("{}{NOISE}", head(17, "1.0"));
    assert_eq!(bake_far(&doc(&text), &reader(&Files::new())), Ok(None));
}

#[test]
fn an_image_keeps_its_place_and_extends_its_edge_outward() {
    let files = Files::from([("h.png".to_string(), gray16(2, |x, _| x as u16 * u16::MAX))]);
    let text = format!(
        "{}heights:\n  - op: image\n    file: h.png\n    low: 0.0\n    high: 8.0\nfar:\n  width: 8.0\n  spacing: 4.0\n",
        head(17, "1.0")
    );
    let grid = bake_far(&doc(&text), &reader(&files)).unwrap().unwrap();
    // x runs -16..=16 and the walkable square -8..=8.
    let row: Vec<f32> = (0..9).map(|ix| grid.heights().height(ix, 0)).collect();
    assert_eq!(row, [0.0, 0.0, 0.0, 2.0, 4.0, 6.0, 8.0, 8.0, 8.0]);
}

#[test]
fn bytes_round_trip_and_bad_bytes_are_refused() {
    let grid = far(&ringed(17, "8.0", "2.0"));
    let bytes = grid.to_bytes();
    assert_eq!(FarGrid::from_bytes(&bytes), Some(grid));
    assert!(FarGrid::from_bytes(&bytes[..bytes.len() - 1]).is_none());
    let mut wrong = bytes;
    wrong[0] = b'X';
    assert!(FarGrid::from_bytes(&wrong).is_none());
}
