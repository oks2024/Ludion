//! The palette swatch: each authored colour beside what the model sheet's studio shows for it on a
//! lit face and on a shaded one.
//!
//! The studio's sun, sky ambient and fill light have no CPU twin, so the numbers are measured: a
//! flat panel carrying every glyph goes through [`render_model_sheet`] and its pixels are read back,
//! which follows the rig and the tonemap by construction.

use std::path::Path;

use ludion_core::codes::code;
use ludion_core::color::{hex_of_linear, nearest_hex};
use ludion_core::diagnostics::Diagnostic;
use ludion_core::math::glam::Vec3;
use ludion_renderer::RenderedImage;
use ludion_scene::{AppliedOverride, PaletteEntry, SceneOverride, VoxelDocument};

use crate::model_sheet::{load_assembly_beside, load_voxel_beside, temp_stage, write_staged};
use crate::voxel_sheet::{
    BACKGROUND, LABEL_MARGIN, LABEL_SCALE, fill, fill_block, near_square, stamp_text,
};
use crate::{ModelSheetRequest, ModelView, model_camera, render_model_sheet};

/// Cells along one side of a glyph's tile on the panel.
const TILE: u32 = 6;
/// The panel's render size, square.
const PANEL_PX: u32 = 960;
/// Glyphs on one line of the picture.
const PER_LINE: usize = 12;
const CHIP_W: u32 = 140;
const CHIP_H: u32 = 48;
/// One glyph's column: its chip and a gap.
const COLUMN_W: u32 = CHIP_W + 8;
const LINE_H: u32 = 8 * LABEL_SCALE + 4;
const MARGIN: u32 = 12;
const TEXT: [u8; 4] = [200, 200, 208, 255];

/// What to measure.
///
/// # Example
///
/// ```no_run
/// use std::path::Path;
///
/// use ludion_engine::{SwatchRequest, render_palette_swatch};
///
/// let request = SwatchRequest {
///     model: Path::new("tree.voxel.yaml"),
///     set: &[],
///     rig: None,
/// };
/// for row in render_palette_swatch(&request).expect("swatch").rows {
///     println!("{} lit {:?} shaded {:?}", row.glyph, row.lit, row.shaded);
/// }
/// ```
#[derive(Clone, Copy, Debug)]
pub struct SwatchRequest<'a> {
    /// A voxel model or voxel assembly document.
    pub model: &'a Path,
    /// Palette overrides, applied before measuring.
    pub set: &'a [SceneOverride],
    /// A lighting rig scene replacing the studio's.
    pub rig: Option<&'a Path>,
}

/// One glyph of the swatch. A glyph listed by two ramps has two rows.
#[derive(Clone, Debug, PartialEq)]
pub struct SwatchRow {
    /// The index in the document's `ramps`, or `None` for a glyph in no ramp.
    pub ramp: Option<usize>,
    /// The palette glyph.
    pub glyph: String,
    /// The linear RGBA the palette holds, after overrides.
    pub authored: [f64; 4],
    /// The sRGB bytes of a flat face turned to the sun.
    pub lit: [u8; 3],
    /// The sRGB bytes of a flat face turned away from it.
    pub shaded: [u8; 3],
    /// The entry's emissive multiplier.
    pub emissive: Option<f64>,
}

impl SwatchRow {
    /// The authored colour as hex, marked `~` when the palette's floats are not exactly that hex.
    pub fn authored_hex(&self) -> String {
        spelled(self.authored)
    }
}

fn spelled(rgba: [f64; 4]) -> String {
    let mark = if hex_of_linear(rgba).is_some() {
        ""
    } else {
        "~"
    };
    format!("{mark}{}", nearest_hex(rgba))
}

/// The measured rows and the composed picture.
#[derive(Debug)]
pub struct SwatchOutcome {
    /// Every ramp in document order, then the glyphs in no ramp.
    pub rows: Vec<SwatchRow>,
    /// The document's ramps, which [`SwatchRow::ramp`] indexes.
    pub ramps: Vec<String>,
    /// The chips: authored over lit over shaded.
    pub image: RenderedImage,
    /// The GPU that measured.
    pub adapter: String,
    /// What each override changed.
    pub applied: Vec<AppliedOverride>,
}

