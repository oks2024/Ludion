//! One test per rule family, asserting the code and the JSON Pointer.

mod common;

use ludion_core::diagnostics::Diagnostic;
use ludion_terrain::{check_files, parse};

const HEAD: &str = "format: 1\nkind: terrain\nsize:\n  - 9\n  - 9\nspacing: 1.0\n";
const RIVER: &str = "paths:
  - name: river
    points:
      - - 0.0
        - 0.0
      - - 5.0
        - 5.0
    width: 2.0
";
const MAT: &str = "    material:\n      roughness: 0.5\n";

fn errors(text: &str) -> Vec<Diagnostic> {
    parse(text).expect_err("the document should be refused")
}

fn has(found: &[Diagnostic], code: &str, pointer: &str) -> bool {
    found
        .iter()
        .any(|d| d.code.as_str() == code && d.path.as_deref() == Some(pointer))
}

fn expect(text: &str, code: &str, pointer: &str) -> Vec<Diagnostic> {
    let found = errors(text);
    assert!(
        has(&found, code, pointer),
        "wanted {code} at {pointer}: {found:#?}"
    );
    found
}

#[test]
fn a_size_outside_the_range_is_refused() {
    let big = HEAD.replace("  - 9\n  - 9", "  - 4098\n  - 9");
    expect(&big, "L1774", "/size/0");
    let one = HEAD.replace("  - 9\n  - 9", "  - 9\n  - 1");
    expect(&one, "L1774", "/size/1");
}

#[test]
fn a_zero_spacing_is_refused() {
    expect(&HEAD.replace("1.0", "0.0"), "L1774", "/spacing");
}

#[test]
fn nine_layers_are_refused() {
    let mut text = format!("{HEAD}layers:\n");
    for i in 0..9 {
        text += &format!("  - name: l{i}\n{MAT}");
    }
    expect(&text, "L1774", "/layers/8");
}

#[test]
fn a_scatter_layer_without_kinds_is_refused() {
    let text = format!("{HEAD}scatter:\n  - name: t\n    density: 0.1\n    kinds: []\n");
    expect(&text, "L1774", "/scatter/0/kinds");
}

#[test]
fn a_far_ring_finer_than_the_terrain_is_refused() {
    let text = format!("{HEAD}far:\n  width: 10.0\n  spacing: 0.5\n");
    expect(&text, "L1774", "/far/spacing");
}

#[test]
fn a_far_ring_with_too_many_points_is_refused_at_its_width() {
    // 8 m of walkable ground plus the ring on both sides, one point per metre.
    let ring = |width: &str| format!("{HEAD}far:\n  width: {width}\n  spacing: 1.0\n");
    parse(&ring("2044.0")).unwrap();
    expect(&ring("2044.5"), "L1774", "/far/width");
    expect(&ring("1e30"), "L1774", "/far/width");
}

#[test]
fn an_unknown_path_in_a_step_suggests_the_nearest() {
    let text = format!(
        "{HEAD}{RIVER}heights:\n  - op: path\n    path: rivr\n    mode: cut\n    depth: 1.0\n"
    );
    let found = expect(&text, "L1777", "/heights/0/path");
    assert!(found[0].help.as_deref().unwrap().contains("river"));
}

#[test]
fn an_unknown_path_in_a_mask_band_is_refused() {
    let text = format!(
        "{HEAD}{RIVER}heights:\n  - op: smooth\n    radius: 1.0\n    mask:\n      path:\n        path: nope\n        max: 5.0\n"
    );
    expect(&text, "L1777", "/heights/0/mask/path/path");
}

#[test]
fn a_duplicate_layer_name_is_refused() {
    let text = format!("{HEAD}layers:\n  - name: a\n{MAT}  - name: a\n{MAT}");
    expect(&text, "L1777", "/layers/1/name");
}

#[test]
fn a_layer_term_in_a_step_mask_is_refused() {
    let text = format!(
        "{HEAD}layers:\n  - name: a\n{MAT}heights:\n  - op: smooth\n    radius: 1.0\n    mask:\n      layer:\n        layer: a\n        min: 0.5\n"
    );
    expect(&text, "L1776", "/heights/0/mask/layer");
}

#[test]
fn an_empty_mask_is_refused() {
    let text =
        format!("{HEAD}heights:\n  - op: smooth\n    radius: 1.0\n    mask:\n      invert: true\n");
    expect(&text, "L1776", "/heights/0/mask");
}

