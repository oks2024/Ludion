//! Behaviour of each height step and mask term, `sample`, and thread invariance.

mod common;

use common::*;
use ludion_core::par;
use ludion_terrain::{HeightGrid, bake, cache};

fn flat(steps: &str) -> HeightGrid {
    bake_text(&format!("{}heights:\n{steps}", head(33, "1.0")))
}

fn variance(grid: &HeightGrid) -> f32 {
    let h = grid.heights();
    let mean = h.iter().sum::<f32>() / h.len() as f32;
    h.iter().map(|v| (v - mean) * (v - mean)).sum::<f32>() / h.len() as f32
}

const HILL: &str = "  - op: stamp
    at:
      - 0.0
      - 0.0
    radius: 10.0
    height: 4.0
";

#[test]
fn a_stamp_raises_its_centre_and_leaves_the_rest() {
    let g = flat(
        "  - op: stamp\n    at:\n      - 0.0\n      - 0.0\n    radius: 6.0\n    height: 4.0\n",
    );
    assert_eq!(g.height(16, 16), 4.0);
    assert_eq!(g.height(0, 0), 0.0);
    assert_eq!(g.height(16, 23), 0.0, "beyond the radius");
    assert!(g.height(16, 19) > 0.0 && g.height(16, 19) < 4.0);
}

#[test]
fn a_pad_is_flat_at_its_level_and_blends_outside() {
    let g = flat(&format!(
        "{HILL}  - op: pad
    at:
      - 0.0
      - 0.0
    size:
      - 8.0
      - 8.0
    level: 2.0
    falloff: 4.0
"
    ));
    for iz in 12..=20 {
        for ix in 12..=20 {
            assert_eq!(g.height(ix, iz), 2.0, "({ix}, {iz})");
        }
    }
    let beyond = g.height(16 + 6, 16);
    assert!(beyond > 0.0 && beyond < 2.0 + 4.0, "{beyond}");
    assert_eq!(g.height(0, 0), 0.0);
}

#[test]
fn a_rotated_pad_covers_the_rotated_rectangle() {
    let g = flat(
        "  - op: pad\n    at:\n      - 0.0\n      - 0.0\n    size:\n      - 12.0\n      - 2.0\n    yaw: 90.0\n    level: 1.0\n",
    );
    assert_eq!(g.height(16, 12), 1.0, "the long side runs along z");
    assert_eq!(g.height(12, 16), 0.0);
}

#[test]
fn a_path_cut_reaches_the_reference_minus_the_depth_and_leaves_the_far_ground() {
    let river = "paths:
  - name: river
    points:
      - - -16.0
        - 0.0
      - - 16.0
        - 0.0
    width: 4.0
    bank: 3.0
";
    let text = format!(
        "{}{river}heights:\n  - op: path\n    path: river\n    mode: cut\n    depth: 1.5\n",
        head(33, "1.0")
    );
    let g = bake_text(&text);
    assert!(
        (g.height(16, 16) + 1.5).abs() < 1e-6,
        "{}",
        g.height(16, 16)
    );
    assert_eq!(g.height(16, 16 + 8), 0.0, "beyond the bank");
    assert_eq!(
        g.height(16, 16 + 4),
        0.0,
        "the bank blends toward the ground"
    );

    let wet = text.replace(
        "    bank: 3.0\n",
        "    bank: 3.0\n    water:\n      - 2.0\n",
    );
    let wet = bake_text(&wet);
    assert!((wet.height(16, 16) - 0.5).abs() < 1e-6);
    let bank = wet.height(16, 16 + 4);
    assert!(bank > 0.0 && bank < 2.0, "{bank}");
}

#[test]
fn a_path_raise_builds_above_a_water_level_and_grades_through_a_dip() {
    let road = "paths:
  - name: road
    points:
      - - -16.0
        - 0.0
      - - 16.0
        - 0.0
    width: 2.0
    bank: 2.0
    profile: flat
";
    let text = format!(
        "{}{road}heights:\n  - op: stamp\n    at:\n      - 0.0\n      - 0.0\n    radius: 6.0\n    height: -3.0\n  - op: path\n    path: road\n    mode: raise\n    depth: 0.0\n",
        head(33, "1.0")
    );
    let g = bake_text(&text);
    assert!(
        g.height(16, 16) > -3.0,
        "the dip is graded over: {}",
        g.height(16, 16)
    );
}

