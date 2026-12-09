//! Ground layer weights per grid point, and the surface each cell takes from them.
//!
//! A layer's raw weight is its painted `weight` PNG, else its `rule`, else 1. A point's weights are
//! normalised into `u8`s that sum to exactly 255; a point no layer claims goes to the first layer.

use crate::bake::{Env, Frame, Pictures, ROWS_PER_CHUNK, band_reach, load_files, load_pictures};
use crate::document::{MAX_LAYERS, TerrainDocument};
use crate::grid::HeightGrid;
use crate::mask::{picture_at, weight};
use ludion_core::diagnostics::Diagnostic;
use ludion_core::par;
use xxhash_rust::xxh3::xxh3_64;

const MAGIC: &[u8; 4] = b"LTLW";
const FORMAT_VERSION: u32 = 1;
const HEADER_LEN: usize = 20;
/// Keeps a layer rule's noise field apart from every height step's.
const LAYER_SALT: u64 = 0x6c61_7965;

/// The layer weights of a grid: one `[u8; 8]` unorm entry per point, row-major like the heights
/// (`iz * size_x + ix`). Slot `l` is layer `l`; slots at or past [`layers`](Self::layers) are 0, and
/// with at least one layer each entry sums to 255.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayerWeights {
    size: [u32; 2],
    layers: u8,
    points: Vec<[u8; MAX_LAYERS]>,
}

impl LayerWeights {
    /// Grid points per side, x then z.
    pub fn size(&self) -> [u32; 2] {
        self.size
    }

    /// How many layers the document declares.
    pub fn layers(&self) -> usize {
        usize::from(self.layers)
    }

    /// Every point's entry, row-major.
    pub fn points(&self) -> &[[u8; 8]] {
        &self.points
    }

    /// The weight of `layer` at point `(ix, iz)`.
    pub fn weight(&self, layer: usize, ix: u32, iz: u32) -> u8 {
        self.points[iz as usize * self.size[0] as usize + ix as usize][layer]
    }

    fn payload(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(12 + self.points.len() * MAX_LAYERS);
        out.extend(self.size[0].to_le_bytes());
        out.extend(self.size[1].to_le_bytes());
        out.extend(u32::from(self.layers).to_le_bytes());
        out.extend(self.points.as_flattened());
        out
    }

    /// A hash of the size, layer count and every entry.
    pub fn content_hash(&self) -> u64 {
        xxh3_64(&self.payload())
    }

    /// The weights as bytes: magic, format version, then the size, layer count (all `u32`
    /// little-endian) and 8 bytes per point.
    pub fn to_bytes(&self) -> Vec<u8> {
        let payload = self.payload();
        let mut out = Vec::with_capacity(8 + payload.len());
        out.extend(MAGIC);
        out.extend(FORMAT_VERSION.to_le_bytes());
        out.extend(payload);
        out
    }

    /// Reads [`to_bytes`](Self::to_bytes) output; `None` on a wrong magic, version, layer count or
    /// length.
    pub fn from_bytes(bytes: &[u8]) -> Option<LayerWeights> {
        if bytes.len() < HEADER_LEN || &bytes[..4] != MAGIC {
            return None;
        }
        let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().expect("4 bytes"));
        if word(4) != FORMAT_VERSION {
            return None;
        }
        let size = [word(8), word(12)];
        let layers = u8::try_from(word(16))
            .ok()
            .filter(|&l| usize::from(l) <= MAX_LAYERS)?;
        let count = (size[0] as usize).checked_mul(size[1] as usize)?;
        if size[0] < 2
            || size[1] < 2
            || bytes.len() != HEADER_LEN + count.checked_mul(MAX_LAYERS)?
        {
            return None;
        }
        let (points, _) = bytes[HEADER_LEN..].as_chunks::<MAX_LAYERS>();
        Some(LayerWeights {
            size,
            layers,
            points: points.to_vec(),
        })
    }
}

