//! Evaluates a document's `heights` steps into a [`HeightGrid`].
//!
//! Every parallel pass reads one buffer and writes another, in fixed 16-row chunks, so the result
//! is bit-identical at any thread count. Noise is a function of world position, so a grid's values
//! do not depend on its size or spacing.

use std::collections::BTreeMap;

use crate::document::{
    ClampStep, HeightStep, ImageStep, Mask, NoiseKind, NoiseStep, PadStep, PathMode, PathStep,
    RelaxStep, SmoothStep, StampStep, TerrainDocument, TerrainPath,
};
use crate::grid::HeightGrid;
use crate::mask::{MASK_SALT, picture_at, smoothstep, weight};
use crate::noise::{Fractal, step_seed};
use crate::path::{PathGeom, Reference};
use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::math::{sin_cos, sqrt, tan};
use ludion_core::par;
use ludion_texgen::picture::{Picture, decode};

/// Rows per parallel chunk; fixed so chunking never depends on the thread count.
pub(crate) const ROWS_PER_CHUNK: usize = 16;
const RADIANS: f32 = 0.017_453_292;

/// The decoded PNGs of a document, by path as written.
pub(crate) type Pictures = BTreeMap<String, Picture>;

/// Which square a grid covers: image pixels always stretch over the walkable one.
#[derive(Clone, Copy)]
pub(crate) enum Frame {
    Walkable,
    /// A grid reaching past the walkable square of `walk_extent` metres.
    Far {
        walk_extent: [f32; 2],
    },
}

/// What an evaluation reads besides the grid: the paths and the decoded pictures.
pub(crate) struct Env<'a> {
    pub doc: &'a TerrainDocument,
    paths: Vec<PathGeom>,
    pics: &'a Pictures,
    frame: Frame,
}

impl<'a> Env<'a> {
    /// An environment over a grid of `extent` metres at `spacing`; `reach` says how far each path
    /// must be resolved.
    pub fn new(
        doc: &'a TerrainDocument,
        pics: &'a Pictures,
        reach: impl Fn(&TerrainPath) -> Option<f32>,
        extent: [f32; 2],
        spacing: f32,
        frame: Frame,
    ) -> Self {
        let paths = doc
            .paths
            .iter()
            .map(|path| PathGeom::new(path, reach(path), extent, spacing))
            .collect();
        Self {
            doc,
            paths,
            pics,
            frame,
        }
    }

    pub fn path(&self, name: &str) -> &PathGeom {
        let i = self
            .doc
            .paths
            .iter()
            .position(|p| p.name == name)
            .expect("a validated document names only declared paths");
        &self.paths[i]
    }

    pub fn picture(&self, file: &str) -> &Picture {
        self.pics
            .get(file)
            .expect("every file this evaluation reads was loaded")
    }

    /// Where point `(ix, iz)` of `grid` falls in an image, `[0, 1]` across the walkable square.
    pub fn uv(&self, grid: &HeightGrid, ix: usize, iz: usize) -> (f32, f32) {
        match self.frame {
            Frame::Walkable => {
                let [sx, sz] = grid.size();
                (ix as f32 / (sx - 1) as f32, iz as f32 / (sz - 1) as f32)
            }
            Frame::Far {
                walk_extent: [ex, ez],
            } => {
                let [x, _, z] = grid.point(ix as u32, iz as u32);
                ((x + ex / 2.0) / ex, (z + ez / 2.0) / ez)
            }
        }
    }

    /// A relax step's pass count: a coarser far grid runs fewer, to erode as far in metres.
    fn relax_passes(&self, s: &RelaxStep, spacing: f32) -> u32 {
        match self.frame {
            Frame::Walkable => s.passes(),
            Frame::Far { .. } => {
                ((s.passes() as f32 * self.doc.spacing / spacing).round() as u32).max(1)
            }
        }
    }
}

/// A file the bake reads, in memory.
pub(crate) struct Loaded {
    pub pointer: String,
    pub path: String,
    pub bytes: Vec<u8>,
}

fn file_error(pointer: &str, message: String, help: &str) -> Diagnostic {
    Diagnostic::new(code::TERRAIN_FILE, message)
        .with_path(pointer)
        .with_help(help)
}

/// Whether the weights read the file at `pointer`: a layer's rule image or painted weight, never
/// a material texture.
fn layer_file(pointer: &str) -> bool {
    pointer.starts_with("/layers/")
        && (pointer.ends_with("/rule/image") || pointer.ends_with("/weight"))
}