#[test]
fn a_long_wide_path_over_a_fine_grid_bakes() {
    let mut points = String::new();
    // Two points: 2828 m, inside the 65536 spacings (3276 m) one path may run.
    for i in 0..2 {
        let side = if i % 2 == 0 { -1000.0 } else { 1000.0 };
        points += &format!("      - - {side:.1}\n        - {:.1}\n", -side);
    }
    let g = bake_text(&format!(
        "{}paths:\n  - name: zig\n    points:\n{points}    width: 4000.0\n    bank: 3000.0\nheights:\n  - op: clamp\n    min: 3.0\n  - op: path\n    path: zig\n    mode: cut\n    depth: 1.0\n",
        head(17, "0.05")
    ));
    let [lo, hi] = g.range();
    assert!(
        (lo - 2.0).abs() < 1e-3 && (hi - 2.0).abs() < 1e-3,
        "{lo} {hi}"
    );
}

#[test]
fn clamp_bounds_the_height() {
    let g = flat(&format!(
        "{HILL}  - op: clamp\n    min: 1.0\n    max: 3.0\n"
    ));
    let [lo, hi] = g.range();
    assert_eq!((lo, hi), (1.0, 3.0));
}

#[test]
fn relax_limits_the_slope_and_conserves_the_sum() {
    let steps = "  - op: stamp
    at:
      - 0.0
      - 0.0
    radius: 8.0
    height: 2.0
";
    let base = flat(steps);
    let relaxed = flat(&format!(
        "{steps}  - op: relax\n    max_slope: 20.0\n    passes: 64\n"
    ));
    let dmax = ludion_core::math::tan(20.0f32.to_radians()) + 1e-3;
    let sx = 33usize;
    let h = relaxed.heights();
    for iz in 0..33 {
        for ix in 0..33 {
            if ix + 1 < sx {
                assert!((h[iz * sx + ix] - h[iz * sx + ix + 1]).abs() <= dmax);
            }
            if iz + 1 < sx {
                assert!((h[iz * sx + ix] - h[(iz + 1) * sx + ix]).abs() <= dmax);
            }
        }
    }
    let (a, b): (f32, f32) = (base.heights().iter().sum(), h.iter().sum());
    assert!((a - b).abs() < 1e-2, "{a} vs {b}");
    assert_ne!(relaxed.content_hash(), base.content_hash());
}

#[test]
fn smooth_reduces_the_variance() {
    let steps = "  - op: noise\n    type: ridged\n    scale: 6.0\n    height: 3.0\n";
    let rough = flat(steps);
    let soft = flat(&format!("{steps}  - op: smooth\n    radius: 3.0\n"));
    assert!(variance(&soft) < variance(&rough) * 0.8);
}

#[test]
fn the_widest_smooth_averages_towards_the_edges() {
    let g = bake_text(&format!(
        "{}heights:\n{HILL}  - op: smooth\n    radius: 256.0\n",
        head(257, "1.0")
    ));
    let [lo, hi] = g.range();
    assert!(lo >= 0.0 && hi > 0.0 && hi < 0.1, "{lo} {hi}");
}

#[test]
fn a_noise_mask_does_not_follow_the_pattern_of_its_own_step() {
    let g = flat(
        "  - op: noise\n    type: smooth\n    scale: 8.0\n    height: 2.0\n    mask:\n      noise:\n        scale: 8.0\n        threshold: 0.5\n",
    );
    // A mask equal to the step's own field would keep only its positive half.
    assert!(g.range()[0] < -0.2, "{:?}", g.range());
}

#[test]
fn noise_is_a_function_of_world_position_and_seed() {
    let a = flat("  - op: noise\n    type: smooth\n    scale: 8.0\n    height: 2.0\n    seed: 1\n");
    let b = flat("  - op: noise\n    type: smooth\n    scale: 8.0\n    height: 2.0\n    seed: 2\n");
    assert_ne!(a.content_hash(), b.content_hash());
    let [lo, hi] = a.range();
    assert!(
        lo < -0.2 && hi > 0.2 && lo >= -2.0 && hi <= 2.0,
        "{lo} {hi}"
    );
    let ridged = flat("  - op: noise\n    type: ridged\n    scale: 8.0\n    height: 2.0\n");
    let [lo, hi] = ridged.range();
    assert!(lo >= 0.0 && hi <= 2.0 && hi > 0.5, "{lo} {hi}");
}

