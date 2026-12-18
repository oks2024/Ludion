//! SDF text coverage: thin strokes keep their ink at every sub-pixel offset, large edges stay one
//! pixel wide, and the alpha-0 padding stays empty however far the text is minified.

use ludion_font::GlyphQuad;

use crate::scene::{GlyphOutline, GlyphShadow, TextRun};

use super::*;

/// The synthetic face's baked em and spread in texels (the gallery's Inter bake).
const EM: f32 = 56.0;
const SPREAD: u32 = 6;
const ATLAS: [u32; 2] = [128, 64];

/// An axis-aligned bar `[left, top, right, bottom]`.
type Bar = [f32; 4];

/// One synthetic glyph: its atlas cell (spread padding included) and its disjoint bars in cell
/// texels, so the signed distance is exact.
struct Glyph {
    name: &'static str,
    origin: [u32; 2],
    cell: [u32; 2],
    bars: [Bar; 3],
}

impl Glyph {
    /// Three horizontal bars as thin as a cap "P"/"E" bar.
    fn upper() -> Glyph {
        let (pad, t, w, gap) = (SPREAD as f32, 0.065 * EM, 0.6 * EM, 0.25 * EM);
        let bar = |i: f32| {
            let top = pad + i * (t + gap);
            [pad, top, pad + w, top + t]
        };
        Glyph::new("upper", [0, 0], [bar(0.0), bar(1.0), bar(2.0)])
    }

    /// Three vertical bars as thin as x-height stems.
    fn lower() -> Glyph {
        let (pad, t, h, gap) = (SPREAD as f32, 0.075 * EM, 0.5 * EM, 0.25 * EM);
        let bar = |i: f32| {
            let left = pad + i * (t + gap);
            [left, pad, left + t, pad + h]
        };
        Glyph::new("lower", [64, 0], [bar(0.0), bar(1.0), bar(2.0)])
    }

    fn new(name: &'static str, origin: [u32; 2], bars: [Bar; 3]) -> Glyph {
        let pad = SPREAD as f32;
        let cell = [
            (bars[2][2] + pad).ceil() as u32,
            (bars[2][3] + pad).ceil() as u32,
        ];
        Glyph {
            name,
            origin,
            cell,
            bars,
        }
    }

    /// Signed distance in texels, positive inside.
    fn distance(&self, x: f32, y: f32) -> f32 {
        let mut outside = f32::MAX;
        for [l, t, r, b] in self.bars {
            let inside = (x - l).min(r - x).min(y - t).min(b - y);
            if inside >= 0.0 {
                return inside;
            }
            let (dx, dy) = ((l - x).max(x - r).max(0.0), (t - y).max(y - b).max(0.0));
            outside = outside.min(dx.hypot(dy));
        }
        -outside
    }

    /// A small ink mark in the middle of a wide cell, so most of the cell is alpha 0.
    fn lone() -> Glyph {
        let bar = |top: f32| [24.0, top, 40.0, top + 4.0];
        Glyph {
            name: "lone",
            origin: [0, 0],
            cell: [64, 64],
            bars: [bar(24.0), bar(30.0), bar(36.0)],
        }
    }

    /// The `[left, top, right, bottom]` of the quad at `at`.
    fn screen_cell(&self, at: [f32; 2], size: f32) -> Bar {
        let cell = [0.0, 0.0, self.cell[0] as f32, self.cell[1] as f32];
        Glyph::on_screen(cell, at, size)
    }

    /// The quad drawing this glyph at `size` px with its cell's top-left corner at `at`.
    fn quad(&self, at: [f32; 2], size: f32) -> GlyphQuad {
        let s = size / EM;
        let [ox, oy] = self.origin;
        let [w, h] = self.cell;
        GlyphQuad {
            ch: 'x',
            pos: [at[0], at[1], at[0] + w as f32 * s, at[1] + h as f32 * s],
            uv: [
                ox as f32 / ATLAS[0] as f32,
                oy as f32 / ATLAS[1] as f32,
                (ox + w) as f32 / ATLAS[0] as f32,
                (oy + h) as f32 / ATLAS[1] as f32,
            ],
            face: 0,
            rule: None,
        }
    }