/// The document's palette and ramps after overrides.
struct Palette {
    entries: Vec<PaletteEntry>,
    ramps: Vec<String>,
    applied: Vec<AppliedOverride>,
}

/// Measures every palette entry of a voxel model or assembly and composes the swatch.
///
/// # Errors
/// `L1117` for a file that cannot be read or a document with no palette, the document's own
/// validation errors, `L4008` for a bad override, and the sheet's errors (`L2003` without a GPU).
pub fn render_palette_swatch(request: &SwatchRequest) -> Result<SwatchOutcome, Vec<Diagnostic>> {
    let palette = read_palette(request.model, request.set)?;
    let entries = &palette.entries;

    // Emissive glyphs bloom onto their neighbours, so they get a panel of their own. Within it one
    // may still read a little brighter beside another.
    let mut lit = vec![[0; 3]; entries.len()];
    let mut shaded = vec![[0; 3]; entries.len()];
    let mut adapter = String::new();
    let stage = temp_stage();
    for glows in [false, true] {
        let indices: Vec<usize> = (0..entries.len())
            .filter(|&i| entries[i].emissive.is_some_and(|e| e > 0.0) == glows)
            .collect();
        if indices.is_empty() {
            continue;
        }
        let group: Vec<PaletteEntry> = indices.iter().map(|&i| entries[i].clone()).collect();
        let panel = measure_panel(&stage.root, &group, request.rig)?;
        for (&index, value) in indices.iter().zip(panel.lit) {
            lit[index] = value;
        }
        for (&index, value) in indices.iter().zip(panel.shaded) {
            shaded[index] = value;
        }
        adapter = panel.adapter;
    }

    let row = |ramp: Option<usize>, index: usize| SwatchRow {
        ramp,
        glyph: entries[index].glyph.clone(),
        authored: entries[index].color,
        lit: lit[index],
        shaded: shaded[index],
        emissive: entries[index].emissive,
    };
    let mut measured = Vec::new();
    for (ramp, glyphs) in palette.ramps.iter().enumerate() {
        for glyph in glyphs.chars() {
            let glyph = glyph.to_string();
            if let Some(index) = entries.iter().position(|entry| entry.glyph == glyph) {
                measured.push(row(Some(ramp), index));
            }
        }
    }
    for (index, entry) in entries.iter().enumerate() {
        if !palette
            .ramps
            .iter()
            .any(|ramp| ramp.contains(entry.glyph.as_str()))
        {
            measured.push(row(None, index));
        }
    }

    let image = compose(&measured, &palette.ramps);
    Ok(SwatchOutcome {
        rows: measured,
        ramps: palette.ramps,
        image,
        adapter,
        applied: palette.applied,
    })
}

fn read_palette(model: &Path, set: &[SceneOverride]) -> Result<Palette, Vec<Diagnostic>> {
    let refuse = |message: String, help: &str| {
        vec![Diagnostic::new(code::MODEL_SHEET_INPUT, message).with_help(help.to_string())]
    };
    let source = ludion_assets::read_typed(model).map_err(|error| {
        refuse(
            format!(
                "could not read model document `{}`: {error}",
                model.display()
            ),
            ludion_assets::link_help(
                &error,
                "pass a readable `.voxel.yaml` or `.assembly.yaml` document",
            ),
        )
    })?;
    let no_palette = || {
        refuse(
            format!("`{}` has no palette to swatch", model.display()),
            "a swatch reads a voxel model or a voxel assembly; a mesh has no palette",
        )
    };
    match ludion_scene::peek_kind(&source).as_deref() {
        Some("voxel") => {
            let (mut doc, _) = load_voxel_beside(model, &source)?;
            let applied = ludion_scene::apply_palette_overrides(&mut doc, set)?;
            Ok(Palette {
                entries: doc.palette,
                ramps: doc.ramps,
                applied,
            })
        }
        Some("assembly") => {
            let (mut doc, _) = load_assembly_beside(model, &source)?;
            if doc.mesh.is_some() {
                return Err(no_palette());
            }
            let applied = ludion_scene::apply_assembly_palette_overrides(&mut doc, set)?;
            Ok(Palette {
                entries: doc.palette,
                ramps: doc.ramps,
                applied,
            })
        }
        _ => Err(no_palette()),
    }
}