/// Raw weights as `u8`s summing to 255: each rounded down, then one more to the largest remainders,
/// ties to the lower index.
fn normalise(raw: &[f32]) -> [u8; MAX_LAYERS] {
    let mut out = [0u8; MAX_LAYERS];
    if raw.is_empty() {
        return out;
    }
    let sum: f32 = raw.iter().sum();
    if sum.is_nan() || sum <= 0.0 {
        out[0] = u8::MAX;
        return out;
    }
    let mut rest = [0.0f32; MAX_LAYERS];
    let mut left = u32::from(u8::MAX);
    for (l, w) in raw.iter().enumerate() {
        let f = w * 255.0 / sum;
        out[l] = f.floor() as u8;
        rest[l] = f - f32::from(out[l]);
        left = left.saturating_sub(u32::from(out[l]));
    }
    let mut order: [usize; MAX_LAYERS] = std::array::from_fn(|l| l);
    let order = &mut order[..raw.len()];
    order.sort_by(|&a, &b| rest[b].total_cmp(&rest[a]).then(a.cmp(&b)));
    for &l in order.iter().take(left as usize) {
        out[l] += 1;
    }
    out
}

/// The environment layer rules are evaluated in, over `grid`.
pub(crate) fn layer_env<'a>(
    doc: &'a TerrainDocument,
    pics: &'a Pictures,
    grid: &HeightGrid,
    frame: Frame,
) -> Env<'a> {
    let reach = |path: &_| {
        doc.layers
            .iter()
            .filter_map(|layer| band_reach(layer.rule.as_ref()?, path))
            .reduce(f32::max)
    };
    Env::new(doc, pics, reach, grid.extent(), grid.spacing(), frame)
}

/// The weights of every point of `grid`.
pub(crate) fn evaluate(env: &Env, grid: &HeightGrid) -> LayerWeights {
    let size = grid.size();
    let sx = size[0] as usize;
    let layers = &env.doc.layers[..env.doc.layers.len().min(MAX_LAYERS)];
    let mut points = vec![[0u8; MAX_LAYERS]; sx * size[1] as usize];
    let chunk_len = ROWS_PER_CHUNK * sx;
    par::par_chunks(&mut points, chunk_len, |chunk, block| {
        for (i, out) in block.iter_mut().enumerate() {
            let at = chunk * chunk_len + i;
            let (ix, iz) = (at % sx, at / sx);
            let mut raw = [0.0f32; MAX_LAYERS];
            for (l, layer) in layers.iter().enumerate() {
                raw[l] = if let Some(file) = &layer.weight {
                    let (u, v) = env.uv(grid, ix, iz);
                    picture_at(env.picture(file), u, v)
                } else if let Some(rule) = &layer.rule {
                    weight(rule, env, l, LAYER_SALT, grid, (ix, iz))
                } else {
                    1.0
                };
            }
            *out = normalise(&raw[..layers.len()]);
        }
    });
    LayerWeights {
        size,
        layers: layers.len() as u8,
        points,
    }
}

/// The layer weights over `grid`, the document's baked heights. `read` returns the bytes of a
/// content-root-relative file.
///
/// # Errors
/// As [`bake`](crate::bake): the document's diagnostics, else one `L1778` per file that cannot be
/// read or is not a gray PNG.
///
/// # Example
/// ```
/// let text = "format: 1
/// kind: terrain
/// size:
///   - 9
///   - 9
/// spacing: 1.0
/// layers:
///   - name: grass
///     material: {}
///     surface: grass
/// ";
/// let doc = ludion_terrain::parse(text).unwrap();
/// let read = |_: &str| Err("no files".to_string());
/// let grid = ludion_terrain::bake(&doc, &read).unwrap();
/// let weights = ludion_terrain::bake_layers(&doc, &grid, &read).unwrap();
/// assert_eq!(weights.weight(0, 4, 4), 255);
///
/// let cells = ludion_terrain::surface_cells(&doc, &weights);
/// assert_eq!(cells.names(), ["grass"]);
/// assert_eq!(cells.runs(), [[64, 0]]);
/// ```
pub fn bake_layers(
    doc: &TerrainDocument,
    grid: &HeightGrid,
    read: &dyn Fn(&str) -> Result<Vec<u8>, String>,
) -> Result<LayerWeights, Vec<Diagnostic>> {
    let found = crate::validate(doc);
    if !found.is_empty() {
        return Err(found);
    }
    let pics = load_pictures(&load_files(doc, read, true)?)?;
    Ok(evaluate(
        &layer_env(doc, &pics, grid, Frame::Walkable),
        grid,
    ))
}

