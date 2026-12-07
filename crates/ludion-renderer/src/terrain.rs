//! Terrain drawing, apart from the mesh instance path: a plain-data input ([`TerrainDraw`]), its
//! textures re-uploaded only when their content hash, size or spacing changes (`gpu`), a CDLOD
//! patch quadtree with per-view and per-shadow-map CPU selection (`tree`), and the CPU twin of the
//! vertex maths (`mirror`).
//!
//! # Layout
//!
//! Heights and normals are row-major with rows along z and columns along x (`iz * size_x + ix`),
//! and the grid is centred on [`TerrainDraw::origin`]: point `(ix, iz)` sits at local
//! `x = -extent_x / 2 + ix * spacing`, `z = -extent_z / 2 + iz * spacing`.
//!
//! A patch is [`PATCH_QUADS`]² quads. At level `L` its vertices are `1 << L` points apart and its
//! origin is a multiple of `PATCH_QUADS << L`. Vertices past the last point clamp onto it. Each
//! quad splits on the collider's diagonal, from `(ix, iz + 1)` to `(ix + 1, iz)`.
//!
//! # Morph rule
//!
//! A patch morphs toward the next coarser level over the far part of its range: a vertex with odd
//! x moves one step towards −x and one with odd z one step towards +z, so a fully morphed patch is
//! exactly the coarse triangulation. Heights move with the vertex. All LOD distances are horizontal
//! (xz), which makes the crack-freedom and 2:1 arguments independent of the heights; the price is
//! that an elevated camera keeps full detail below it. The coarsest level never morphs.
//!
//! # Selection on the CPU
//!
//! The quadtree walk visits a few hundred nodes per view, with no readback and no compute dispatch
//! per level. One instance buffer holds the camera's patches, then each shadow map's. Each range is
//! drawn by one direct `draw_indexed` with `first_instance = range.start`, which the WebGPU floor
//! allows for direct draws. The GPU cull's chained LOD runs need `INDIRECT_FIRST_INSTANCE`, and a
//! tree walk on the GPU needs one dispatch per level.
//!
//! # Shadows
//!
//! The ground casts into the sun's shadow map, the anchored one and every cascade, unless
//! [`TerrainDraw::with_cast_shadows`] turns it off. Each map draws **one level**, so its patches
//! need no morph and meet without cracks: the finest level at which the map's box is at most
//! [`SHADOW_PATCHES_ACROSS`] patches wide, coarsened further while more than [`SHADOW_MAX_PATCHES`]
//! patches fall in the box. The cost per map is bounded whatever the terrain size, and the small
//! near cascades get the finer levels.
//!
//! A coarse chord lies above the fine surface over a concave stretch, so the ground would shadow
//! itself in blotches. Each patch is therefore lowered by a **drop**. A node's drop is the largest
//! distance between its triangles and the grid's heights; each node corner holds the largest drop
//! of the nodes touching it, and a vertex takes the bilinear interpolation of its patch's four
//! corners. Neighbours share the corners of their common edge, so there is no step, and every
//! corner is at least the node's own drop, so the caster never rises above the ground. A cliff
//! lowers only its neighbourhood. The trade-off is contact detail on concave ground: a hollow's
//! shadow starts lower and later than the fine surface would cast it, offset by about
//! `drop / tan(sun elevation)`.
//!
//! # Shader interface
//!
//! Group 4, which keeps the mesh-material group off terrain pipelines:
//!
//! | binding | declaration | stages |
//! |---|---|---|
//! | 0 | `var<uniform> terrain: TerrainParams` | vertex, fragment |
//! | 1 | `terrain_height: texture_2d<f32>` (`R32Float`, read by `textureLoad` only) | vertex |
//! | 2 | `terrain_normal: texture_2d<f32>` (`Rg16Float` nx, nz; filterable) | fragment |
//! | 3 | `terrain_sampler: sampler` (linear, clamp to edge) | fragment |
//! | 4 | `terrain_weights_a: texture_2d<f32>` (`Rgba8Unorm`, layers 0 to 3) | fragment |
//! | 5 | `terrain_weights_b: texture_2d<f32>` (`Rgba8Unorm`, layers 4 to 7) | fragment |
//!
//! Bindings 6 and up are free. `ny = sqrt(max(0, 1 - nx² - nz²))`.
//!
//! ```wgsl
//! struct TerrainLayerParams {
//!     base_roughness: vec4<f32>,
//!     metallic_porosity: vec4<f32>, // z and w unused
//! } // 32 bytes
//!
//! struct TerrainParams {
//!     origin: vec3<f32>,
//!     spacing: f32,
//!     size: vec2<u32>,
//!     half_extent: vec2<f32>,
//!     layer_count: u32,
//!     layers: array<TerrainLayerParams, 8>,
//! } // 304 bytes
//! ```
//!
//! Instance inputs are `@location(0) patch_cell: vec4<u32>`, `@location(1) patch_morph: vec4<f32>`
//! and `@location(2) patch_drop: vec4<f32>`; there is no per-vertex buffer, the grid coordinate
//! derives from `vertex_index`. The shader passes the morph's eye to `terrain_vertex`. The normal
//! is sampled at `uv = (q + 0.5) / size`, where `q` is the morphed point coordinate passed as a
//! varying.
//!
//! The scene pipeline samples 19 of the 21 fragment textures (the sun's 2, the environment's 14,
//! the normal and the two weights); 2 remain, an albedo array and a normal/roughness array.
//!
//! # Layers
//!
//! Up to 8 flat-colour [`TerrainLayer`]s, blended by the weights sampled at the normal's `uv`, then
//! lit and wetted by rain as one surface. Without weights two 1×1 textures hold layer 0.