/// Reads every file that affects heights (an `image` step's file and any step mask's image) and,
/// `with_layers`, the files the layer weights read, in document order.
pub(crate) fn load_files(
    doc: &TerrainDocument,
    read: &dyn Fn(&str) -> Result<Vec<u8>, String>,
    with_layers: bool,
) -> Result<Vec<Loaded>, Vec<Diagnostic>> {
    let mut out = Vec::new();
    let mut errors = Vec::new();
    for file in doc.files() {
        if !(file.pointer.starts_with("/heights/") || with_layers && layer_file(&file.pointer)) {
            continue;
        }
        match read(file.path) {
            Ok(bytes) => out.push(Loaded {
                pointer: file.pointer,
                path: file.path.to_string(),
                bytes,
            }),
            Err(why) => errors.push(file_error(
                &file.pointer,
                format!("could not read `{}`: {why}", file.path),
                "create the file or correct the path",
            )),
        }
    }
    if errors.is_empty() {
        Ok(out)
    } else {
        Err(errors)
    }
}

/// Checks the PNG header: gray, 16-bit for a height image, 8- or 16-bit for a mask.
fn check_png(bytes: &[u8], height: bool) -> Result<(), String> {
    if bytes.len() < 26 || &bytes[12..16] != b"IHDR" {
        return Err("it is not a PNG".into());
    }
    let (depth, color) = (bytes[24], bytes[25]);
    let gray = color == 0 || (color == 4 && !height);
    if !gray {
        return Err(format!("it is a PNG of colour type {color}, not grayscale"));
    }
    match (height, depth) {
        (true, 16) | (false, 8 | 16) => Ok(()),
        (true, _) => Err(format!(
            "it is {depth}-bit, but a height image must be 16-bit grayscale"
        )),
        (false, _) => Err(format!(
            "it is {depth}-bit, but a mask must be 8- or 16-bit"
        )),
    }
}

pub(crate) fn load_pictures(loaded: &[Loaded]) -> Result<Pictures, Vec<Diagnostic>> {
    let mut pics = BTreeMap::new();
    let mut errors = Vec::new();
    for file in loaded {
        let height = file.pointer.ends_with("/file");
        let decoded = check_png(&file.bytes, height).and_then(|()| {
            if pics.contains_key(&file.path) {
                return Ok(None);
            }
            decode(&file.bytes, false).map(Some)
        });
        match decoded {
            Ok(Some(pic)) => {
                pics.insert(file.path.clone(), pic);
            }
            Ok(None) => {}
            Err(why) => errors.push(file_error(
                &file.pointer,
                format!("`{}` is not usable here: {why}", file.path),
                if height {
                    "export the heightmap as a 16-bit grayscale PNG"
                } else {
                    "export the mask as a grayscale PNG"
                },
            )),
        }
    }
    if errors.is_empty() {
        Ok(pics)
    } else {
        Err(errors)
    }
}

/// Bakes `doc`'s height steps. `read` returns the bytes of a content-root-relative file.
///
/// # Errors
/// Every [`validate`](fn@crate::validate) diagnostic when the document is invalid, else one `L1778`
/// per file that cannot be read or is not the gray PNG its field needs, else `L1775` at the first
/// height step whose result is not finite. An `Ok` grid holds finite heights only.
pub fn bake(
    doc: &TerrainDocument,
    read: &dyn Fn(&str) -> Result<Vec<u8>, String>,
) -> Result<HeightGrid, Vec<Diagnostic>> {
    let found = crate::validate(doc);
    if !found.is_empty() {
        return Err(found);
    }
    let pics = load_pictures(&load_files(doc, read, false)?)?;
    bake_walkable(doc, &pics)
}

/// The walkable grid of an already validated document.
pub(crate) fn bake_walkable(
    doc: &TerrainDocument,
    pics: &Pictures,
) -> Result<HeightGrid, Vec<Diagnostic>> {
    bake_grid(doc, pics, doc.size, doc.spacing, Frame::Walkable)
}

/// Runs the height steps over a grid of `size` points at `spacing`.
pub(crate) fn bake_grid(
    doc: &TerrainDocument,
    pics: &Pictures,
    size: [u32; 2],
    spacing: f32,
    frame: Frame,
) -> Result<HeightGrid, Vec<Diagnostic>> {
    let count = size[0] as usize * size[1] as usize;
    let mut grid = HeightGrid::new(size, spacing, vec![0.0; count]);
    let env = Env::new(
        doc,
        pics,
        |path| reach(doc, path),
        grid.extent(),
        spacing,
        frame,
    );
    for (index, step) in doc.heights.iter().enumerate() {
        let after = apply(step, index, &grid, &env);
        let out = match step.mask() {
            None => after,
            Some(mask) => {
                let sx = size[0] as usize;
                let before = &grid;
                rows(size, |iz, row| {
                    for (ix, out) in row.iter_mut().enumerate() {
                        let (b, a) = (before.heights()[iz * sx + ix], after[iz * sx + ix]);
                        let m = weight(mask, &env, index, MASK_SALT, before, (ix, iz));
                        *out = b + m * (a - b);
                    }
                })
            }
        };
        if out.iter().any(|h| !h.is_finite()) {
            return Err(vec![non_finite(step, index)]);
        }
        grid = HeightGrid::new(size, spacing, out);
    }
    Ok(grid)
}