/// One surface per grid cell: what physics' per-cell surfaces take.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SurfaceCells {
    names: Vec<String>,
    cells: Vec<u8>,
}

impl SurfaceCells {
    /// A cell whose strongest layer has no surface: past the end of [`names`](Self::names).
    pub const NONE: u8 = u8::MAX;

    /// The distinct surface names, in layer order.
    pub fn names(&self) -> &[String] {
        &self.names
    }

    /// An index into [`names`](Self::names), or [`NONE`](Self::NONE), per cell, row-major over
    /// `(size_x - 1) * (size_z - 1)`; cell `(ix, iz)` spans points `ix..=ix + 1`, `iz..=iz + 1`.
    pub fn cells(&self) -> &[u8] {
        &self.cells
    }

    /// The cells as `[count, index]` runs.
    pub fn runs(&self) -> Vec<[u32; 2]> {
        self.cells
            .chunk_by(|a, b| a == b)
            .map(|run| [run.len() as u32, u32::from(run[0])])
            .collect()
    }
}

/// Each layer's surface as an index into the distinct names, or [`SurfaceCells::NONE`].
pub(crate) struct SurfaceTable {
    pub(crate) names: Vec<String>,
    pub(crate) of_layer: Vec<u8>,
}

impl SurfaceTable {
    pub(crate) fn new(doc: &TerrainDocument, layers: usize) -> Self {
        let mut names: Vec<String> = Vec::new();
        let of_layer = doc
            .layers
            .iter()
            .take(layers)
            .map(|layer| {
                let Some(surface) = &layer.surface else {
                    return SurfaceCells::NONE;
                };
                let at = names.iter().position(|n| n == surface).unwrap_or_else(|| {
                    names.push(surface.clone());
                    names.len() - 1
                });
                at as u8
            })
            .collect();
        Self { names, of_layer }
    }

    /// The surface of the layer with the most weight over the four corners of cell `(ix, iz)`,
    /// ties to the earlier layer.
    pub(crate) fn cell(&self, points: &[[u8; MAX_LAYERS]], sx: usize, ix: usize, iz: usize) -> u8 {
        let at = iz * sx + ix;
        let mut best = (0u16, SurfaceCells::NONE);
        for (l, &name) in self.of_layer.iter().enumerate() {
            let sum = [at, at + 1, at + sx, at + sx + 1]
                .iter()
                .map(|&p| u16::from(points[p][l]))
                .sum::<u16>();
            if sum > best.0 {
                best = (sum, name);
            }
        }
        best.1
    }
}

/// The surface of each cell: that of the layer with the most weight over the cell's four corners,
/// ties to the earlier layer. `weights` are `doc`'s.
pub fn surface_cells(doc: &TerrainDocument, weights: &LayerWeights) -> SurfaceCells {
    let table = SurfaceTable::new(doc, weights.layers());
    let [sx, sz] = weights.size().map(|s| s as usize);
    let points = weights.points();
    let mut cells = Vec::with_capacity((sx - 1) * (sz - 1));
    for iz in 0..sz - 1 {
        for ix in 0..sx - 1 {
            cells.push(table.cell(points, sx, ix, iz));
        }
    }
    SurfaceCells {
        names: table.names,
        cells,
    }
}
