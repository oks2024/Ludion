//! Layer weights and the surface cells derived from them.

mod common;

use common::*;
use ludion_core::par;
use ludion_terrain::{
    LayerWeights, SurfaceCells, bake, bake_far, bake_layers, cache, surface_cells,
};

/// A 9 by 9 grid at 1 m followed by `body`.
fn small(body: &str) -> String {
    format!("{}{body}", head(9, "1.0"))
}

fn weights(text: &str, files: &Files) -> LayerWeights {
    let document = doc(text);
    let grid = bake(&document, &reader(files)).unwrap();
    bake_layers(&document, &grid, &reader(files)).unwrap_or_else(|e| panic!("{e:#?}"))
}

fn cells(text: &str, files: &Files) -> SurfaceCells {
    surface_cells(&doc(text), &weights(text, files))
}

fn all_are(w: &LayerWeights, entry: [u8; 8]) {
    assert!(
        w.points().iter().all(|p| *p == entry),
        "{:?}",
        w.points()[0]
    );
}

#[test]
fn one_layer_without_a_rule_covers_everything() {
    let w = weights(
        &small("layers:\n  - name: a\n    material: {}\n"),
        &Files::new(),
    );
    assert_eq!((w.size(), w.layers(), w.points().len()), ([9, 9], 1, 81));
    all_are(&w, [255, 0, 0, 0, 0, 0, 0, 0]);
}

#[test]
fn two_layers_without_rules_split_with_the_odd_unit_to_the_first() {
    let text = small("layers:\n  - name: a\n    material: {}\n  - name: b\n    material: {}\n");
    all_are(&weights(&text, &Files::new()), [128, 127, 0, 0, 0, 0, 0, 0]);
}

#[test]
fn no_layers_gives_zero_weights_and_no_surface() {
    let text = small("");
    let w = weights(&text, &Files::new());
    assert_eq!(w.layers(), 0);
    all_are(&w, [0; 8]);
    let c = cells(&text, &Files::new());
    assert!(c.names().is_empty());
    assert_eq!(c.cells(), [SurfaceCells::NONE; 64]);
}

#[test]
fn a_point_no_layer_claims_goes_to_the_first() {
    let never = "material: {}\n    rule:\n      height:\n        min: 100.0\n";
    let text = small(&format!(
        "layers:\n  - name: a\n    {never}  - name: b\n    {never}"
    ));
    all_are(&weights(&text, &Files::new()), [255, 0, 0, 0, 0, 0, 0, 0]);
}

#[test]
fn a_height_rule_puts_snow_on_the_top_only() {
    let text = format!(
        "{}heights:\n  - op: stamp\n    at:\n      - 0.0\n      - 0.0\n    radius: 8.0\n    height: 10.0\nlayers:\n  - name: grass\n    material: {{}}\n    rule:\n      height:\n        max: 5.0\n  - name: snow\n    material: {{}}\n    rule:\n      height:\n        min: 5.0\n",
        head(33, "1.0")
    );
    let w = weights(&text, &Files::new());
    assert_eq!((w.weight(0, 16, 16), w.weight(1, 16, 16)), (0, 255));
    assert_eq!((w.weight(0, 0, 0), w.weight(1, 0, 0)), (255, 0));
}

#[test]
fn a_painted_weight_overrides_the_rule() {
    let text = small(
        "layers:\n  - name: a\n    material: {}\n  - name: b\n    material: {}\n    rule:\n      height:\n        min: 100.0\n    weight: p.png\n",
    );
    // Left column black, right column white: b is absent, then equal to a.
    for png in [
        gray8(2, |x, _| if x == 0 { 0 } else { 255 }),
        gray16(2, |x, _| if x == 0 { 0 } else { u16::MAX }),
    ] {
        let files = Files::from([("p.png".to_string(), png)]);
        let w = weights(&text, &files);
        assert_eq!((w.weight(0, 0, 4), w.weight(1, 0, 4)), (255, 0));
        assert_eq!((w.weight(0, 8, 4), w.weight(1, 8, 4)), (128, 127));
    }
}