use std::fmt;
use std::sync::{Arc, OnceLock};

use ludion_core::math::glam::Vec3;
use ludion_render_graph::MAX_TEXTURE_DIMENSION_2D;

use crate::scene::DEFAULT_POROSITY;

pub(crate) mod gpu;
#[cfg_attr(not(test), allow(dead_code))] // the CPU twin of the vertex shader; only tests call it
mod mirror;
pub(crate) mod tree;

use tree::TerrainTree;

#[cfg(test)]
mod tests;

/// Quads per patch side. Provisional: not yet measured.
pub(crate) const PATCH_QUADS: u32 = 16;
const _: () = assert!(crate::shader_gen::TERRAIN_PATCH_QUADS == PATCH_QUADS);
/// The finest level's range in patch widths; each coarser level doubles it. Provisional: not yet
/// measured. Crack-freedom needs at least `2√2 / (1 - MORPH_START)` ≈ 4.04 patches.
const LOD_RANGE_PATCHES: f32 = 5.0;
/// Where in a level's own distance band its morph begins. Provisional: not yet measured.
const MORPH_START: f32 = 0.7;
/// The most patch widths a shadow map's box may span at the level it draws. Provisional: not yet
/// measured.
const SHADOW_PATCHES_ACROSS: f32 = 16.0;
/// The most patches one shadow map draws below the coarsest level. Provisional: not yet measured.
const SHADOW_MAX_PATCHES: usize = 512;
/// The most layers one terrain blends: two four-channel weight textures.
pub(crate) const MAX_LAYERS: usize = 8;

/// One ground layer: the surface values the lighting and the rain's wetness read.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct TerrainLayer {
    /// The flat surface colour, linear RGB.
    pub base_color: [f32; 3],
    /// Perceptual roughness.
    pub roughness: f32,
    /// Metalness.
    pub metallic: f32,
    /// How much rain darkens the colour, as [`crate::MeshInstance::porosity`].
    pub porosity: f32,
}

/// One terrain to draw: a height grid and its normals as plain data, with flat-colour ground
/// layers blended by per-point weights.
///
/// ```
/// use ludion_core::math::glam::Vec3;
/// use ludion_renderer::{TerrainDraw, TerrainLayer};
///
/// let flat = TerrainDraw::new(
///     [2, 2],
///     1.0,
///     Vec3::ZERO,
///     vec![0.0; 4].into(),
///     vec![[0.0, 1.0, 0.0]; 4].into(),
///     [0.3, 0.5, 0.2],
///     0.9,
///     1,
/// )?;
/// assert_eq!(flat.size(), [2, 2]);
/// assert_eq!(flat.layers().len(), 1);
///
/// let grass = flat.layers()[0];
/// let rock = TerrainLayer {
///     base_color: [0.3, 0.3, 0.3],
///     ..grass
/// };
/// // One weight per layer slot at every point, summing to 255.
/// let weights = vec![[191, 64, 0, 0, 0, 0, 0, 0]; 4];
/// let layered = flat.with_layers(vec![grass, rock], weights.into(), 2)?;
/// assert_eq!(layered.layers().len(), 2);
/// assert!(!layered.with_cast_shadows(false).cast_shadows());
/// # Ok::<(), ludion_renderer::TerrainDrawError>(())
/// ```
#[derive(Clone, PartialEq, Debug)]
pub struct TerrainDraw {
    size: [u32; 2],
    spacing: f32,
    origin: Vec3,
    heights: Arc<[f32]>,
    normals: Arc<[[f32; 3]]>,
    layers: Arc<[TerrainLayer]>,
    weights: Option<Arc<[[u8; MAX_LAYERS]]>>,
    weights_hash: u64,
    content_hash: u64,
    cast_shadows: bool,
    tree: TreeCache,
}