#[test]
fn an_inverted_band_is_refused() {
    let text = format!(
        "{HEAD}heights:\n  - op: smooth\n    radius: 1.0\n    mask:\n      height:\n        min: 5.0\n        max: 1.0\n"
    );
    expect(&text, "L1776", "/heights/0/mask/height/min");
}

#[test]
fn a_water_list_of_the_wrong_length_is_refused() {
    let text = format!("{HEAD}{RIVER}    water:\n      - 1.0\n      - 2.0\n      - 3.0\n");
    expect(&text, "L1775", "/paths/0/water");
}

#[test]
fn a_roughness_above_one_is_refused() {
    let text = format!("{HEAD}layers:\n  - name: a\n    material:\n      roughness: 1.5\n");
    expect(&text, "L1775", "/layers/0/material/roughness");
}

#[test]
fn a_scale_on_the_wrong_texture_is_refused() {
    let text = format!(
        "{HEAD}layers:\n  - name: a\n    material:\n      base_color_texture:\n        path: a.png\n        scale: 2.0\n"
    );
    expect(
        &text,
        "L1775",
        "/layers/0/material/base_color_texture/scale",
    );
}

#[test]
fn an_unknown_op_names_its_own_pointer() {
    let found = expect(
        &format!("{HEAD}heights:\n  - op: nois\n    scale: 1.0\n"),
        "L1120",
        "/heights/0/op",
    );
    assert!(found[0].help.as_deref().unwrap().contains("noise"));
}

#[test]
fn an_unknown_field_inside_a_step_is_refused() {
    let text = format!(
        "{HEAD}heights:\n  - op: stamp\n    at:\n      - 0.0\n      - 0.0\n    radius: 1.0\n    height: 1.0\n    bogus: 1\n"
    );
    let found = errors(&text);
    assert!(
        found.iter().all(|d| d.code.as_str() == "L1120"),
        "{found:#?}"
    );
}

#[test]
fn a_missing_image_is_reported_by_the_file_check() {
    let text = format!(
        "{HEAD}heights:\n  - op: image\n    file: terrain/h.png\n    low: 0.0\n    high: 10.0\n"
    );
    let doc = parse(&text).unwrap();
    let found = check_files(&doc, 0, &|_| false);
    assert!(has(&found, "L1778", "/heights/0/file"), "{found:#?}");
    assert!(check_files(&doc, 0, &|_| true).is_empty());
}

#[test]
fn an_absolute_path_is_refused_before_the_existence_test() {
    let text = format!(
        "{HEAD}heights:\n  - op: image\n    file: /abs.png\n    low: 0.0\n    high: 10.0\n"
    );
    let doc = parse(&text).unwrap();
    let found = check_files(&doc, 0, &|_| true);
    assert!(has(&found, "L1778", "/heights/0/file"), "{found:#?}");
}

#[test]
fn a_path_climbing_above_the_allowed_depth_is_refused() {
    let text = format!(
        "{HEAD}heights:\n  - op: image\n    file: ../../h.png\n    low: 0.0\n    high: 10.0\n"
    );
    let doc = parse(&text).unwrap();
    let found = check_files(&doc, 1, &|_| true);
    assert!(has(&found, "L1778", "/heights/0/file"), "{found:#?}");
    assert!(check_files(&doc, 2, &|_| true).is_empty());
}

/// A path zigzagging between `(-reach, 0)` and `(reach, 0)`.
fn zigzag(name: &str, points: usize, reach: f32) -> String {
    let mut text = format!("  - name: {name}\n    width: 1.0\n    points:\n");
    for i in 0..points {
        let x = if i % 2 == 0 { -reach } else { reach };
        text.push_str(&format!("      - - {x:.1}\n        - 0.0\n"));
    }
    text
}

#[test]
fn a_path_with_too_many_points_is_l1774() {
    expect(
        &format!("{HEAD}paths:\n{}", zigzag("a", 1025, 1.0)),
        "L1774",
        "/paths/0/points",
    );
    parse(&format!("{HEAD}paths:\n{}", zigzag("a", 1024, 1.0))).unwrap();
}

#[test]
fn too_many_points_over_all_paths_are_l1774_once() {
    let paths: String = (0..6)
        .map(|i| zigzag(&format!("p{i}"), 1000, 1.0))
        .collect();
    let found = errors(&format!("{HEAD}paths:\n{paths}"));
    assert!(has(&found, "L1774", "/paths/4/points"), "{found:#?}");
    assert_eq!(found.len(), 1, "{found:#?}");
}