#[test]
fn a_missing_or_colour_weight_file_is_l1778() {
    let text = small("layers:\n  - name: a\n    material: {}\n    weight: p.png\n");
    let document = doc(&text);
    let grid = bake(&document, &reader(&Files::new())).unwrap();
    let colour = png(2, 2, png::ColorType::Rgb, png::BitDepth::Eight, &[0; 12]);
    for files in [Files::new(), Files::from([("p.png".to_string(), colour)])] {
        let found = bake_layers(&document, &grid, &reader(&files)).unwrap_err();
        assert_eq!(found[0].code.to_string(), "L1778", "{found:#?}");
        assert_eq!(found[0].path.as_deref(), Some("/layers/0/weight"));
    }
}

#[test]
fn every_point_sums_to_255() {
    let w = weights(&layered(65), &fixtures());
    assert_eq!(w.layers(), 5);
    for p in w.points() {
        assert_eq!(p.iter().map(|&v| u32::from(v)).sum::<u32>(), 255, "{p:?}");
        assert_eq!(p[5..], [0, 0, 0]);
    }
    for layer in 0..5 {
        assert!(w.points().iter().any(|p| p[layer] > 0), "layer {layer}");
    }
    assert_eq!(LayerWeights::from_bytes(&w.to_bytes()), Some(w.clone()));
    assert!(LayerWeights::from_bytes(&w.to_bytes()[..w.to_bytes().len() - 1]).is_none());
}

#[test]
fn a_layer_noise_rule_does_not_repeat_the_noise_step_of_the_same_seed() {
    let text = format!(
        "{}heights:
  - op: noise
    type: smooth
    scale: 8.0
    height: 1.0
    seed: 3
layers:
  - name: a
    material: {{}}
    rule:
      noise:
        scale: 8.0
        threshold: 0.5
        seed: 3
  - name: b
    material: {{}}
",
        head(65, "1.0")
    );
    let document = doc(&text);
    let grid = bake(&document, &reader(&Files::new())).unwrap();
    let w = bake_layers(&document, &grid, &reader(&Files::new())).unwrap();
    // Layer a is on where its own field passes 0.5; the step's field passes 0.5 where height > 0.
    let agree = grid
        .heights()
        .iter()
        .zip(w.points())
        .filter(|(h, p)| (**h > 0.0) == (p[0] > 0))
        .count();
    let total = grid.heights().len();
    assert!(agree < total * 9 / 10, "{agree} of {total}");
}

#[test]
fn a_cell_takes_the_surface_of_its_strongest_layer() {
    // b is painted over the right columns: points x = 0..=2 are a's, x = 3..=8 are shared.
    let files = Files::from([(
        "p.png".to_string(),
        gray8(9, |x, _| match x {
            0..=2 => 0,
            3 => 51,
            _ => 255,
        }),
    )]);
    let text = small(
        "layers:\n  - name: a\n    material: {}\n    surface: dirt\n  - name: b\n    material: {}\n    surface: sand\n    weight: p.png\n",
    );
    let c = cells(&text, &files);
    assert_eq!(c.names(), ["dirt", "sand"]);
    // Where both are equal (128 against 127), the corner sum still favours the base layer.
    assert!(c.cells().iter().all(|&v| v == 0), "{:?}", c.cells());

    let rule = text.replace(
        "    surface: dirt\n",
        "    surface: dirt\n    rule:\n      path:\n        path: p\n        max: 0.0\n",
    );
    let rule = rule.replace(
        "layers:\n",
        "paths:\n  - name: p\n    points:\n      - - -4.0\n        - -4.0\n      - - -4.0\n        - 4.0\n    width: 4.0\nlayers:\n",
    );
    // a now covers x = 0..=2 only and b is alone past it; cell 2 is a tie between them.
    let c = cells(&rule, &files);
    assert_eq!(c.cells()[..8], [0, 0, 0, 1, 1, 1, 1, 1]);
}