/// The patch tree of one terrain value, built on first use and shared by its clones. Equal to every
/// other: the tree is a pure function of the fields beside it.
#[derive(Clone, Default)]
struct TreeCache(Arc<OnceLock<Arc<TerrainTree>>>);

impl PartialEq for TreeCache {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl fmt::Debug for TreeCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("TreeCache")
    }
}

impl TerrainDraw {
    /// A terrain of `size[0] * size[1]` points, `spacing` metres apart, centred on `origin` in the
    /// world. `content_hash` identifies the grid and its normals: the GPU copy is replaced only
    /// when it changes. `base_color` and `roughness` make the one layer, a dry dielectric covering
    /// every point until [`TerrainDraw::with_layers`] replaces it.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        size: [u32; 2],
        spacing: f32,
        origin: Vec3,
        heights: Arc<[f32]>,
        normals: Arc<[[f32; 3]]>,
        base_color: [f32; 3],
        roughness: f32,
        content_hash: u64,
    ) -> Result<Self, TerrainDrawError> {
        if !size
            .iter()
            .all(|side| (2..=MAX_TEXTURE_DIMENSION_2D).contains(side))
        {
            return Err(TerrainDrawError::Size(size));
        }
        let expected = size[0] as usize * size[1] as usize;
        for (field, got) in [("heights", heights.len()), ("normals", normals.len())] {
            if got != expected {
                return Err(TerrainDrawError::Length {
                    field,
                    expected,
                    got,
                });
            }
        }
        if !(spacing.is_finite() && spacing > 0.0) {
            return Err(TerrainDrawError::Spacing(spacing));
        }
        if !origin.is_finite() {
            return Err(TerrainDrawError::Origin(origin));
        }
        if let Some(index) = heights.iter().position(|h| !h.is_finite()) {
            return Err(TerrainDrawError::Height { index });
        }
        if let Some(index) = normals
            .iter()
            .position(|n| !n.iter().all(|c| c.is_finite()))
        {
            return Err(TerrainDrawError::Normal { index });
        }
        Ok(Self {
            size,
            spacing,
            origin,
            heights,
            normals,
            layers: Arc::new([TerrainLayer {
                base_color,
                roughness,
                metallic: 0.0,
                porosity: DEFAULT_POROSITY,
            }]),
            weights: None,
            weights_hash: 0,
            content_hash,
            cast_shadows: true,
            tree: TreeCache::default(),
        })
    }

    /// Replaces the ground's layers. `weights` holds, per point and row-major, one weight per
    /// layer slot: they sum to 255, and a slot past the last layer holds 0. `weights_hash`
    /// identifies them: the GPU copy is replaced only when it changes.
    pub fn with_layers(
        mut self,
        layers: Vec<TerrainLayer>,
        weights: Arc<[[u8; MAX_LAYERS]]>,
        weights_hash: u64,
    ) -> Result<Self, TerrainDrawError> {
        let count = layers.len();
        if !(1..=MAX_LAYERS).contains(&count) {
            return Err(TerrainDrawError::Layers(count));
        }
        let finite = |layer: &TerrainLayer| {
            let [r, g, b] = layer.base_color;
            [r, g, b, layer.roughness, layer.metallic, layer.porosity]
                .iter()
                .all(|v| v.is_finite())
        };
        if let Some(index) = layers.iter().position(|layer| !finite(layer)) {
            return Err(TerrainDrawError::Layer { index });
        }
        let expected = self.heights.len();
        if weights.len() != expected {
            return Err(TerrainDrawError::Length {
                field: "weights",
                expected,
                got: weights.len(),
            });
        }
        let bad = |point: &[u8; MAX_LAYERS]| {
            point.iter().map(|&w| u32::from(w)).sum::<u32>() != 255
                || point[count..].iter().any(|&w| w != 0)
        };
        if let Some(index) = weights.iter().position(bad) {
            return Err(TerrainDrawError::Weights { index });
        }
        self.layers = layers.into();
        self.weights = Some(weights);
        self.weights_hash = weights_hash;
        Ok(self)
    }

    /// Whether the ground casts into the sun's shadow maps; it does unless told not to. It receives
    /// shadows either way.
    pub fn with_cast_shadows(mut self, cast: bool) -> Self {
        self.cast_shadows = cast;
        self
    }

    /// Whether the ground casts into the sun's shadow maps.
    pub fn cast_shadows(&self) -> bool {
        self.cast_shadows
    }

    /// Grid points per side, x then z.
    pub fn size(&self) -> [u32; 2] {
        self.size
    }

    /// Metres between neighbouring points.
    pub fn spacing(&self) -> f32 {
        self.spacing
    }

    /// The world position of the grid centre, local `(0, 0, 0)`.
    pub fn origin(&self) -> Vec3 {
        self.origin
    }

    /// Every height, row-major.
    pub fn heights(&self) -> &[f32] {
        &self.heights
    }

    /// Every unit surface normal, row-major.
    pub fn normals(&self) -> &[[f32; 3]] {
        &self.normals
    }

    /// The ground layers, 1 to 8 of them.
    pub fn layers(&self) -> &[TerrainLayer] {
        &self.layers
    }

    /// Every point's layer weights, row-major; `None` is layer 0 everywhere.
    pub fn weights(&self) -> Option<&[[u8; MAX_LAYERS]]> {
        self.weights.as_deref()
    }

    /// The identity of the weights; 0 without them.
    pub fn weights_hash(&self) -> u64 {
        self.weights_hash
    }

    /// The identity of the heights and normals.
    pub fn content_hash(&self) -> u64 {
        self.content_hash
    }

    /// The patch tree of this value.
    pub(crate) fn tree(&self) -> Arc<TerrainTree> {
        let tree = self.tree.0.get_or_init(|| Arc::new(TerrainTree::new(self)));
        Arc::clone(tree)
    }
}