    /// `bar` in screen pixels for the quad at `at`.
    fn on_screen(bar: Bar, at: [f32; 2], size: f32) -> Bar {
        let s = size / EM;
        [
            at[0] + bar[0] * s,
            at[1] + bar[1] * s,
            at[0] + bar[2] * s,
            at[1] + bar[3] * s,
        ]
    }
}

/// The exact area of pixel `(x, y)` covered by `bar`.
fn pixel_area(bar: Bar, x: u32, y: u32) -> f64 {
    let overlap =
        |lo: f32, hi: f32, p: u32| f64::from((hi.min(p as f32 + 1.0) - lo.max(p as f32)).max(0.0));
    overlap(bar[0], bar[2], x) * overlap(bar[1], bar[3], y)
}

fn atlas(glyphs: &[Glyph]) -> Arc<TextureImage> {
    let mut rgba = [255, 255, 255, 0].repeat((ATLAS[0] * ATLAS[1]) as usize);
    for g in glyphs {
        for y in 0..g.cell[1] {
            for x in 0..g.cell[0] {
                let d = g.distance(x as f32 + 0.5, y as f32 + 0.5);
                let a = (0.5 + d / (2.0 * SPREAD as f32)).clamp(0.0, 1.0);
                let i = ((g.origin[1] + y) * ATLAS[0] + g.origin[0] + x) as usize;
                rgba[i * 4 + 3] = (a * 255.0).round() as u8;
            }
        }
    }
    Arc::new(TextureImage {
        width: ATLAS[0],
        height: ATLAS[1],
        rgba,
        hash: 0x5DF0_C0F5,
        filter_linear: true,
        premultiplied_on_load: false,
        mean: [1.0; 4],
    })
}

/// The synthetic face as a renderer reads it.
const FACE: FontDraw = FontDraw {
    texture: 0,
    sdf: true,
    spread_px: SPREAD,
};

fn ui_run(
    quads: Vec<GlyphQuad>,
    outline: Option<GlyphOutline>,
    shadow: Option<GlyphShadow>,
    rotation: crate::UiRotation,
) -> UiInstance {
    UiInstance::Text {
        color: [1.0; 4],
        text: String::new(),
        quads,
        font: Some(FACE),
        clip: UiClip::NONE,
        outline,
        shadow,
        rotation,
    }
}

/// White SDF text over an empty scene, read back as per-pixel coverage.
struct Coverage {
    width: u32,
    values: Vec<f64>,
}

impl Coverage {
    fn draw(
        renderer: &Renderer,
        glyphs: &[Glyph],
        quads: Vec<GlyphQuad>,
        extent: [u32; 2],
    ) -> Self {
        Coverage::of(renderer, glyphs, extent, |scene| {
            scene.ui = vec![ui_run(quads, None, None, crate::UiRotation::NONE)];
        })
    }

    fn of(
        renderer: &Renderer,
        glyphs: &[Glyph],
        extent: [u32; 2],
        add_text: impl FnOnce(&mut RenderScene),
    ) -> Self {
        let [w, h] = extent;
        let mut bare = RenderScene::empty((w, h));
        bare.camera = origin_camera(w, h);
        bare.textures = vec![atlas(glyphs)];
        let mut scene = bare.clone();
        add_text(&mut scene);
        let render = |scene: &RenderScene| {
            renderer
                .render(scene, FrameSize::native(w, h))
                .expect("render succeeds")
        };
        let (under, over) = (render(&bare), render(&scene));
        let values = under
            .rgba
            .chunks_exact(4)
            .zip(over.rgba.chunks_exact(4))
            .map(|(u, o)| {
                let base = linear_from_srgb8(u[0]);
                (linear_from_srgb8(o[0]) - base) / (1.0 - base)
            })
            .collect();
        Coverage { width: w, values }
    }