/// The farthest distance from `path`'s centreline at which a height step or step mask can tell
/// distances apart; `None` when no step reads it.
fn reach(doc: &TerrainDocument, path: &TerrainPath) -> Option<f32> {
    let half = path.width / 2.0;
    doc.heights
        .iter()
        .flat_map(|step| {
            let carve = match step {
                HeightStep::Path(s) if s.path == path.name => Some(half + path.bank()),
                _ => None,
            };
            [carve, step.mask().and_then(|mask| band_reach(mask, path))]
        })
        .flatten()
        .reduce(f32::max)
}

/// How far from `path`'s centreline `mask`'s path band can tell distances apart.
pub(crate) fn band_reach(mask: &Mask, path: &TerrainPath) -> Option<f32> {
    let band = mask.path.as_ref().filter(|band| band.path == path.name)?;
    let outer = band.min.into_iter().chain(band.max).fold(0.0, f32::max);
    Some(path.width / 2.0 + outer + band.fade.unwrap_or(0.0))
}

fn non_finite(step: &HeightStep, index: usize) -> Diagnostic {
    Diagnostic::new(
        code::TERRAIN_VALUE,
        format!(
            "the `{}` step produced a height that is not finite",
            step.op()
        ),
    )
    .with_path(format!("/heights/{index}"))
    .with_help(
        "look for a scale or spacing far too small or too large, or a `v` profile on a path \
         whose width is near zero",
    )
}

/// A new buffer filled row by row: `f(iz, row)`.
pub(crate) fn rows(size: [u32; 2], f: impl Fn(usize, &mut [f32]) + Sync) -> Vec<f32> {
    let sx = size[0] as usize;
    let mut out = vec![0.0f32; sx * size[1] as usize];
    par::par_chunks(&mut out, ROWS_PER_CHUNK * sx, |chunk, block| {
        for (r, row) in block.chunks_mut(sx).enumerate() {
            f(chunk * ROWS_PER_CHUNK + r, row);
        }
    });
    out
}

/// Every point of `before` mapped through `f(ix, iz, x, z, height)`.
pub(crate) fn points(
    before: &HeightGrid,
    f: impl Fn(usize, usize, f32, f32, f32) -> f32 + Sync,
) -> Vec<f32> {
    rows(before.size(), |iz, row| {
        for (ix, out) in row.iter_mut().enumerate() {
            let [x, h, z] = before.point(ix as u32, iz as u32);
            *out = f(ix, iz, x, z, h);
        }
    })
}

fn apply(step: &HeightStep, index: usize, before: &HeightGrid, env: &Env) -> Vec<f32> {
    match step {
        HeightStep::Noise(s) => noise(s, index, before, env),
        HeightStep::Image(s) => image(s, before, env),
        HeightStep::Stamp(s) => stamp(s, before),
        HeightStep::Pad(s) => pad(s, before),
        HeightStep::Path(s) => path(s, before, env),
        HeightStep::Smooth(s) => smooth(s, before),
        HeightStep::Clamp(s) => clamp(s, before),
        HeightStep::Relax(s) => relax(s, env.relax_passes(s, before.spacing()), before),
    }
}

fn noise(s: &NoiseStep, index: usize, before: &HeightGrid, env: &Env) -> Vec<f32> {
    let fractal = Fractal {
        scale: s.scale,
        octaves: s.octaves(),
        lacunarity: s.lacunarity(),
        gain: s.gain(),
        seed: step_seed(env.doc.seed, s.seed, index),
    };
    points(before, |_, _, x, z, h| match s.kind {
        NoiseKind::Smooth => h + s.height * fractal.fbm(x, z),
        NoiseKind::Ridged => h + s.height * fractal.ridged(x, z),
    })
}

fn image(s: &ImageStep, before: &HeightGrid, env: &Env) -> Vec<f32> {
    let pic = env.picture(&s.file);
    points(before, |ix, iz, _, _, h| {
        let (u, v) = env.uv(before, ix, iz);
        let v = picture_at(pic, u, v);
        h + s.low + v * (s.high - s.low)
    })
}

fn stamp(s: &StampStep, before: &HeightGrid) -> Vec<f32> {
    points(before, |_, _, x, z, h| {
        let (dx, dz) = (x - s.at[0], z - s.at[1]);
        let t = sqrt(dx * dx + dz * dz) / s.radius;
        if t < 1.0 {
            let u = 1.0 - t * t;
            h + s.height * u * u
        } else {
            h
        }
    })
}