#[test]
fn a_height_mask_limits_a_step_to_the_band_and_invert_flips_it() {
    let band = "    mask:\n      height:\n        max: 1.0\n";
    let step =
        "  - op: stamp\n    at:\n      - 0.0\n      - 0.0\n    radius: 30.0\n    height: 10.0\n";
    let g = flat(&format!("{HILL}{step}{band}"));
    assert_eq!(g.height(16, 16), 4.0, "the hill is above the band");
    assert!(g.height(0, 0) > 0.0, "the low ground is inside it");
    let inv = flat(&format!("{HILL}{step}{band}      invert: true\n"));
    assert_eq!(inv.height(16, 16), 14.0);
    assert_eq!(inv.height(0, 0), 0.0);
}

#[test]
fn a_slope_mask_selects_the_steep_ground() {
    let g = flat(&format!(
        "{HILL}  - op: clamp\n    max: -5.0\n    mask:\n      slope:\n        min: 30.0\n"
    ));
    assert_eq!(g.height(0, 0), 0.0, "flat ground is untouched");
    assert_eq!(g.height(16, 16), 4.0, "the summit is level");
    let steep = (0..33).filter(|&ix| g.height(ix, 16) < 0.0).count();
    assert!(steep > 0, "the hill's flanks pass 30 degrees");
    let g = flat(&format!(
        "{HILL}  - op: clamp\n    max: -5.0\n    mask:\n      slope:\n        max: 1.0\n"
    ));
    assert_eq!(g.height(0, 0), -5.0, "flat ground is inside a max-1 band");
}

#[test]
fn a_path_mask_selects_the_ground_near_a_path() {
    let text = format!(
        "{}paths:
  - name: road
    points:
      - - -16.0
        - 0.0
      - - 16.0
        - 0.0
    width: 2.0
heights:
  - op: clamp
    min: 5.0
    mask:
      path:
        path: road
        max: 2.0
",
        head(33, "1.0")
    );
    let g = bake_text(&text);
    assert_eq!(g.height(5, 16), 5.0);
    assert_eq!(g.height(5, 17), 5.0, "within the edge band");
    assert_eq!(g.height(5, 22), 0.0);
}

#[test]
fn a_noise_mask_selects_part_of_the_terrain() {
    let g = flat(
        "  - op: clamp\n    min: 1.0\n    mask:\n      noise:\n        scale: 6.0\n        threshold: 0.5\n",
    );
    let on = g.heights().iter().filter(|&&h| h == 1.0).count();
    assert!(on > 50 && on < 33 * 33 - 50, "{on}");
}

#[test]
fn an_image_step_reproduces_the_picture_at_grid_points() {
    let mut files = Files::new();
    files.insert(
        "h.png".into(),
        gray16(33, |x, z| ((x + z * 33) * 60) as u16),
    );
    let text = format!(
        "{}heights:\n  - op: image\n    file: h.png\n    low: 0.0\n    high: 10.0\n",
        head(33, "1.0")
    );
    let g = bake(&doc(&text), &reader(&files)).unwrap();
    for (ix, iz) in [(0, 0), (5, 3), (32, 0), (7, 32), (32, 32)] {
        let want = f32::from(((ix + iz * 33) * 60) as u16) / 65535.0 * 10.0;
        assert!((g.height(ix, iz) - want).abs() < 1e-3, "({ix}, {iz})");
    }
}

#[test]
fn an_image_mask_gates_a_step() {
    let mut files = Files::new();
    files.insert(
        "m.png".into(),
        gray8(2, |x, _| if x == 0 { 0 } else { 255 }),
    );
    let text = format!(
        "{}heights:\n  - op: clamp\n    min: 2.0\n    mask:\n      image: m.png\n",
        head(33, "1.0")
    );
    let g = bake(&doc(&text), &reader(&files)).unwrap();
    assert_eq!(g.height(0, 5), 0.0);
    assert_eq!(g.height(32, 5), 2.0);
    assert!((g.height(16, 5) - 1.0).abs() < 1e-6, "{}", g.height(16, 5));
}

#[test]
fn sample_equals_the_height_at_grid_points_and_is_none_outside() {
    let g = flat(HILL);
    for (ix, iz) in [(0, 0), (16, 16), (32, 32), (3, 29)] {
        let [x, h, z] = g.point(ix, iz);
        assert_eq!(g.sample(x, z), Some(h), "({ix}, {iz})");
        assert!((g.sample_bilinear(x, z).unwrap() - h).abs() < 1e-6);
    }
    assert_eq!(g.extent(), [32.0, 32.0]);
    assert!(g.sample(16.0, 16.0).is_some(), "the far edge is inside");
    assert!(g.sample(16.01, 0.0).is_none());
    assert!(g.sample(0.0, -16.01).is_none());
}

