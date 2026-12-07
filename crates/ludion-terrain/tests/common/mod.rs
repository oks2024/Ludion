//! Shared fixtures: documents, PNG encoders and a reader over in-memory files.
#![allow(dead_code)]

use std::collections::BTreeMap;

use ludion_terrain::{HeightGrid, TerrainDocument, bake, parse};

pub fn png(
    width: u32,
    height: u32,
    color: png::ColorType,
    depth: png::BitDepth,
    raw: &[u8],
) -> Vec<u8> {
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, width, height);
    enc.set_color(color);
    enc.set_depth(depth);
    enc.write_header().unwrap().write_image_data(raw).unwrap();
    out
}

/// A 16-bit gray PNG; `value(ix, iz)` gives each pixel.
pub fn gray16(side: u32, value: impl Fn(u32, u32) -> u16) -> Vec<u8> {
    let mut raw = Vec::new();
    for z in 0..side {
        for x in 0..side {
            raw.extend(value(x, z).to_be_bytes());
        }
    }
    png(
        side,
        side,
        png::ColorType::Grayscale,
        png::BitDepth::Sixteen,
        &raw,
    )
}

/// An 8-bit gray PNG.
pub fn gray8(side: u32, value: impl Fn(u32, u32) -> u8) -> Vec<u8> {
    let raw: Vec<u8> = (0..side * side)
        .map(|i| value(i % side, i / side))
        .collect();
    png(
        side,
        side,
        png::ColorType::Grayscale,
        png::BitDepth::Eight,
        &raw,
    )
}

pub type Files = BTreeMap<String, Vec<u8>>;

pub fn reader(files: &Files) -> impl Fn(&str) -> Result<Vec<u8>, String> + '_ {
    move |path| {
        files
            .get(path)
            .cloned()
            .ok_or_else(|| "no such file".to_string())
    }
}

pub fn head(size: u32, spacing: &str) -> String {
    format!("format: 1\nkind: terrain\nsize:\n  - {size}\n  - {size}\nspacing: {spacing}\n")
}

pub fn doc(text: &str) -> TerrainDocument {
    parse(text).unwrap_or_else(|e| panic!("{e:#?}\n{text}"))
}

/// Bakes a document with no files.
pub fn bake_text(text: &str) -> HeightGrid {
    let none = Files::new();
    bake(&doc(text), &reader(&none)).unwrap_or_else(|e| panic!("{e:#?}"))
}

pub fn fixtures() -> Files {
    let mut files = Files::new();
    files.insert(
        "height.png".into(),
        gray16(17, |x, z| {
            (((x * 131 + z * 57 + x * z * 7) % 1024) * 64) as u16
        }),
    );
    files.insert(
        "mask.png".into(),
        gray8(9, |x, z| ((x * 29 + z * 13) % 256) as u8),
    );
    files.insert(
        "paint.png".into(),
        gray8(5, |x, z| ((x * 61 + z * 17) % 256) as u8),
    );
    files
}

/// A document using every step and every mask term.
pub fn everything(size: u32) -> String {
    format!(
        "{}seed: 11
paths:
  - name: river
    points:
      - - -14.0
        - -10.0
      - - 0.0
        - 2.0
      - - 14.0
        - -6.0
    width: 3.0
    bank: 2.0
    profile: v
    water:
      - 1.0
      - 0.5
      - 0.0
  - name: road
    points:
      - - -12.0
        - 12.0
      - - 12.0
        - 8.0
    width: 2.0
    bank: 1.5
    profile: flat
heights:
  - op: noise
    type: smooth
    scale: 20.0
    height: 5.0
    octaves: 5
    seed: 7
  - op: noise
    type: ridged
    scale: 12.0
    height: 2.0
    mask:
      noise:
        scale: 9.0
        threshold: 0.5
        fade: 0.2
      slope:
        max: 40.0
        fade: 10.0
  - op: image
    file: height.png
    low: 0.0
    high: 3.0
    mask:
      image: mask.png
  - op: stamp
    at:
      - 5.0
      - 5.0
    radius: 6.0
    height: 3.0
    mask:
      path:
        path: river
        min: 0.0
        max: 6.0
        fade: 2.0
  - op: pad
    at:
      - -8.0
      - 6.0
    size:
      - 6.0
      - 4.0
    yaw: 30.0
    level: 2.0
    falloff: 3.0
  - op: path
    path: river
    mode: cut
    depth: 1.5
  - op: path
    path: road
    mode: raise
    depth: 0.5
  - op: smooth
    radius: 1.0
  - op: clamp
    min: -2.0
    max: 8.0
  - op: relax
    max_slope: 35.0
    passes: 4
    mask:
      height:
        min: -1.0
        fade: 1.0
",
        head(size, "0.5")
    )
}

/// [`everything`] plus height, slope, path and noise layer rules, a painted weight and a far ring.
pub fn layered(size: u32) -> String {
    format!(
        "{}layers:
  - name: grass
    material: {{}}
    surface: grass
  - name: rock
    material: {{}}
    surface: stone
    rule:
      slope:
        min: 20.0
        fade: 10.0
  - name: snow
    material: {{}}
    rule:
      height:
        min: 3.0
        fade: 1.0
      noise:
        scale: 6.0
        threshold: 0.45
        fade: 0.3
  - name: mud
    material: {{}}
    surface: mud
    rule:
      path:
        path: river
        max: 1.0
        fade: 2.0
  - name: moss
    material: {{}}
    surface: grass
    weight: paint.png
far:
  width: 24.0
  spacing: 2.0
",
        everything(size)
    )
}
