//! The far grid: the recipe evaluated, coarser, over the walkable square and the ring around it.

use crate::bake::{Frame, Pictures, bake_grid, bake_walkable, load_files, load_pictures, rows};
use crate::cache::{put_section, take_section};
use crate::document::{FarRing, TerrainDocument};
use crate::grid::HeightGrid;
use crate::layers::{LayerWeights, evaluate, layer_env};
use ludion_core::diagnostics::Diagnostic;
use xxhash_rust::xxh3::xxh3_64;

const MAGIC: &[u8; 4] = b"LTFG";
const HEADER_LEN: usize = 12;

/// Heights and layer weights at `far.spacing`, centred on the terrain origin and covering at least
/// the walkable extent plus `far.width` on every side. Points inside the walkable square sit on
/// the walkable surface.
#[derive(Clone, Debug, PartialEq)]
pub struct FarGrid {
    heights: HeightGrid,
    weights: LayerWeights,
    walk_extent: [f32; 2],
}

impl FarGrid {
    /// The far heights.
    pub fn heights(&self) -> &HeightGrid {
        &self.heights
    }

    /// The layer weights at the far points.
    pub fn weights(&self) -> &LayerWeights {
        &self.weights
    }

    /// The walkable square's minimum corner `[x, z]`, in terrain-local metres.
    pub fn walk_origin(&self) -> [f32; 2] {
        self.walk_extent.map(|e| -e / 2.0)
    }

    /// The walkable extent in metres, x then z.
    pub fn walk_extent(&self) -> [f32; 2] {
        self.walk_extent
    }

    fn walk_bytes(&self) -> impl Iterator<Item = u8> {
        self.walk_extent
            .into_iter()
            .flat_map(|e| e.to_bits().to_le_bytes())
    }

    /// A hash of the heights, the weights and the walkable extent.
    pub fn content_hash(&self) -> u64 {
        let mut bytes = Vec::with_capacity(24);
        bytes.extend(self.heights.content_hash().to_le_bytes());
        bytes.extend(self.weights.content_hash().to_le_bytes());
        bytes.extend(self.walk_bytes());
        xxh3_64(&bytes)
    }

    /// The far grid as bytes: magic, the walkable extent, then the heights and the weights, each
    /// behind its `u64` little-endian length.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        out.extend(self.walk_bytes());
        put_section(&mut out, &self.heights.to_bytes());
        put_section(&mut out, &self.weights.to_bytes());
        out
    }

    /// Reads [`to_bytes`](Self::to_bytes) output; `None` on a wrong magic or a section that does
    /// not read back.
    pub fn from_bytes(bytes: &[u8]) -> Option<FarGrid> {
        if bytes.len() < HEADER_LEN || &bytes[..4] != MAGIC {
            return None;
        }
        let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().expect("4 bytes"));
        let walk_extent = [f32::from_bits(word(4)), f32::from_bits(word(8))];
        let mut rest = &bytes[HEADER_LEN..];
        let heights = HeightGrid::from_bytes(take_section(&mut rest)?)?;
        let weights = LayerWeights::from_bytes(take_section(&mut rest)?)?;
        (rest.is_empty() && weights.size() == heights.size()).then_some(FarGrid {
            heights,
            weights,
            walk_extent,
        })
    }
}

/// The far grid's points per side; saturates rather than overflow on an absurd ring.
pub(crate) fn far_size(doc: &TerrainDocument, far: &FarRing) -> [u32; 2] {
    doc.extent().map(|extent| {
        let span = f64::from(extent) + 2.0 * f64::from(far.width);
        ((span / f64::from(far.spacing)).ceil() as u32).saturating_add(1)
    })
}

/// The far grid of an already validated document around its walkable grid.
pub(crate) fn build(
    doc: &TerrainDocument,
    far: &FarRing,
    pics: &Pictures,
    walk: &HeightGrid,
) -> Result<FarGrid, Vec<Diagnostic>> {
    let walk_extent = walk.extent();
    let frame = Frame::Far { walk_extent };
    let size = far_size(doc, far);
    let raw = bake_grid(doc, pics, size, far.spacing, frame)?;
    let [hx, hz] = walk_extent.map(|e| e / 2.0);
    // On the far edge, rounding can put the sample a hair outside the grid.
    let inward = 1.0 - 4.0 * f32::EPSILON;
    let seamed = rows(size, |iz, row| {
        for (ix, out) in row.iter_mut().enumerate() {
            let [x, h, z] = raw.point(ix as u32, iz as u32);
            *out = if x.abs() <= hx && z.abs() <= hz {
                walk.sample_bilinear(x, z)
                    .or_else(|| walk.sample_bilinear(x * inward, z * inward))
                    .unwrap_or(h)
            } else {
                h
            };
        }
    });
    let heights = HeightGrid::new(size, far.spacing, seamed);
    let weights = evaluate(&layer_env(doc, pics, &heights, frame), &heights);
    Ok(FarGrid {
        heights,
        weights,
        walk_extent,
    })
}

/// Bakes the document's far grid; `None` without a `far:` block. `read` returns the bytes of a
/// content-root-relative file.
///
/// # Errors
/// As [`bake`](crate::bake), plus `L1778` for a layer's rule image or painted weight.
///
/// # Example
/// ```
/// let text = "format: 1
/// kind: terrain
/// size:
///   - 33
///   - 33
/// spacing: 1.0
/// far:
///   width: 64.0
///   spacing: 8.0
/// ";
/// let doc = ludion_terrain::parse(text).unwrap();
/// let far = ludion_terrain::bake_far(&doc, &|_| Err("no files".into()))
///     .unwrap()
///     .unwrap();
/// assert_eq!(far.heights().extent(), [160.0, 160.0]);
/// assert_eq!(far.walk_origin(), [-16.0, -16.0]);
/// ```
pub fn bake_far(
    doc: &TerrainDocument,
    read: &dyn Fn(&str) -> Result<Vec<u8>, String>,
) -> Result<Option<FarGrid>, Vec<Diagnostic>> {
    let found = crate::validate(doc);
    if !found.is_empty() {
        return Err(found);
    }
    let Some(far) = &doc.far else {
        return Ok(None);
    };
    let pics = load_pictures(&load_files(doc, read, true)?)?;
    let walk = bake_walkable(doc, &pics)?;
    build(doc, far, &pics, &walk).map(Some)
}