#[test]
fn a_tied_cell_goes_to_the_earlier_layer() {
    // Alternating columns give each of the two layers the same sum over every cell.
    let files = Files::from([
        (
            "even.png".to_string(),
            gray8(9, |x, _| if x % 2 == 0 { 255 } else { 0 }),
        ),
        (
            "odd.png".to_string(),
            gray8(9, |x, _| if x % 2 == 1 { 255 } else { 0 }),
        ),
    ]);
    let text = small(
        "layers:\n  - name: a\n    material: {}\n    surface: first\n    weight: odd.png\n  - name: b\n    material: {}\n    surface: second\n    weight: even.png\n",
    );
    let c = cells(&text, &files);
    assert!(c.cells().iter().all(|&v| v == 0), "{:?}", c.cells());
}

#[test]
fn a_layer_without_a_surface_is_none_and_a_shared_name_has_one_index() {
    let column =
        |from: u32, to: u32| gray8(9, move |x, _| if (from..to).contains(&x) { 255 } else { 0 });
    let files = Files::from([
        ("a.png".to_string(), column(0, 3)),
        ("b.png".to_string(), column(3, 6)),
        ("c.png".to_string(), column(6, 9)),
    ]);
    let text = small(
        "layers:\n  - name: a\n    material: {}\n    surface: grass\n    weight: a.png\n  - name: b\n    material: {}\n    weight: b.png\n  - name: c\n    material: {}\n    surface: grass\n    weight: c.png\n",
    );
    let c = cells(&text, &files);
    assert_eq!(c.names(), ["grass"]);
    let none = SurfaceCells::NONE;
    // Cells 2 and 5 straddle two layers equally, so the earlier one has them.
    assert_eq!(c.cells()[..8], [0, 0, 0, none, none, none, 0, 0]);
    let expanded: Vec<u8> = c
        .runs()
        .iter()
        .flat_map(|&[count, index]| std::iter::repeat_n(index as u8, count as usize))
        .collect();
    assert_eq!(expanded, c.cells());
}

#[test]
fn weights_and_far_are_identical_at_any_thread_count() {
    let files = fixtures();
    let text = layered(65);
    let run = |threads| {
        par::with_threads(threads, || {
            (
                weights(&text, &files),
                bake_far(&doc(&text), &reader(&files)).unwrap().unwrap(),
            )
        })
    };
    assert_eq!(run(1), run(8));
}

/// `(cache::BAKE_VERSION, hash)` of the layer weights. Changing the maths means bumping the version
/// and re-pinning the hash together; the run on the pinned M4 is owed.
const WEIGHTS_CANARY: (u32, u64) = (3, 0xfdab_0d94_4e8c_64dc);
/// As [`WEIGHTS_CANARY`], for the far grid; the run on the pinned M4 is owed.
const FAR_CANARY: (u32, u64) = (3, 0x826e_3d4e_49b8_7b67);

#[test]
fn layer_weights_and_far_hashes_are_the_cross_arch_canaries() {
    assert_eq!(cache::BAKE_VERSION, WEIGHTS_CANARY.0, "re-pin the hash too");
    assert_eq!(cache::BAKE_VERSION, FAR_CANARY.0, "re-pin the hash too");
    let files = fixtures();
    let text = layered(129);
    let w = weights(&text, &files).content_hash();
    let far = bake_far(&doc(&text), &reader(&files))
        .unwrap()
        .unwrap()
        .content_hash();
    assert_eq!(
        (w, far),
        (WEIGHTS_CANARY.1, FAR_CANARY.1),
        "got weights {w:#018x}, far {far:#018x}; bump BAKE_VERSION with the hashes"
    );
}