/// A wall one cell deep holding one tile per entry, first entry top left, tiles touching. The last
/// entry fills an incomplete row so the outline stays a rectangle.
fn panel_document(entries: &[PaletteEntry], cols: u32, rows: u32) -> VoxelDocument {
    let slices = (0..rows * TILE)
        .map(|y| {
            let tile_row = rows - 1 - y / TILE;
            let cells = (0..cols * TILE)
                .map(|x| {
                    let index = (tile_row * cols + x / TILE) as usize;
                    entries[index.min(entries.len() - 1)].glyph.as_str()
                })
                .collect::<String>();
            vec![cells]
        })
        .collect();
    VoxelDocument {
        size: [cols * TILE, rows * TILE, 1],
        budget_exempt: Some(true),
        palette: entries.to_vec(),
        slices,
        ..Default::default()
    }
}

/// One panel's readings, in the order of the entries it was built from.
struct PanelReading {
    lit: Vec<[u8; 3]>,
    shaded: Vec<[u8; 3]>,
    adapter: String,
}

/// Stages a panel of `entries` under `root` and reads its front and back faces.
///
/// The fill is a point light, so the back face drifts with position. It is read a second time with
/// the panel turned half a turn and the two are averaged: every entry then reads as the centre of
/// the panel would.
fn measure_panel(
    root: &Path,
    entries: &[PaletteEntry],
    rig: Option<&Path>,
) -> Result<PanelReading, Vec<Diagnostic>> {
    let (cols, rows) = near_square(entries.len() as u32);
    let slots = (cols * rows) as usize;
    let file_name = "swatch.voxel.yaml";
    let path = root.join(file_name);
    let panel = panel_document(entries, cols, rows);
    write_staged(root, file_name, &ludion_scene::emit_voxel(&panel))?;
    let (lit, adapter) = measure(&path, rig, ModelView::Front, entries.len(), &panel)?;
    let (mut shaded, _) = measure(&path, rig, ModelView::Back, entries.len(), &panel)?;

    let turned = half_turned(&panel);
    write_staged(root, file_name, &ludion_scene::emit_voxel(&turned))?;
    let (other, _) = measure(&path, rig, ModelView::Back, slots, &turned)?;
    for (index, value) in shaded.iter_mut().enumerate() {
        for (byte, &opposite) in value.iter_mut().zip(&other[slots - 1 - index]) {
            *byte = (u16::from(*byte) + u16::from(opposite)).div_ceil(2) as u8;
        }
    }
    Ok(PanelReading {
        lit,
        shaded,
        adapter,
    })
}

/// `panel` turned half a turn in its own plane, so tile `i` of `n` lands where tile `n - 1 - i` was.
fn half_turned(panel: &VoxelDocument) -> VoxelDocument {
    let mut turned = panel.clone();
    turned.slices.reverse();
    for row in turned.slices.iter_mut().flatten() {
        *row = row.chars().rev().collect();
    }
    turned
}