    /// The highest coverage over the pixels whose centre samples nothing but alpha 0, for a
    /// `glyph` cell filling the screen rect `cell`; with how many such pixels lie in the quad.
    fn padding(&self, glyph: &Glyph, cell: Bar) -> (f64, usize) {
        // A texel and a half past the spread: every texel the bilinear tap reads is 0.
        let empty = -(SPREAD as f32 + 1.5);
        let (mut worst, mut in_quad) = (0.0_f64, 0);
        for (i, &value) in self.values.iter().enumerate() {
            let (x, y) = (i as u32 % self.width, i as u32 / self.width);
            let tx = (x as f32 + 0.5 - cell[0]) / (cell[2] - cell[0]) * glyph.cell[0] as f32;
            let ty = (y as f32 + 0.5 - cell[1]) / (cell[3] - cell[1]) * glyph.cell[1] as f32;
            if glyph.distance(tx, ty) >= empty {
                continue;
            }
            let inside = (0.0..glyph.cell[0] as f32).contains(&tx)
                && (0.0..glyph.cell[1] as f32).contains(&ty);
            in_quad += usize::from(inside);
            worst = worst.max(value.abs());
        }
        (worst, in_quad)
    }

    fn ink(&self) -> f64 {
        self.values.iter().sum()
    }

    fn at(&self, x: u32, y: u32) -> f64 {
        self.values[(y * self.width + x) as usize]
    }
}

/// At 12-14 px the bars are under a pixel thick: each keeps its ink, whatever the sub-pixel offset.
#[test]
fn needs_gpu_sdf_small_text_keeps_every_stroke() {
    let renderer = match Renderer::new() {
        Ok(r) => r,
        Err(d) if ludion_core::require_gpu::is_no_adapter(std::slice::from_ref(&d)) => {
            eprintln!("SKIPPED sdf_small_text_keeps_every_stroke: no GPU adapter");
            return;
        }
        Err(d) => panic!("renderer init failed: {d:?}"),
    };
    const REGION: u32 = 24;
    const COLUMNS: u32 = 12;
    const BAR_TOLERANCE: f64 = 0.18;
    const GLYPH_TOLERANCE: f64 = 0.15;
    const MIN_PEAK: f64 = 0.35;
    let glyphs = [Glyph::upper(), Glyph::lower()];
    let offsets = [0.0, 0.25, 0.5, 0.75];
    let mut cases = Vec::new();
    for size in [12.0_f32, 13.3, 14.0] {
        for dx in offsets {
            for dy in offsets {
                for glyph in &glyphs {
                    let n = cases.len() as u32;
                    let at = [
                        ((n % COLUMNS) * REGION + 4) as f32 + dx,
                        ((n / COLUMNS) * REGION + 4) as f32 + dy,
                    ];
                    cases.push((size, [dx, dy], glyph, at));
                }
            }
        }
    }
    let rows = (cases.len() as u32).div_ceil(COLUMNS);
    let quads = cases
        .iter()
        .map(|&(size, _, glyph, at)| glyph.quad(at, size))
        .collect();
    let cov = Coverage::draw(&renderer, &glyphs, quads, [COLUMNS * REGION, rows * REGION]);

    let mut failures = Vec::new();
    let (mut worst_bar, mut worst_glyph, mut lowest_peak) = (0.0_f64, 0.0_f64, f64::MAX);
    for &(size, offset, glyph, at) in &cases {
        let (mut total, mut total_area) = (0.0, 0.0);
        for (i, bar) in glyph.bars.into_iter().enumerate() {
            let screen = Glyph::on_screen(bar, at, size);
            let (mut sum, mut area, mut peak) = (0.0, 0.0, 0.0_f64);
            for y in (screen[1].floor() as u32 - 1)..(screen[3].ceil() as u32 + 1) {
                for x in (screen[0].floor() as u32 - 1)..(screen[2].ceil() as u32 + 1) {
                    sum += cov.at(x, y);
                    area += pixel_area(screen, x, y);
                    peak = peak.max(cov.at(x, y));
                }
            }
            total += sum;
            total_area += area;
            let error = sum / area - 1.0;
            worst_bar = if error.abs() > worst_bar.abs() {
                error
            } else {
                worst_bar
            };
            lowest_peak = lowest_peak.min(peak);
            if error.abs() > BAR_TOLERANCE || peak < MIN_PEAK {
                failures.push(format!(
                    "{size} px, offset {offset:?}, {} bar {i}: coverage {sum:.3} vs area \
                     {area:.3} ({:+.1} %), peak {peak:.3}",
                    glyph.name,
                    error * 100.0,
                ));
            }
        }
        let error = total / total_area - 1.0;
        worst_glyph = if error.abs() > worst_glyph.abs() {
            error
        } else {
            worst_glyph
        };
        if error.abs() > GLYPH_TOLERANCE {
            failures.push(format!(
                "{size} px, offset {offset:?}, {} total: coverage {total:.3} vs area \
                 {total_area:.3} ({:+.1} %)",
                glyph.name,
                error * 100.0,
            ));
        }
    }
    let worst = format!(
        "worst bar {:+.1} %, worst glyph {:+.1} %, lowest bar peak {lowest_peak:.3}",
        worst_bar * 100.0,
        worst_glyph * 100.0,
    );
    eprintln!("sdf small text: {worst}");
    assert!(
        failures.is_empty(),
        "{} failures ({worst}):\n{}",
        failures.len(),
        failures.join("\n"),
    );
}

