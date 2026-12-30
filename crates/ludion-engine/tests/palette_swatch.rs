//! Integration tests for the palette swatch (`render_palette_swatch`). The GPU tests skip when no
//! adapter is available (`L2003`), matching `model_sheet.rs`.

use std::path::{Path, PathBuf};

use ludion_engine::{SwatchOutcome, SwatchRequest, render_palette_swatch};

/// A one-slice voxel model whose palette is `entries` (glyph, extra yaml), written to a temp dir.
fn model(tag: &str, entries: &[(char, &str)], ramps: &[&str]) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("palette_swatch_{tag}"));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let mut text = format!(
        "format: 1\nkind: voxel\nsize:\n  - {}\n  - 1\n  - 1\npalette:\n",
        entries.len()
    );
    for (glyph, color) in entries {
        text.push_str(&format!("  \"{glyph}\":\n    color: {color}\n"));
    }
    if !ramps.is_empty() {
        text.push_str("ramps:\n");
        for ramp in ramps {
            text.push_str(&format!("  - \"{ramp}\"\n"));
        }
    }
    let row: String = entries.iter().map(|(glyph, _)| *glyph).collect();
    text.push_str(&format!("slices:\n  -\n    - \"{row}\"\n"));
    let path = dir.join("model.voxel.yaml");
    std::fs::write(&path, text).expect("write fixture");
    path
}

fn swatch(path: &Path) -> Option<SwatchOutcome> {
    match render_palette_swatch(&SwatchRequest {
        model: path,
        set: &[],
        rig: None,
    }) {
        Ok(outcome) => Some(outcome),
        Err(errors) if errors.iter().any(|d| d.code.to_string() == "L2003") => None,
        Err(errors) => panic!("swatch failed: {errors:?}"),
    }
}

#[test]
fn needs_gpu_swatch_reads_identical_greys_alike_across_the_panel() {
    let glyphs = "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let entries: Vec<(char, &str)> = glyphs.chars().map(|g| (g, "\"#808080\"")).collect();
    let Some(outcome) = swatch(&model("greys", &entries, &[])) else {
        return;
    };
    let spread = |pick: fn(&ludion_engine::SwatchRow) -> [u8; 3]| {
        (0..3)
            .map(|channel| {
                let values = outcome.rows.iter().map(|row| pick(row)[channel]);
                values.clone().max().unwrap() - values.min().unwrap()
            })
            .max()
            .unwrap()
    };
    let (lit, shaded) = (spread(|row| row.lit), spread(|row| row.shaded));
    println!("lit spread {lit}, shaded spread {shaded}");
    for row in &outcome.rows {
        println!("{} {:?} {:?}", row.glyph, row.lit, row.shaded);
    }
    assert!(lit <= 4, "lit spread {lit}");
    assert!(shaded <= 4, "shaded spread {shaded}");
}

#[test]
fn needs_gpu_swatch_greys_do_not_move_beside_an_emissive_glyph() {
    let glyphs = "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let greys: Vec<(char, &str)> = glyphs.chars().map(|g| (g, "\"#808080\"")).collect();
    let mut glowing = greys.clone();
    glowing[14].1 = "\"#ffaa33\"\n    emissive: 4.5";
    let Some(plain) = swatch(&model("plain", &greys, &[])) else {
        return;
    };
    let mixed = swatch(&model("glow", &glowing, &[])).expect("swatch");
    let moved = plain
        .rows
        .iter()
        .zip(&mixed.rows)
        .filter(|(_, row)| row.emissive.is_none())
        .flat_map(|(a, b)| {
            (0..3).flat_map(move |c| {
                [
                    a.lit[c].abs_diff(b.lit[c]),
                    a.shaded[c].abs_diff(b.shaded[c]),
                ]
            })
        })
        .max()
        .unwrap();
    println!("greys moved {moved}");
    for row in &mixed.rows {
        println!("{} {:?} {:?}", row.glyph, row.lit, row.shaded);
    }
    assert!(moved <= 4, "greys moved {moved}");
}

#[test]
fn needs_gpu_swatch_repeats_byte_for_byte() {
    let entries = [('R', "\"#c03020\""), ('B', "\"#2040c0\"")];
    let path = model("repeat", &entries, &["RB"]);
    let Some(first) = swatch(&path) else {
        return;
    };
    let second = swatch(&path).expect("swatch");
    assert_eq!(first.rows, second.rows);
    assert_eq!(first.image.rgba, second.image.rgba);
    // Each reading comes from its own glyph's tile: palette order is B, R; the ramp's is R, B.
    let glyphs: Vec<&str> = first.rows.iter().map(|row| row.glyph.as_str()).collect();
    assert_eq!(glyphs, ["R", "B"]);
    for (row, strongest, weakest) in [(&first.rows[0], 0, 2), (&first.rows[1], 2, 0)] {
        assert!(row.lit[strongest] > row.lit[weakest], "{row:?}");
        assert!(row.shaded[strongest] > row.shaded[weakest], "{row:?}");
    }
}