/// Renders one view of the panel and averages the middle 2x2 cells of each of the first `count`
/// tiles, in sRGB bytes.
fn measure(
    panel_path: &Path,
    rig: Option<&Path>,
    view: ModelView,
    count: usize,
    panel: &VoxelDocument,
) -> Result<(Vec<[u8; 3]>, String), Vec<Diagnostic>> {
    let models = [panel_path];
    let views = [view];
    let sheet = render_model_sheet(&ModelSheetRequest {
        views: &views,
        rig,
        ..ModelSheetRequest::new(&models, PANEL_PX, PANEL_PX)
    })?;

    let [width, height, _] = panel.size;
    let (half_w, height) = (width as f32 * 0.5, height as f32);
    let corners: Vec<[f32; 3]> = (0..8)
        .map(|i| {
            [
                if i & 1 == 0 { -half_w } else { half_w },
                if i & 2 == 0 { 0.0 } else { height },
                if i & 4 == 0 { -0.5 } else { 0.5 },
            ]
        })
        .collect();
    let camera = model_camera(view, &corners, PANEL_PX, PANEL_PX);
    let eye = Vec3::from(camera.translation);
    let forward = (Vec3::from(camera.target) - eye).normalize();
    let right = forward.cross(Vec3::Y).normalize();
    let up = right.cross(forward);
    let tangent = ludion_core::math::tan(camera.fov_y_deg.to_radians() * 0.5);
    let project = |point: Vec3| {
        let world = point * camera.normalize_scale + Vec3::from(camera.normalize_translation) - eye;
        let depth = world.dot(forward) * tangent;
        let half = PANEL_PX as f32 * 0.5;
        [
            half + world.dot(right) / depth * half,
            half - world.dot(up) / depth * half,
        ]
    };

    let cols = width / TILE;
    let rows = panel.size[1] / TILE;
    let face = if view == ModelView::Front { -0.5 } else { 0.5 };
    let means = (0..count as u32)
        .map(|index| {
            let x = (index % cols * TILE + TILE / 2) as f32 - half_w;
            let y = ((rows - 1 - index / cols) * TILE + TILE / 2) as f32;
            let a = project(Vec3::new(x - 1.0, y - 1.0, face));
            let b = project(Vec3::new(x + 1.0, y + 1.0, face));
            let span = |axis: usize| {
                let low = a[axis].min(b[axis]).ceil() as usize;
                let high = a[axis].max(b[axis]).floor() as usize;
                low..high.max(low + 1)
            };
            let mut sum = [0u64; 3];
            let mut pixels = 0u64;
            for row in span(1) {
                for col in span(0) {
                    let at = (row * PANEL_PX as usize + col) * 4;
                    for (total, &byte) in sum.iter_mut().zip(&sheet.image.rgba[at..at + 3]) {
                        *total += u64::from(byte);
                    }
                    pixels += 1;
                }
            }
            sum.map(|total| ((total + pixels / 2) / pixels) as u8)
        })
        .collect();
    Ok((means, sheet.adapter))
}

/// One line of chips per ramp and one for the glyphs in none, each wrapped at [`PER_LINE`].
fn compose(rows: &[SwatchRow], ramps: &[String]) -> RenderedImage {
    let mut bands: Vec<(String, &[SwatchRow])> = Vec::new();
    for group in rows.chunk_by(|a, b| a.ramp == b.ramp) {
        let title = match group[0].ramp {
            Some(ramp) => format!("ramp {ramp} \"{}\"", ramps[ramp]),
            None => "(no ramp)".to_string(),
        };
        for (line, chips) in group.chunks(PER_LINE).enumerate() {
            let title = if line == 0 {
                title.clone()
            } else {
                String::new()
            };
            bands.push((title, chips));
        }
    }

    let legend = "top to bottom: authored, lit, shaded";
    let cols = bands
        .iter()
        .map(|(_, chips)| chips.len())
        .max()
        .unwrap_or(0) as u32;
    let text_w = |text: &str| text.len() as u32 * ludion_font::LABEL_PITCH * LABEL_SCALE;
    let width = bands
        .iter()
        .map(|(title, _)| text_w(title))
        .chain([text_w(legend), cols * COLUMN_W])
        .max()
        .unwrap_or(0)
        + 2 * MARGIN;
    let band_h = 2 * LINE_H + 3 * CHIP_H + 3 * LINE_H + MARGIN;
    let height = MARGIN + LINE_H + bands.len() as u32 * band_h;

    let mut rgba = vec![0u8; width as usize * height as usize * 4];
    fill(&mut rgba, width, height, BACKGROUND);
    let text = |buffer: &mut [u8], x: u32, y: u32, line: &str| {
        stamp_text(buffer, width, height, x, y, line, LABEL_SCALE, TEXT);
    };
    text(&mut rgba, MARGIN, MARGIN, legend);
    for (band, (title, chips)) in bands.iter().enumerate() {
        let y = MARGIN + LINE_H + band as u32 * band_h;
        text(&mut rgba, MARGIN, y, title);
        for (column, row) in chips.iter().enumerate() {
            let x = MARGIN + column as u32 * COLUMN_W;
            text(&mut rgba, x, y + LINE_H, &glyph_label(&row.glyph));
            let [r, g, b, _] = row.authored;
            let authored = [r, g, b, 1.0];
            let hex = nearest_hex(authored);
            let byte = |i: usize| u8::from_str_radix(&hex[1 + 2 * i..3 + 2 * i], 16).unwrap_or(0);
            let shades = [
                ([byte(0), byte(1), byte(2)], spelled(authored)),
                (row.lit, bytes_hex(row.lit)),
                (row.shaded, bytes_hex(row.shaded)),
            ];
            for (level, ([r, g, b], label)) in (0u32..).zip(shades) {
                let top = y + 2 * LINE_H + level * CHIP_H;
                fill_block(
                    &mut rgba,
                    width,
                    height,
                    x,
                    top,
                    CHIP_W,
                    CHIP_H,
                    [r, g, b, 255],
                );
                text(
                    &mut rgba,
                    x,
                    y + 2 * LINE_H + 3 * CHIP_H + level * LINE_H + LABEL_MARGIN,
                    &label,
                );
            }
        }
    }
    RenderedImage {
        width,
        height,
        rgba,
    }
}