/// At 96 px a horizontal edge crosses a column in one intermediate pixel, at the exact area.
#[test]
fn needs_gpu_sdf_large_text_edges_stay_one_pixel() {
    let renderer = match Renderer::new() {
        Ok(r) => r,
        Err(d) if ludion_core::require_gpu::is_no_adapter(std::slice::from_ref(&d)) => {
            eprintln!("SKIPPED sdf_large_text_edges_stay_one_pixel: no GPU adapter");
            return;
        }
        Err(d) => panic!("renderer init failed: {d:?}"),
    };
    const SIZE: f32 = 96.0;
    const EXTENT: u32 = 112;
    const TOLERANCE: f64 = 0.08;
    let glyphs = [Glyph::upper()];
    let glyph = &glyphs[0];
    let mut failures = Vec::new();
    let mut worst = 0.0_f64;
    for dx in [0.25, 0.5] {
        for dy in [0.25, 0.5] {
            let at = [8.0 + dx, 8.0 + dy];
            let quads = vec![glyph.quad(at, SIZE)];
            let cov = Coverage::draw(&renderer, &glyphs, quads, [EXTENT; 2]);
            let bars = glyph.bars.map(|bar| Glyph::on_screen(bar, at, SIZE));
            // Columns clear of the bar ends: the distance field rounds corners over ~2 texels.
            let clear = 2.0 * SIZE / EM;
            let columns = (bars[0][0] + clear).ceil() as u32..(bars[0][2] - clear) as u32;
            for x in columns {
                for (i, bar) in bars.into_iter().enumerate() {
                    for (edge, row) in [("top", bar[1]), ("bottom", bar[3])] {
                        let row = row as u32;
                        let soft = (row - 2..=row + 2)
                            .filter(|&y| (0.03..0.97).contains(&cov.at(x, y)))
                            .count();
                        if soft > 1 {
                            failures.push(format!(
                                "offset {:?}, bar {i} {edge}, column {x}: {soft} soft pixels",
                                [dx, dy],
                            ));
                        }
                    }
                }
                for y in 0..EXTENT {
                    let area: f64 = bars.iter().map(|&bar| pixel_area(bar, x, y)).sum();
                    let got = cov.at(x, y);
                    worst = worst.max((got - area).abs());
                    if (got - area).abs() > TOLERANCE {
                        failures.push(format!(
                            "offset {:?}, pixel ({x}, {y}): coverage {got:.3} vs area {area:.3}",
                            [dx, dy],
                        ));
                    }
                }
            }
        }
    }
    eprintln!("sdf large text: worst pixel error {worst:.3}");
    assert!(
        failures.is_empty(),
        "{} failures (worst pixel error {worst:.3}):\n{}",
        failures.len(),
        failures[..failures.len().min(40)].join("\n"),
    );
}

/// The coverage an empty pixel may read back.
const EMPTY: f64 = 1.0 / 255.0;