#[test]
fn a_long_dense_zigzag_is_refused_before_any_bake() {
    let fine = HEAD.replace("1.0", "0.05");
    let found = errors(&format!("{fine}paths:\n{}", zigzag("a", 1000, 1000.0)));
    assert!(has(&found, "L1774", "/paths/0/points"), "{found:#?}");
}

#[test]
fn too_much_length_over_all_paths_is_l1774() {
    // Each is 60 000 m at 1 m spacing; the fifth crosses 262 144.
    let paths: String = (0..5)
        .map(|i| zigzag(&format!("p{i}"), 61, 500.0))
        .collect();
    let found = errors(&format!("{HEAD}paths:\n{paths}"));
    assert!(has(&found, "L1774", "/paths/4/points"), "{found:#?}");
    assert_eq!(found.len(), 1, "{found:#?}");
}

#[test]
fn falloff_and_band_values_beyond_the_span_are_refused() {
    expect(
        &format!(
            "{HEAD}heights:\n  - op: pad\n    at:\n      - 0.0\n      - 0.0\n    size:\n      - 1.0\n      - 1.0\n    level: 0.0\n    falloff: 2000000.0\n"
        ),
        "L1775",
        "/heights/0/falloff",
    );
    let masked =
        |band: &str| format!("{HEAD}heights:\n  - op: clamp\n    min: 0.0\n    mask:\n{band}");
    expect(
        &masked("      height:\n        max: 2000000.0\n"),
        "L1775",
        "/heights/0/mask/height/max",
    );
    expect(
        &masked("      slope:\n        max: 30.0\n        fade: 2000000.0\n"),
        "L1775",
        "/heights/0/mask/slope/fade",
    );
}

#[test]
fn octave_multipliers_outside_their_range_are_refused() {
    let noise = "heights:\n  - op: noise\n    type: smooth\n    scale: 8.0\n    height: 1.0\n";
    for (field, bad) in [
        ("lacunarity", "0.5"),
        ("lacunarity", "4.5"),
        ("gain", "0.0"),
        ("gain", "1.5"),
    ] {
        let text = format!("{HEAD}{noise}    {field}: {bad}\n");
        expect(&text, "L1775", &format!("/heights/0/{field}"));
    }
    parse(&format!(
        "{HEAD}{noise}    lacunarity: 4.0\n    gain: 1.0\n"
    ))
    .unwrap();
}

#[test]
fn magnitudes_beyond_their_bounds_are_refused() {
    let step = |body: &str| format!("{HEAD}heights:\n  - {body}");
    expect(
        &step("op: noise\n    type: smooth\n    scale: 2000000.0\n    height: -10001.0\n"),
        "L1775",
        "/heights/0/scale",
    );
    expect(
        &step("op: noise\n    type: smooth\n    scale: 8.0\n    height: -10001.0\n"),
        "L1775",
        "/heights/0/height",
    );
    expect(
        &step("op: image\n    file: h.png\n    low: -20000.0\n    high: 20000.0\n"),
        "L1775",
        "/heights/0/high",
    );
    expect(
        &step(
            "op: pad\n    at:\n      - 0.0\n      - 0.0\n    size:\n      - 2000000.0\n      - 1.0\n    level: 10001.0\n",
        ),
        "L1775",
        "/heights/0/level",
    );
    expect(
        &step("op: clamp\n    min: -10001.0\n"),
        "L1775",
        "/heights/0/min",
    );
    expect(
        &step("op: smooth\n    radius: 257.0\n"),
        "L1775",
        "/heights/0/radius",
    );
    let wet = format!("{HEAD}{RIVER}    water:\n      - 10001.0\n");
    expect(&wet, "L1775", "/paths/0/water/0");
    let cut = format!(
        "{HEAD}{RIVER}heights:\n  - op: path\n    path: river\n    mode: cut\n    depth: 10001.0\n"
    );
    expect(&cut, "L1775", "/heights/0/depth");
}

#[test]
fn a_spacing_below_the_floor_is_refused() {
    expect(&HEAD.replace("1.0", "0.04"), "L1774", "/spacing");
    parse(&HEAD.replace("1.0", "0.05")).unwrap();
}

#[test]
fn a_spacing_above_the_ceiling_is_refused() {
    expect(&HEAD.replace("1.0", "1000.5"), "L1774", "/spacing");
    parse(&HEAD.replace("1.0", "1000.0")).unwrap();
}

#[test]
fn a_path_wider_than_the_ceiling_with_its_banks_is_refused() {
    let wide = format!("{HEAD}{RIVER}    bank: 4999.5\n");
    expect(&wide, "L1775", "/paths/0/width");
    parse(&format!("{HEAD}{RIVER}    bank: 4999.0\n")).unwrap();
}