#[test]
fn sample_follows_the_triangle_split_not_bilinear() {
    let mut files = Files::new();
    files.insert(
        "s.png".into(),
        png(
            2,
            2,
            png::ColorType::Grayscale,
            png::BitDepth::Sixteen,
            &[0, 0, 255, 255, 255, 255, 0, 0],
        ),
    );
    let text = format!(
        "{}heights:\n  - op: image\n    file: s.png\n    low: 0.0\n    high: 1.0\n",
        head(2, "1.0")
    );
    let g = bake(&doc(&text), &reader(&files)).unwrap();
    let (h00, h01, h10, h11) = (
        g.height(0, 0),
        g.height(1, 0),
        g.height(0, 1),
        g.height(1, 1),
    );
    assert_eq!((h00, h01, h10, h11), (0.0, 1.0, 1.0, 0.0));
    let at = |fx: f32, fz: f32| (-0.5 + fx, -0.5 + fz);
    let (x, z) = at(0.8, 0.8);
    assert!(
        (g.sample(x, z).unwrap() - 0.4).abs() < 1e-6,
        "upper triangle"
    );
    assert!((g.sample_bilinear(x, z).unwrap() - 0.32).abs() < 1e-6);
    let (x, z) = at(0.2, 0.2);
    assert!(
        (g.sample(x, z).unwrap() - 0.4).abs() < 1e-6,
        "lower triangle"
    );
}

#[test]
fn normals_are_unit_and_up_on_flat_ground() {
    let g = flat(HILL);
    assert_eq!(g.normal(0, 0), [0.0, 1.0, 0.0]);
    let n = g.normal(20, 16);
    assert!(n[0] > 0.0, "the slope faces away from the hill: {n:?}");
    assert!((n[0] * n[0] + n[1] * n[1] + n[2] * n[2] - 1.0).abs() < 1e-5);
}

#[test]
fn the_grid_is_identical_at_any_thread_count() {
    let files = fixtures();
    let document = doc(&everything(65));
    let one = par::with_threads(1, || bake(&document, &reader(&files)).unwrap());
    let eight = par::with_threads(8, || bake(&document, &reader(&files)).unwrap());
    assert_eq!(one.content_hash(), eight.content_hash());
    assert_eq!(one, eight);
    let [lo, hi] = one.range();
    assert!(hi - lo > 1.0, "the document does something: {lo}..{hi}");
}

/// `(cache::BAKE_VERSION, grid hash)`. Changing the bake maths means bumping the version and
/// re-pinning the hash together; the run on the pinned M4 is owed.
const CANARY: (u32, u64) = (2, 0x59ea_e770_18e6_aea5);

#[test]
fn baked_heights_hash_is_the_cross_arch_canary() {
    assert_eq!(cache::BAKE_VERSION, CANARY.0, "re-pin the hash too");
    let files = fixtures();
    let grid = bake(&doc(&everything(129)), &reader(&files)).unwrap();
    assert_eq!(
        grid.content_hash(),
        CANARY.1,
        "got {:#018x}; bump BAKE_VERSION with the hash",
        grid.content_hash()
    );
}

#[test]
fn a_path_at_the_point_limit_cuts_and_masks_a_513_grid() {
    let mut points = String::new();
    for i in 0..1024 {
        let x = -250.0 + i as f32 * 0.48;
        let z = if i % 2 == 0 { -3.0 } else { 3.0 };
        points.push_str(&format!("      - - {x:.2}\n        - {z:.1}\n"));
    }
    let text = format!(
        "{}paths:\n  - name: p\n    width: 4.0\n    bank: 3.0\n    points:\n{points}heights:\n  - op: path\n    path: p\n    mode: cut\n    depth: 2.0\n  - op: clamp\n    max: -1.0\n    mask:\n      path:\n        path: p\n        min: 20.0\n        fade: 5.0\n",
        head(513, "1.0")
    );
    let grid = bake_text(&text);
    assert!(grid.sample(0.0, 0.0).unwrap() < -1.5, "the cut");
    // Far from the path the `min` band still holds, so the clamp applies there.
    assert_eq!(grid.sample(0.0, 200.0), Some(-1.0));
    assert_eq!(grid.sample(0.0, 12.0), Some(0.0));
}