/// Minified far past the spread (4 and 2 px), a UI glyph's alpha-0 padding draws nothing.
#[test]
fn needs_gpu_sdf_minified_text_leaves_the_padding_empty() {
    let Some(renderer) = skip_or_renderer("sdf_minified_text_leaves_the_padding_empty") else {
        return;
    };
    let glyphs = [Glyph::lone()];
    let glyph = &glyphs[0];
    let mut failures = Vec::new();
    let mut worst = 0.0_f64;
    for size in [4.0_f32, 2.0] {
        for offset in [0.0_f32, 0.25, 0.5, 0.75] {
            let at = [4.0 + offset, 4.0 + offset];
            let cov = Coverage::draw(&renderer, &glyphs, vec![glyph.quad(at, size)], [16; 2]);
            let (leak, pixels) = cov.padding(glyph, glyph.screen_cell(at, size));
            assert!(pixels > 0 && cov.ink() > 0.0, "{size} px checks nothing");
            worst = worst.max(leak);
            if leak > EMPTY {
                failures.push(format!("{size} px, offset {offset}: padding {leak:.3}"));
            }
        }
    }
    eprintln!("sdf minified UI text: worst padding coverage {worst:.3}");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The same for an outline and its soft shadow, whose ramps sit lower in the field.
#[test]
fn needs_gpu_sdf_minified_outline_and_shadow_leave_the_padding_empty() {
    let Some(renderer) =
        skip_or_renderer("sdf_minified_outline_and_shadow_leave_the_padding_empty")
    else {
        return;
    };
    let glyphs = [Glyph::lone()];
    let glyph = &glyphs[0];
    let outline = GlyphOutline {
        color: [1.0; 4],
        texels: 3.0,
    };
    let shadow = GlyphShadow {
        offset_px: [0.0; 2],
        color: [1.0; 4],
        softness: 1.0,
    };
    let mut failures = Vec::new();
    for (what, shadow) in [("outline", None), ("soft shadow", Some(shadow))] {
        let at = [4.25, 4.25];
        let cov = Coverage::of(&renderer, &glyphs, [16; 2], |scene| {
            let quads = vec![glyph.quad(at, 4.0)];
            scene.ui = vec![ui_run(
                quads,
                Some(outline),
                shadow,
                crate::UiRotation::NONE,
            )];
        });
        let (leak, pixels) = cov.padding(glyph, glyph.screen_cell(at, 4.0));
        assert!(pixels > 0 && cov.ink() > 0.0, "{what} checks nothing");
        eprintln!("sdf minified {what}: worst padding coverage {leak:.3}");
        if leak > EMPTY {
            failures.push(format!("{what}: padding {leak:.3}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// World text, minified evenly or squeezed along one axis as at a grazing angle, leaves its
/// alpha-0 padding empty.
#[test]
fn needs_gpu_sdf_minified_world_text_leaves_the_padding_empty() {
    let Some(renderer) = skip_or_renderer("sdf_minified_world_text_leaves_the_padding_empty")
    else {
        return;
    };
    const EXTENT: u32 = 64;
    const DISTANCE: f32 = 5.0;
    let glyphs = [Glyph::lone()];
    let glyph = &glyphs[0];
    // World units to pixels on the plane at `DISTANCE`, through `origin_camera`'s 60 degrees.
    let half = EXTENT as f32 / 2.0;
    let px = half / (DISTANCE * 30.0_f32.to_radians().tan());
    let small = |size: f32| glyph.screen_cell([30.25, 30.25], size);
    let mut failures = Vec::new();
    for (what, cell) in [
        ("4 px", small(4.0)),
        ("2 px", small(2.0)),
        ("grazing", [16.25, 30.25, 48.25, 32.25]),
    ] {
        let mut quad = glyph.quad([0.0; 2], EM);
        quad.pos = [
            (cell[0] - half) / px,
            (half - cell[1]) / px,
            (cell[2] - half) / px,
            (half - cell[3]) / px,
        ];
        let cov = Coverage::of(&renderer, &glyphs, [EXTENT; 2], |scene| {
            scene.texts = vec![TextRun {
                position: Vec3::new(0.0, 0.0, -DISTANCE),
                size: 1.0,
                color: [1.0; 4],
                text: String::new(),
                quads: vec![quad],
                extent: [1.0; 2],
                font: Some(FACE),
            }];
        });
        let (leak, pixels) = cov.padding(glyph, cell);
        assert!(pixels > 0 && cov.ink() > 0.0, "{what} checks nothing");
        eprintln!("sdf world text, {what}: worst padding coverage {leak:.3}");
        if leak > EMPTY {
            failures.push(format!("{what}: padding {leak:.3}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A run turned 30 degrees keeps its sub-pixel strokes' ink and draws nothing past them.
#[test]
fn needs_gpu_sdf_rotated_small_text_keeps_strokes_and_empty_padding() {
    let Some(renderer) = skip_or_renderer("sdf_rotated_small_text_keeps_strokes_and_empty_padding")
    else {
        return;
    };
    const EXTENT: u32 = 32;
    const SIZE: f32 = 13.3;
    const TAPS: u32 = 16;
    const BAR_TOLERANCE: f64 = 0.18;
    let glyphs = [Glyph::upper(), Glyph::lower()];
    let radians = 30.0_f32.to_radians();
    let (sin, cos) = radians.sin_cos();
    let mut failures = Vec::new();
    let (mut worst_bar, mut worst_padding) = (0.0_f64, 0.0_f64);
    for glyph in &glyphs {
        for offset in [0.0_f32, 0.25, 0.5, 0.75] {
            let at = [10.0 + offset, 10.0 + offset];
            let pivot_px = [16.0, 16.0];
            let cov = Coverage::of(&renderer, &glyphs, [EXTENT; 2], |scene| {
                scene.ui = vec![ui_run(
                    vec![glyph.quad(at, SIZE)],
                    None,
                    None,
                    crate::UiRotation { radians, pivot_px },
                )];
            });
            // A screen point in the run's unturned frame.
            let unturned = |x: f32, y: f32| {
                let (dx, dy) = (x - pivot_px[0], y - pivot_px[1]);
                [
                    pivot_px[0] + cos * dx + sin * dy,
                    pivot_px[1] - sin * dx + cos * dy,
                ]
            };
            let within = |p: [f32; 2], bar: Bar, grow: f32| {
                (bar[0] - grow..bar[2] + grow).contains(&p[0])
                    && (bar[1] - grow..bar[3] + grow).contains(&p[1])
            };
            let bars = glyph.bars.map(|bar| Glyph::on_screen(bar, at, SIZE));
            let ink = [bars[0][0], bars[0][1], bars[2][2], bars[2][3]];
            for (i, bar) in bars.into_iter().enumerate() {
                let (mut sum, mut area) = (0.0, 0.0);
                for y in 0..EXTENT {
                    for x in 0..EXTENT {
                        if !within(unturned(x as f32 + 0.5, y as f32 + 0.5), bar, 1.5) {
                            continue;
                        }
                        sum += cov.at(x, y);
                        let mut hits = 0;
                        for n in 0..TAPS * TAPS {
                            let tap = |k: u32| (k as f32 + 0.5) / TAPS as f32;
                            let p = unturned(x as f32 + tap(n % TAPS), y as f32 + tap(n / TAPS));
                            hits += u32::from(within(p, bar, 0.0));
                        }
                        area += f64::from(hits) / f64::from(TAPS * TAPS);
                    }
                }
                let error = sum / area - 1.0;
                worst_bar = if error.abs() > worst_bar.abs() {
                    error
                } else {
                    worst_bar
                };
                if error.abs() > BAR_TOLERANCE {
                    failures.push(format!(
                        "{} bar {i}, offset {offset}: coverage {sum:.3} vs area {area:.3}",
                        glyph.name,
                    ));
                }
            }
            for y in 0..EXTENT {
                for x in 0..EXTENT {
                    if within(unturned(x as f32 + 0.5, y as f32 + 0.5), ink, 1.0) {
                        continue;
                    }
                    worst_padding = worst_padding.max(cov.at(x, y).abs());
                }
            }
        }
    }
    eprintln!(
        "sdf rotated text: worst bar {:+.1} %, worst padding coverage {worst_padding:.3}",
        worst_bar * 100.0,
    );
    assert!(worst_padding <= EMPTY, "padding {worst_padding:.3}");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