/// Why [`TerrainDraw::new`] refused its input.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum TerrainDrawError {
    /// A side holds fewer than 2 points or more than a texture can.
    Size([u32; 2]),
    /// `field` does not hold one entry per point.
    Length {
        /// `"heights"`, `"normals"` or `"weights"`.
        field: &'static str,
        /// `size[0] * size[1]`.
        expected: usize,
        /// The length passed.
        got: usize,
    },
    /// The spacing is not a finite positive number.
    Spacing(f32),
    /// The origin is not finite.
    Origin(Vec3),
    /// A height is not finite.
    Height {
        /// Its row-major index.
        index: usize,
    },
    /// A normal is not finite.
    Normal {
        /// Its row-major index.
        index: usize,
    },
    /// This many layers: a terrain blends 1 to 8.
    Layers(usize),
    /// A layer holds a value that is not finite.
    Layer {
        /// Its slot.
        index: usize,
    },
    /// A point's weights do not sum to 255, or weigh a slot with no layer.
    Weights {
        /// Its row-major index.
        index: usize,
    },
}

impl fmt::Display for TerrainDrawError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Size([x, z]) => write!(
                f,
                "a terrain of {x} x {z} points: each side must hold 2 to {MAX_TEXTURE_DIMENSION_2D}"
            ),
            Self::Length {
                field,
                expected,
                got,
            } => write!(
                f,
                "terrain {field} hold {got} entries, the size needs {expected}"
            ),
            Self::Spacing(spacing) => {
                write!(
                    f,
                    "terrain spacing {spacing} is not a finite positive number"
                )
            }
            Self::Origin(origin) => write!(f, "terrain origin {origin} is not finite"),
            Self::Height { index } => write!(f, "terrain height {index} is not finite"),
            Self::Normal { index } => write!(f, "terrain normal {index} is not finite"),
            Self::Layers(count) => {
                write!(
                    f,
                    "a terrain of {count} layers: it blends 1 to {MAX_LAYERS}"
                )
            }
            Self::Layer { index } => write!(f, "terrain layer {index} is not finite"),
            Self::Weights { index } => write!(
                f,
                "terrain weights {index} must sum to 255 and be 0 past the last layer"
            ),
        }
    }
}

impl std::error::Error for TerrainDrawError {}