#[test]
fn a_path_point_far_outside_the_terrain_is_refused_at_the_point() {
    // The 9-point grid reaches ±4 m, so a path may reach ±1004 m.
    let far = format!(
        "{HEAD}{}",
        RIVER.replace("- 5.0\n        - 5.0", "- 5.0\n        - -1004.5")
    );
    expect(&far, "L1775", "/paths/0/points/1");
    let near = format!(
        "{HEAD}{}",
        RIVER.replace("- 5.0\n        - 5.0", "- 5.0\n        - -1004.0")
    );
    parse(&near).unwrap();
}

#[test]
fn every_error_is_returned() {
    let text = format!(
        "{HEAD}layers:\n  - name: a\n    material:\n      roughness: 1.5\nheights:\n  - op: smooth\n    radius: -1.0\n    mask:\n      invert: true\n"
    );
    let found = errors(&text);
    assert!(has(&found, "L1775", "/layers/0/material/roughness"));
    assert!(has(&found, "L1775", "/heights/0/radius"));
    assert!(has(&found, "L1776", "/heights/0/mask"));
}

mod baking {
    use super::*;
    use crate::common::{gray8, gray16, png};
    use ludion_terrain::bake;

    fn image_doc(mask: &str) -> String {
        format!(
            "{HEAD}heights:\n  - op: image\n    file: h.png\n    low: 0.0\n    high: 5.0\n{mask}"
        )
    }

    fn bake_with(text: &str, files: &[(&str, Vec<u8>)]) -> Vec<Diagnostic> {
        let doc = parse(text).unwrap();
        let read = |path: &str| {
            files
                .iter()
                .find(|(name, _)| *name == path)
                .map(|(_, bytes)| bytes.clone())
                .ok_or_else(|| "no such file".to_string())
        };
        bake(&doc, &read).expect_err("the bake should refuse")
    }

    #[test]
    fn a_step_whose_result_is_not_finite_is_l1775_at_the_step() {
        let text = format!(
            "{HEAD}heights:\n  - op: clamp\n    min: 1.0\n  - op: noise\n    type: smooth\n    scale: 1.0e-45\n    height: 1.0\n"
        );
        let found = bake_with(&text, &[]);
        assert!(has(&found, "L1775", "/heights/1"), "{found:#?}");
        assert!(found[0].message.contains("noise"), "{found:#?}");
    }

    #[test]
    fn a_missing_height_image_is_l1778_at_its_pointer() {
        let found = bake_with(&image_doc(""), &[]);
        assert!(has(&found, "L1778", "/heights/0/file"), "{found:#?}");
    }

    #[test]
    fn an_eight_bit_height_image_is_l1778() {
        let found = bake_with(&image_doc(""), &[("h.png", gray8(9, |_, _| 7))]);
        assert!(has(&found, "L1778", "/heights/0/file"), "{found:#?}");
    }

    #[test]
    fn a_colour_mask_image_is_l1778() {
        let text = image_doc("    mask:\n      image: m.png\n");
        let rgb = png(2, 2, png::ColorType::Rgb, png::BitDepth::Eight, &[0; 12]);
        let found = bake_with(&text, &[("h.png", gray16(9, |_, _| 100)), ("m.png", rgb)]);
        assert!(has(&found, "L1778", "/heights/0/mask/image"), "{found:#?}");
        assert!(!has(&found, "L1778", "/heights/0/file"));
    }
}

#[test]
fn two_image_steps_are_refused_at_the_second() {
    let step = "  - op: image\n    file: a.png\n    low: 0.0\n    high: 1.0\n";
    expect(
        &format!("{HEAD}heights:\n{step}{step}"),
        "L1775",
        "/heights/1",
    );
}

#[test]
fn a_path_with_one_point_is_refused() {
    let text = format!(
        "{HEAD}paths:\n  - name: p\n    points:\n      - - 0.0\n        - 0.0\n    width: 1.0\n"
    );
    expect(&text, "L1775", "/paths/0/points");
}

#[test]
fn an_unknown_layer_in_a_scatter_band_suggests_the_nearest() {
    let text = format!(
        "{HEAD}layers:\n  - name: grass\n{MAT}scatter:\n  - name: t\n    density: 0.1\n    rule:\n      layer:\n        layer: gras\n        min: 0.5\n    kinds:\n      - mesh: t.glb\n"
    );
    let found = expect(&text, "L1777", "/scatter/0/rule/layer/layer");
    assert!(found[0].help.as_deref().unwrap().contains("grass"));
}