/// The glyph as the label face can tell it apart: the face draws lowercase as capitals and lacks
/// some punctuation.
fn glyph_label(glyph: &str) -> String {
    let Some(ch) = glyph.chars().next() else {
        return String::new();
    };
    match ludion_font::FontFace::embedded().glyph(ch) {
        Some(drawn) if drawn.ch == ch => ch.to_string(),
        _ if ch.is_ascii_lowercase() => format!("{ch} lower"),
        _ => format!("U+{:04X}", u32::from(ch)),
    }
}

fn bytes_hex([r, g, b]: [u8; 3]) -> String {
    format!("#{r:02x}{g:02x}{b:02x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swatch_labels_tell_every_palette_glyph_apart() {
        let labels: ludion_core::collections::StableSet<String> = ('!'..='~')
            .map(|ch| glyph_label(&ch.to_string()).to_uppercase())
            .collect();
        assert_eq!(labels.len(), ('!'..='~').count());
    }

    #[test]
    fn an_included_palette_is_swatched_from_the_shared_file() {
        let dir = ludion_testkit::ScratchDir::new("swatch-shared-palette");
        std::fs::write(
            dir.join("shared.palette.yaml"),
            "format: 1\nkind: palette\npalette:\n  A:\n    color: \"#cc4422\"\n  B:\n    \
             color: \"#446622\"\nramps:\n  - AB\n",
        )
        .unwrap();
        let model = dir.join("cube.voxel.yaml");
        std::fs::write(
            &model,
            "format: 1\nkind: voxel\nsize:\n  - 2\n  - 1\n  - 1\npalette:\n  from: \
             shared.palette.yaml\n  overrides:\n    B:\n      color: \"#112233\"\nslices:\n  -\n    \
             - \"AB\"\n",
        )
        .unwrap();
        let glyphs = |palette: &Palette| {
            palette
                .entries
                .iter()
                .map(|entry| (entry.glyph.clone(), nearest_hex(entry.color)))
                .collect::<Vec<_>>()
        };

        let read = read_palette(&model, &[]).expect("reads");
        assert_eq!(
            glyphs(&read),
            [
                ("A".into(), "#cc4422".into()),
                ("B".into(), "#112233".into())
            ]
        );
        assert_eq!(read.ramps, ["AB"]);

        let shift = [SceneOverride::parse("/ramps/0/lightness=0.1").unwrap()];
        let shifted = read_palette(&model, &shift).expect("shifts an inherited ramp");
        assert_ne!(glyphs(&shifted), glyphs(&read));
        assert_eq!(shifted.applied.len(), 1);
    }
}
