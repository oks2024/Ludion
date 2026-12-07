//! Timing of a 1025 x 1025 bake, 1 m spacing: hills, ridged noise, a river cut with water, smooth
//! and relax. Ignored by default; run it in release on an idle machine:
//!
//! ```text
//! cargo test -p ludion-terrain --release --test bake_timing -- --ignored --nocapture
//! ```
//!
//! The goal is under a second on the RTX 3090 box; nothing is asserted.

mod common;

use std::time::Instant;

use common::*;
use ludion_core::par;
use ludion_terrain::bake;

// The wall clock only reports a timing; it never feeds the bake.
#[allow(clippy::disallowed_methods)]
#[test]
#[ignore = "timing: run in release on an idle machine"]
fn bake_1025_timing() {
    let text = format!(
        "{}seed: 3
paths:
  - name: river
    points:
      - - -400.0
        - -300.0
      - - -100.0
        - 50.0
      - - 200.0
        - -80.0
      - - 450.0
        - 300.0
    width: 12.0
    bank: 10.0
    water:
      - 4.0
heights:
  - op: noise
    type: smooth
    scale: 300.0
    height: 40.0
    octaves: 6
  - op: noise
    type: ridged
    scale: 120.0
    height: 15.0
    octaves: 5
  - op: stamp
    at:
      - 100.0
      - 100.0
    radius: 150.0
    height: 20.0
  - op: path
    path: river
    mode: cut
    depth: 2.0
  - op: smooth
    radius: 3.0
  - op: relax
    max_slope: 40.0
    passes: 8
",
        head(1025, "1.0")
    );
    let document = doc(&text);
    let none = Files::new();
    let mut ms: Vec<f64> = (0..5)
        .map(|_| {
            let start = Instant::now();
            let grid = bake(&document, &reader(&none)).unwrap();
            assert_eq!(grid.size(), [1025, 1025]);
            start.elapsed().as_secs_f64() * 1000.0
        })
        .collect();
    ms.sort_by(|a, b| a.total_cmp(b));
    println!(
        "bake 1025x1025: median {:.1} ms (min {:.1}, max {:.1}) on {} threads",
        ms[2],
        ms[0],
        ms[4],
        par::threads()
    );
}