fn pad(s: &PadStep, before: &HeightGrid) -> Vec<f32> {
    let (sin, cos) = sin_cos(s.yaw() * RADIANS);
    let falloff = s.falloff();
    points(before, |_, _, x, z, h| {
        let (dx, dz) = (x - s.at[0], z - s.at[1]);
        let (lx, lz) = (cos * dx + sin * dz, cos * dz - sin * dx);
        let qx = (lx.abs() - s.size[0] / 2.0).max(0.0);
        let qz = (lz.abs() - s.size[1] / 2.0).max(0.0);
        let dist = sqrt(qx * qx + qz * qz);
        if dist == 0.0 {
            s.level
        } else if falloff > 0.0 && dist < falloff {
            h + smoothstep(1.0 - dist / falloff) * (s.level - h)
        } else {
            h
        }
    })
}

fn path(s: &PathStep, before: &HeightGrid, env: &Env) -> Vec<f32> {
    let geom = env.path(&s.path);
    let table = (!geom.has_water()).then(|| Reference::new(geom, before));
    let half = geom.width / 2.0;
    let sign = match s.mode {
        PathMode::Cut => -1.0,
        PathMode::Raise => 1.0,
    };
    points(before, |_, _, x, z, h| {
        let (d, arc) = geom.nearest(x, z);
        if d > half + geom.bank {
            return h;
        }
        let reference = match &table {
            Some(t) => t.at(arc),
            None => geom.water_at(arc),
        };
        if d <= half {
            reference + sign * s.depth * geom.cross_section(d)
        } else {
            h + smoothstep(1.0 - (d - half) / geom.bank) * (reference - h)
        }
    })
}

/// A box average of `2k + 1` taps along one line, clamp-to-edge, by running sum: the cost does not
/// grow with `k`.
fn box_line(src: &[f32], out: &mut [f32], k: usize) {
    let last = src.len() - 1;
    let inside = k.min(last);
    let mut sum = f64::from(src[0]) * (k + 1) as f64 + f64::from(src[last]) * (k - inside) as f64;
    for v in &src[1..=inside] {
        sum += f64::from(*v);
    }
    let taps = (2 * k + 1) as f64;
    for (i, out) in out.iter_mut().enumerate() {
        *out = (sum / taps) as f32;
        sum += f64::from(src[(i + k + 1).min(last)]) - f64::from(src[i.saturating_sub(k)]);
    }
}

/// `src` (`size` wide by tall) with its axes swapped.
fn transpose(src: &[f32], [sx, sz]: [u32; 2]) -> Vec<f32> {
    rows([sz, sx], |ix, row| {
        for (iz, out) in row.iter_mut().enumerate() {
            *out = src[iz * sx as usize + ix];
        }
    })
}

fn smooth(s: &SmoothStep, before: &HeightGrid) -> Vec<f32> {
    let size = before.size();
    let turned = [size[1], size[0]];
    let (sx, sz) = (size[0] as usize, size[1] as usize);
    let k = ((s.radius / before.spacing()).round() as usize).max(1);
    let mut current = before.heights().to_vec();
    for _ in 0..2 {
        let across = rows(size, |iz, row| box_line(&current[iz * sx..][..sx], row, k));
        let columns = transpose(&across, size);
        let down = rows(turned, |ix, row| {
            box_line(&columns[ix * sz..][..sz], row, k)
        });
        current = transpose(&down, turned);
    }
    current
}

fn clamp(s: &ClampStep, before: &HeightGrid) -> Vec<f32> {
    points(before, |_, _, _, _, h| {
        let h = s.min.map_or(h, |min| h.max(min));
        s.max.map_or(h, |max| h.min(max))
    })
}

fn relax(s: &RelaxStep, passes: u32, before: &HeightGrid) -> Vec<f32> {
    let [sx, sz] = before.size();
    let (sx, sz) = (sx as usize, sz as usize);
    let dmax = tan(s.max_slope * RADIANS) * before.spacing();
    let excess = |from: f32, to: f32| (from - to - dmax).max(0.0);
    let mut current = before.heights().to_vec();
    for _ in 0..passes {
        current = rows(before.size(), |iz, row| {
            for (ix, out) in row.iter_mut().enumerate() {
                let p = current[iz * sx + ix];
                let mut sum = 0.0f32;
                let mut take = |n: f32| sum += excess(n, p) - excess(p, n);
                if ix > 0 {
                    take(current[iz * sx + ix - 1]);
                }
                if ix + 1 < sx {
                    take(current[iz * sx + ix + 1]);
                }
                if iz > 0 {
                    take(current[(iz - 1) * sx + ix]);
                }
                if iz + 1 < sz {
                    take(current[(iz + 1) * sx + ix]);
                }
                *out = p + 0.125 * sum;
            }
        });
    }
    current
}
