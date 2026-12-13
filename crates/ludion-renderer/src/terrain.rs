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
//! A receiver has the opposite fault: its coarse chord lies *below* the fine surface over a convex
//! stretch, so below the caster, and it shadows itself. Each camera patch therefore carries a
//! **rise**, the signed bound `max(fine - coarse, 0)` taken like the drop (a concave hollow, where
//! the chord sits above the ground, is not lifted; monotone up the levels, so morphing never lowers
//! it): its own corner rises (`rise`) and the next
//! coarser level's corner field at its corners (`rise_coarse`). The vertex stage blends them by the
//! morph factor, so a patch morphed into its parent's level rises as the parent does and neighbours
//! meet without a step. Only the sun-shadow lookup is lifted, by that rise, onto or above the fine
//! ground (`sun_shadow_lift` in `shade`); the drawn surface, its normals, the view vector, the light
//! lookups and GI keep the unlifted position. The far ring's tree takes its rises over the walkable
//! points alone and has no caster drops, since the ring casts nothing to receive.
//!
//! # Shader interface
//!
//! Group 4, which keeps the mesh-material group off terrain pipelines:
//!
//! | binding | declaration | stages |
//! |---|---|---|
//! | 0 | `var<uniform> terrain: TerrainParams` | vertex, fragment |
//! | 1 | `terrain_height: texture_2d<f32>` (`R32Float`, read by `textureLoad` only) | vertex |
//! | 2 | `terrain_normal: texture_2d<f32>` (`Rg16Float` nx, nz; filterable) | vertex, fragment |
//! | 3 | `terrain_sampler: sampler` (linear, clamp to edge) | fragment |
//! | 4 | `terrain_weights_a: texture_2d<f32>` (`Rgba8Unorm`, layers 0 to 3) | vertex, fragment |
//! | 5 | `terrain_weights_b: texture_2d<f32>` (`Rgba8Unorm`, layers 4 to 7) | vertex, fragment |
//! | 6 | `terrain_albedo: texture_2d_array<f32>` (sRGB, one slice per layer slot) | fragment |
//! | 7 | `terrain_surface: texture_2d_array<f32>` (linear, one slice per layer slot) | fragment |
//! | 8 | `terrain_layer_sampler: sampler` (the mesh's repeating material sampler) | fragment |
//! | 9 | `var<uniform> terrain_far: TerrainFarParams` | vertex |
//! | 10 | `terrain_far_height: texture_2d<f32>` (`R32Float`, read by `textureLoad` only) | vertex |
//! | 11 | `terrain_far_normal: texture_2d<f32>` (`Rg16Float` nx, nz) | vertex |
//! | 12 | `terrain_far_weights_a: texture_2d<f32>` (`Rgba8Unorm`, layers 0 to 3) | vertex |
//! | 13 | `terrain_far_weights_b: texture_2d<f32>` (`Rgba8Unorm`, layers 4 to 7) | vertex |
//!
//! The camera's pipelines (scene, prepass, decal receiver) bind 9 to 13
//! (`snippets/terrain_far.wgsl`); the shadow casters' layout stops at 8. Without a far ring, 9 holds
//! zeros and 10 to 13 hold 1×1 textures, so one layout serves both camera paths.
//! `ny = sqrt(max(0, 1 - nx² - nz²))`.
//!
//! ```wgsl
//! struct TerrainLayerParams {
//!     base_roughness: vec4<f32>,
//!     metallic_porosity: vec4<f32>, // z normal scale, w occlusion strength
//!     tiling: vec4<f32>,            // x repeats per metre, yzw the scene origin's repeat fraction
//!     flags: vec4<u32>,             // x: bit 0 albedo map, bit 1 surface map, bit 2 triplanar
//! } // 64 bytes
//!
//! struct TerrainParams {
//!     origin: vec3<f32>,
//!     spacing: f32,
//!     size: vec2<u32>,
//!     half_extent: vec2<f32>,
//!     layer_count: u32,
//!     layers: array<TerrainLayerParams, 8>,
//! } // 560 bytes
//!
//! struct TerrainFarParams {
//!     size: vec2<u32>,            // the virtual grid
//!     offset: vec2<u32>,          // where the walkable grid starts in it
//!     far_size: vec2<u32>,
//!     far_half_extent: vec2<f32>,
//!     far_spacing: f32,
//!     blend: f32,                 // the blend band in metres
//! } // 40 bytes
//! ```
//!
//! Instance inputs are `@location(0) patch_cell: vec4<u32>`, `@location(1) patch_morph: vec4<f32>`
//! and `@location(2) patch_drop: vec4<f32>`; there is no per-vertex buffer, the grid coordinate
//! derives from `vertex_index`. The shader passes the morph's eye to `terrain_vertex`. The normal
//! is sampled at `uv = (q + 0.5) / size`, where `q` is the morphed point coordinate passed as a
//! varying.
//!
//! The scene pipeline samples all 21 fragment textures (the sun's 2, the environment's 14, the
//! normal, the two weights and the two layer arrays) and 4 of the 16 fragment samplers. The vertex
//! stage holds 10 of the WebGPU floor's 16 sampled textures (the sun's 2, the height, the normal,
//! the two weights and the far ring's four). A far ring can add no fragment texture.
//!
//! # Layers
//!
//! Up to [`TERRAIN_MAX_LAYERS`] [`TerrainLayer`]s, blended by the weights sampled at the normal's
//! `uv`, then lit and wetted by rain as one surface. Without weights two 1×1 textures hold layer 0.
//!
//! A layer may carry the maps of a [`TerrainLayerMaps`], tiled in world metres and projected from
//! above or from three axes; a layer without one keeps its flat values and costs no sample. Per
//! pixel the ground takes the normal and the two weight samples, plus, for each layer of non-zero
//! weight, its present maps times the planes used: at most 2 for [`TerrainProjection::Top`], at
//! most 6 for [`TerrainProjection::Triplanar`] and 2 of those on flat ground. A border of two
//! textured `Top` layers costs 3 + 4; the worst case, 8 triplanar layers, 3 + 48.
//!
//! # Decals
//!
//! An `all` or `exclude` decal paints the ground as any surface. An `only` list names it by
//! [`TERRAIN_RECEIVER`](crate::TERRAIN_RECEIVER), and the `decal_receivers` pass then redraws the
//! camera's patches, writing that id where they are the visible surface.
//!
//! # Far ring
//!
//! A [`TerrainFar`] extends the ground past the walkable square, drawn only. The camera's patches
//! then come from one quadtree over a **virtual grid**: the walkable grid padded on every side by
//! `r = ceil((far half extent - walkable half extent) / spacing)` points per axis, at the walkable
//! spacing. One tree under one morph rule leaves no T-junction between ring and ground, and every
//! point is covered once.
//!
//! Inside the square a virtual point has the walkable height, so the nearest level there is still
//! the collision surface. Outside it has `mix(h_edge, h_far, s)`: `h_edge` is the walkable height
//! at the point clamped onto the square, `h_far` the far grid's bilinear sample, clamped to its
//! edge, and `s = clamp(d / (FAR_BLEND_CELLS * far spacing), 0, 1)` with `d` the Chebyshev distance
//! outside the square. `s` is 0 at the edge, so there is no step.
//!
//! A node wholly inside the square takes the bounds of its walkable points. One reaching outside
//! takes the union of the walkable heights over its span clamped onto the square and the far
//! heights over the far cells it covers, which is conservative and spares evaluating every virtual
//! point.
//!
//! The camera views (scene, its medium twin, prepass, secondary views and probe faces) draw the
//! extended tree through the far entry points (`vs_far`). The vertex stage blends the weights as it
//! does the height, from the clamped edge point to the far grid, and derives the normal from the
//! drawn height: the gradients of the edge and far surfaces blended by `s`, plus `(h_far - h_edge)`
//! times the gradient of `s`, so the band is lit as the ramp it is (`mirror::extended_normal`).
//! It passes both on: a fragment over the walkable square reads the point textures as without a
//! ring, one outside it takes the varyings, and both are shaded by the one `terrain_shade`.
//!
//! The ring receives sun shadows and casts none: shadow maps draw the walkable tree. Far casters
//! wait for a low sun showing unshadowed ring hills in the T5 look. The virtual grid is at most
//! 8192 cells a side.
//!
//! At the design case (1025² points at 1 m, a 1 km ring at 8 m, no frustum) a view selects about
//! 510 patches (147 000 vertices, 261 000 triangles) from the centre and 500 (144 000 and 255 000)
//! from a walkable edge.

use std::fmt;
use std::sync::{Arc, OnceLock};

use ludion_assets::cooked::CompressedFormat;
use ludion_core::diagnostics::DiagnosticCode;
use ludion_core::math::glam::Vec3;
use ludion_render_graph::MAX_TEXTURE_DIMENSION_2D;

use crate::scene::{DEFAULT_POROSITY, MapImage};

pub(crate) mod gpu;
mod maps;
#[cfg_attr(not(test), allow(dead_code))] // the CPU twin of the vertex shader; only tests call it
pub(crate) mod mirror;
pub(crate) mod tree;

use tree::{MAX_LEVELS, TerrainTree};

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
pub const TERRAIN_MAX_LAYERS: usize = 8;
/// The width of the band outside the walkable square over which heights go from its edge to the far
/// grid, in far cells. Provisional: not yet measured.
const FAR_BLEND_CELLS: f32 = 2.0;
/// The most cells a side of the virtual grid holds: what the tree's levels cover.
const MAX_VIRTUAL_CELLS: u64 = (PATCH_QUADS << (MAX_LEVELS - 1)) as u64;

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

impl TerrainLayer {
    /// Whether every value is finite and in the range the lighting accepts.
    fn is_valid(&self) -> bool {
        let unit = |v: f32| (0.0..=1.0).contains(&v);
        self.base_color.iter().all(|c| c.is_finite() && *c >= 0.0)
            && unit(self.roughness)
            && unit(self.metallic)
            && unit(self.porosity)
    }
}

/// How a layer's maps are laid over the ground.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum TerrainProjection {
    /// From above, on the world's xz: cheap, and stretched on steep ground.
    #[default]
    Top,
    /// From the three world axes, weighted by the ground's normal.
    Triplanar,
}

/// One layer's maps and how they are sampled.
///
/// `albedo` is sRGB and multiplies [`TerrainLayer::base_color`]. `surface` is linear RGBA8:
///
/// - `r`, `g`: the tangent-space normal's x and y, encoded `v * 0.5 + 0.5` (z is rebuilt);
/// - `b`: the roughness multiplier, glTF metallic-roughness `.g`;
/// - `a`: occlusion, glTF occlusion `.r`.
///
/// A neutral texel is `(128, 128, 255, 255)`. Metallic stays the layer's flat value.
#[derive(Clone, PartialEq, Debug)]
pub struct TerrainLayerMaps {
    /// The sRGB colour map.
    pub albedo: Option<MapImage>,
    /// The linear normal, roughness and occlusion map.
    pub surface: Option<MapImage>,
    /// Repeats per metre.
    pub tiling: f32,
    /// How the maps are laid over the ground.
    pub projection: TerrainProjection,
    /// Scales the normal's x and y.
    pub normal_scale: f32,
    /// How much of the occlusion applies, 0 to 1.
    pub occlusion_strength: f32,
}

impl TerrainLayerMaps {
    /// The two arrays' maps, each with its name and whether its array is sRGB.
    fn slots(&self) -> [(&'static str, Option<&MapImage>, bool); 2] {
        [
            ("albedo", self.albedo.as_ref(), true),
            ("surface", self.surface.as_ref(), false),
        ]
    }

    fn is_valid(&self) -> bool {
        self.tiling.is_finite()
            && self.tiling > 0.0
            && self.normal_scale.is_finite()
            && (0.0..=1.0).contains(&self.occlusion_strength)
    }
}

/// What every present map of one array must share: the block format and mip count of a cooked
/// image, `None` for a decoded one.
type Encoding = Option<(CompressedFormat, u32)>;

fn encoding(image: &MapImage) -> Encoding {
    match image {
        MapImage::Source(_) => None,
        MapImage::Cooked(cooked) => Some((cooked.image.format, cooked.image.level_count())),
    }
}

/// Whether `image` can fill a slice of an array of colour space `srgb`, as far as it alone says.
fn fits_array(image: &MapImage, srgb: bool) -> bool {
    match image {
        MapImage::Source(source) => {
            source.rgba.len() == source.width as usize * source.height as usize * 4
        }
        MapImage::Cooked(cooked) => crate::compressed::validate(&cooked.image, srgb).is_ok(),
    }
}

/// Checks that `maps` fill two texture arrays of one size.
fn check_maps(maps: &[TerrainLayerMaps]) -> Result<(), TerrainDrawError> {
    if let Some(index) = maps.iter().position(|layer| !layer.is_valid()) {
        return Err(TerrainDrawError::LayerMaps { index });
    }
    let present = || {
        maps.iter().enumerate().flat_map(|(layer, maps)| {
            maps.slots()
                .into_iter()
                .enumerate()
                .filter_map(move |(array, (map, image, srgb))| {
                    image.map(|image| (layer, array, map, image, srgb))
                })
        })
    };
    let Some(expected) = present().next().map(|(.., image, _)| image.size()) else {
        return Ok(());
    };
    for (layer, _, map, image, _) in present() {
        let size = image.size();
        if size.iter().any(|&side| side > MAX_TEXTURE_DIMENSION_2D) {
            return Err(TerrainDrawError::LayerMapTooLarge { layer, map, size });
        }
        if size != expected || size.contains(&0) {
            return Err(TerrainDrawError::LayerMapSize {
                layer,
                map,
                size,
                expected,
            });
        }
    }
    let mut shared: [Option<Encoding>; 2] = [None; 2];
    for (layer, array, map, image, srgb) in present() {
        let own = encoding(image);
        if *shared[array].get_or_insert(own) != own || !fits_array(image, srgb) {
            return Err(TerrainDrawError::LayerMapEncoding { layer, map });
        }
    }
    Ok(())
}

/// The identity of the arrays `maps` fill; 0 without maps.
fn hash_maps(maps: &[TerrainLayerMaps]) -> u64 {
    if maps.is_empty() {
        return 0;
    }
    let mut bytes = Vec::new();
    for (slot, layer) in maps.iter().enumerate() {
        for (kind, (_, image, _)) in layer.slots().into_iter().enumerate() {
            let Some(image) = image else {
                continue;
            };
            let format = match encoding(image) {
                None => 0,
                Some((CompressedFormat::Bc7, _)) => 1,
                Some((CompressedFormat::Astc4x4, _)) => 2,
            };
            bytes.extend([slot as u8, kind as u8, format]);
            bytes.extend(image.identity().to_le_bytes());
            for side in image.size() {
                bytes.extend(side.to_le_bytes());
            }
        }
    }
    ludion_assets::content_hash(&bytes)
}

/// The coarse ground around a terrain, drawn only: a height grid and its normals as plain data,
/// centred on the terrain's origin and laid out as [`TerrainDraw`]'s. [`TerrainDraw::with_far`]
/// attaches it.
#[derive(Clone, PartialEq, Debug)]
pub struct TerrainFar {
    size: [u32; 2],
    spacing: f32,
    heights: Arc<[f32]>,
    normals: Arc<[[f32; 3]]>,
    weights: Option<Arc<[[u8; TERRAIN_MAX_LAYERS]]>>,
    content_hash: u64,
    weights_hash: u64,
}

impl TerrainFar {
    /// A far grid of `size[0] * size[1]` points, `spacing` metres apart. `content_hash` identifies
    /// the grid and its normals.
    pub fn new(
        size: [u32; 2],
        spacing: f32,
        heights: Arc<[f32]>,
        normals: Arc<[[f32; 3]]>,
        content_hash: u64,
    ) -> Result<Self, TerrainDrawError> {
        check_grid(size, spacing, &heights, &normals)?;
        Ok(Self {
            size,
            spacing,
            heights,
            normals,
            weights: None,
            content_hash,
            weights_hash: 0,
        })
    }

    /// Gives every far point one weight per layer slot, summing to 255. `weights_hash` identifies
    /// them. Which slots have a layer is checked by [`TerrainDraw::with_far`].
    pub fn with_weights(
        mut self,
        weights: Arc<[[u8; TERRAIN_MAX_LAYERS]]>,
        weights_hash: u64,
    ) -> Result<Self, TerrainDrawError> {
        check_weights(&weights, self.heights.len(), TERRAIN_MAX_LAYERS)?;
        self.weights = Some(weights);
        self.weights_hash = weights_hash;
        Ok(self)
    }

    /// Grid points per side, x then z.
    pub fn size(&self) -> [u32; 2] {
        self.size
    }

    /// Metres between neighbouring points.
    pub fn spacing(&self) -> f32 {
        self.spacing
    }

    /// Every height, row-major, relative to the terrain's origin.
    pub fn heights(&self) -> &[f32] {
        &self.heights
    }

    /// Every unit surface normal, row-major.
    pub fn normals(&self) -> &[[f32; 3]] {
        &self.normals
    }

    /// Every point's layer weights, row-major; `None` is layer 0 everywhere.
    pub fn weights(&self) -> Option<&[[u8; TERRAIN_MAX_LAYERS]]> {
        self.weights.as_deref()
    }

    /// The identity of the heights and normals.
    pub fn content_hash(&self) -> u64 {
        self.content_hash
    }

    /// The identity of the weights; 0 without them.
    pub fn weights_hash(&self) -> u64 {
        self.weights_hash
    }
}

/// Checks that a grid's size, spacing, heights and normals fit together.
fn check_grid(
    size: [u32; 2],
    spacing: f32,
    heights: &[f32],
    normals: &[[f32; 3]],
) -> Result<(), TerrainDrawError> {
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
    if let Some(index) = heights.iter().position(|h| !h.is_finite()) {
        return Err(TerrainDrawError::Height { index });
    }
    if let Some(index) = normals
        .iter()
        .position(|n| !n.iter().all(|c| c.is_finite()))
    {
        return Err(TerrainDrawError::Normal { index });
    }
    Ok(())
}

/// Whether a point weighs a slot at or past `count`.
fn weighs_past(point: &[u8; TERRAIN_MAX_LAYERS], count: usize) -> bool {
    point[count..].iter().any(|&w| w != 0)
}

/// Checks one weight set per point, each summing to 255 over the first `count` slots.
fn check_weights(
    weights: &[[u8; TERRAIN_MAX_LAYERS]],
    expected: usize,
    count: usize,
) -> Result<(), TerrainDrawError> {
    if weights.len() != expected {
        return Err(TerrainDrawError::Length {
            field: "weights",
            expected,
            got: weights.len(),
        });
    }
    let bad = |point: &[u8; TERRAIN_MAX_LAYERS]| {
        point.iter().map(|&w| u32::from(w)).sum::<u32>() != 255 || weighs_past(point, count)
    };
    match weights.iter().position(bad) {
        Some(index) => Err(TerrainDrawError::Weights { index }),
        None => Ok(()),
    }
}

/// How many points the virtual grid adds on each side of `draw`, x then z, as far as `far` reaches.
fn far_padding(draw: &TerrainDraw, far: &TerrainFar) -> [u64; 2] {
    let half = |side: u32, spacing: f32| (side - 1) as f32 * spacing / 2.0;
    [0, 1].map(|axis| {
        let past = half(far.size[axis], far.spacing) - half(draw.size[axis], draw.spacing);
        // The cast saturates, and the cap refuses what it saturated.
        u64::from((past / draw.spacing).ceil() as u32)
    })
}

/// One terrain to draw: a height grid and its normals as plain data, with ground layers blended by
/// per-point weights.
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
    weights: Option<Arc<[[u8; TERRAIN_MAX_LAYERS]]>>,
    weights_hash: u64,
    maps: Arc<[TerrainLayerMaps]>,
    maps_hash: u64,
    content_hash: u64,
    cast_shadows: bool,
    far: Option<TerrainFar>,
    tree: TreeCache,
}

/// The patch trees of one terrain value, each built on first use and shared by its clones. Equal to
/// every other: a tree is a pure function of the fields beside it.
#[derive(Clone, Default)]
struct TreeCache {
    walkable: Arc<OnceLock<Arc<TerrainTree>>>,
    /// Over the virtual grid of the far ring; replaced whenever the ring changes.
    extended: Arc<OnceLock<Arc<TerrainTree>>>,
}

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
        check_grid(size, spacing, &heights, &normals)?;
        if !origin.is_finite() {
            return Err(TerrainDrawError::Origin(origin));
        }
        let ground = TerrainLayer {
            base_color,
            roughness,
            metallic: 0.0,
            porosity: DEFAULT_POROSITY,
        };
        if !ground.is_valid() {
            return Err(TerrainDrawError::Layer { index: 0 });
        }
        Ok(Self {
            size,
            spacing,
            origin,
            heights,
            normals,
            layers: Arc::new([ground]),
            weights: None,
            weights_hash: 0,
            maps: Arc::new([]),
            maps_hash: 0,
            content_hash,
            cast_shadows: true,
            far: None,
            tree: TreeCache::default(),
        })
    }

    /// Replaces the ground's layers. `weights` holds, per point and row-major, one weight per
    /// layer slot: they sum to 255, and a slot past the last layer holds 0. `weights_hash`
    /// identifies them: the GPU copy is replaced only when it changes. The new layers have no
    /// maps, and the far ring is dropped: its weights are checked against the layers, so the order
    /// is `new`, `with_layers`, `with_layer_maps`, [`TerrainDraw::with_far`].
    pub fn with_layers(
        mut self,
        layers: Vec<TerrainLayer>,
        weights: Arc<[[u8; TERRAIN_MAX_LAYERS]]>,
        weights_hash: u64,
    ) -> Result<Self, TerrainDrawError> {
        let count = layers.len();
        if !(1..=TERRAIN_MAX_LAYERS).contains(&count) {
            return Err(TerrainDrawError::Layers(count));
        }
        if let Some(index) = layers.iter().position(|layer| !layer.is_valid()) {
            return Err(TerrainDrawError::Layer { index });
        }
        check_weights(&weights, self.heights.len(), count)?;
        self.layers = layers.into();
        self.weights = Some(weights);
        self.weights_hash = weights_hash;
        self.maps = Arc::new([]);
        self.maps_hash = 0;
        self.far = None;
        self.tree.extended = Arc::default();
        Ok(self)
    }

    /// Gives each layer its maps, one entry per layer in slot order. Every present map of a terrain
    /// has one size, and one array's maps one encoding; the GPU arrays are rebuilt only when the
    /// maps' identities change.
    ///
    /// ```
    /// use std::sync::Arc;
    /// use ludion_core::math::glam::Vec3;
    /// use ludion_renderer::{
    ///     MapImage, TerrainDraw, TerrainLayerMaps, TerrainProjection, TextureImage,
    /// };
    ///
    /// let solid = |rgba: [u8; 4], hash: u64| {
    ///     MapImage::Source(Arc::new(TextureImage {
    ///         width: 4,
    ///         height: 4,
    ///         rgba: rgba.repeat(16),
    ///         hash,
    ///         filter_linear: true,
    ///         premultiplied_on_load: false,
    ///         mean: [1.0; 4],
    ///     }))
    /// };
    /// let ground = TerrainDraw::new(
    ///     [2, 2],
    ///     1.0,
    ///     Vec3::ZERO,
    ///     vec![0.0; 4].into(),
    ///     vec![[0.0, 1.0, 0.0]; 4].into(),
    ///     [1.0; 3],
    ///     0.9,
    ///     1,
    /// )?
    /// .with_layer_maps(vec![TerrainLayerMaps {
    ///     albedo: Some(solid([90, 120, 40, 255], 2)),
    ///     surface: Some(solid([128, 128, 255, 255], 3)),
    ///     tiling: 0.25,
    ///     projection: TerrainProjection::Top,
    ///     normal_scale: 1.0,
    ///     occlusion_strength: 1.0,
    /// }])?;
    /// assert_eq!(ground.layer_maps().len(), 1);
    /// assert_ne!(ground.maps_hash(), 0);
    /// # Ok::<(), ludion_renderer::TerrainDrawError>(())
    /// ```
    pub fn with_layer_maps(
        mut self,
        maps: Vec<TerrainLayerMaps>,
    ) -> Result<Self, TerrainDrawError> {
        if maps.len() != self.layers.len() {
            return Err(TerrainDrawError::Length {
                field: "layer maps",
                expected: self.layers.len(),
                got: maps.len(),
            });
        }
        check_maps(&maps)?;
        self.maps_hash = hash_maps(&maps);
        self.maps = maps.into();
        Ok(self)
    }

    /// Surrounds the ground with a far ring (module doc, "Far ring"). The far grid must be no finer
    /// than the terrain and cover it, and its weights may weigh only slots that have a layer.
    ///
    /// ```
    /// use ludion_core::math::glam::Vec3;
    /// use ludion_renderer::{TerrainDraw, TerrainFar};
    ///
    /// let up = [0.0, 1.0, 0.0];
    /// // 1 m of walkable ground inside 32 m of far ground.
    /// let far = TerrainFar::new([5, 5], 8.0, vec![0.0; 25].into(), vec![up; 25].into(), 2)?;
    /// let ground = TerrainDraw::new(
    ///     [2, 2],
    ///     1.0,
    ///     Vec3::ZERO,
    ///     vec![0.0; 4].into(),
    ///     vec![up; 4].into(),
    ///     [0.3, 0.5, 0.2],
    ///     0.9,
    ///     1,
    /// )?
    /// .with_far(far)?;
    /// assert_eq!(ground.far().map(TerrainFar::size), Some([5, 5]));
    /// # Ok::<(), ludion_renderer::TerrainDrawError>(())
    /// ```
    pub fn with_far(mut self, far: TerrainFar) -> Result<Self, TerrainDrawError> {
        let refuse = |reason| Err(TerrainDrawError::Far(reason));
        if far.spacing < self.spacing {
            return refuse("its spacing is finer than the walkable spacing");
        }
        let extent = |side: u32, spacing: f32| (side - 1) as f32 * spacing;
        if (0..2)
            .any(|axis| extent(far.size[axis], far.spacing) < extent(self.size[axis], self.spacing))
        {
            return refuse("it is smaller than the walkable ground on one axis");
        }
        let padding = far_padding(&self, &far);
        if (0..2).any(|axis| u64::from(self.size[axis] - 1) + 2 * padding[axis] > MAX_VIRTUAL_CELLS)
        {
            return refuse(
                "ring and ground exceed 8192 cells a side at the walkable spacing: shrink the \
                 ring or coarsen the walkable spacing",
            );
        }
        let count = self.layers.len();
        if far
            .weights()
            .is_some_and(|weights| weights.iter().any(|point| weighs_past(point, count)))
        {
            return refuse("its weights weigh a slot with no layer: set the layers first");
        }
        self.far = Some(far);
        self.tree.extended = Arc::default();
        Ok(self)
    }

    /// The far ring around the ground.
    pub fn far(&self) -> Option<&TerrainFar> {
        self.far.as_ref()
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

    /// Moves the grid centre to `origin`. The patch trees are kept: they are origin-independent,
    /// taking the origin when a view selects from them.
    ///
    /// ```
    /// use ludion_core::math::glam::Vec3;
    /// use ludion_renderer::TerrainDraw;
    ///
    /// let up = [0.0, 1.0, 0.0];
    /// let ground = TerrainDraw::new(
    ///     [2, 2],
    ///     1.0,
    ///     Vec3::ZERO,
    ///     vec![0.0; 4].into(),
    ///     vec![up; 4].into(),
    ///     [0.5; 3],
    ///     1.0,
    ///     1,
    /// )?
    /// .with_origin(Vec3::new(7.0, 3.0, -5.0))?;
    /// assert_eq!(ground.origin(), Vec3::new(7.0, 3.0, -5.0));
    /// # Ok::<(), ludion_renderer::TerrainDrawError>(())
    /// ```
    pub fn with_origin(mut self, origin: Vec3) -> Result<Self, TerrainDrawError> {
        if !origin.is_finite() {
            return Err(TerrainDrawError::Origin(origin));
        }
        self.origin = origin;
        Ok(self)
    }

    /// The world height of the nearest level's surface at world `(x, z)`, the collision surface;
    /// `None` outside the walkable square.
    ///
    /// ```
    /// use ludion_core::math::glam::Vec3;
    /// use ludion_renderer::TerrainDraw;
    ///
    /// let up = [0.0, 1.0, 0.0];
    /// let ramp = TerrainDraw::new(
    ///     [2, 2],
    ///     2.0,
    ///     Vec3::new(0.0, 10.0, 0.0),
    ///     vec![0.0, 4.0, 0.0, 4.0].into(),
    ///     vec![up; 4].into(),
    ///     [0.5; 3],
    ///     1.0,
    ///     1,
    /// )?;
    /// assert_eq!(ramp.surface_height(0.0, 0.0), Some(12.0));
    /// assert_eq!(ramp.surface_height(1.5, 0.0), None);
    /// # Ok::<(), ludion_renderer::TerrainDrawError>(())
    /// ```
    pub fn surface_height(&self, x: f32, z: f32) -> Option<f32> {
        // In cells: a rounding hair past an edge counts as on it.
        const SLACK: f32 = 1e-4;
        let cell = |world: f32, origin: f32, side: u32| {
            let last = (side - 1) as f32;
            let at = (world - origin + last * self.spacing / 2.0) / self.spacing;
            if !(-SLACK..=last + SLACK).contains(&at) {
                return None;
            }
            let at = at.clamp(0.0, last);
            let index = (at as u32).min(side - 2);
            Some((index, at - index as f32))
        };
        let (ix, fx) = cell(x, self.origin.x, self.size[0])?;
        let (iz, fz) = cell(z, self.origin.z, self.size[1])?;
        let h = |x: u32, z: u32| self.heights[(z * self.size[0] + x) as usize];
        // The quad splits from (ix, iz + 1) to (ix + 1, iz), as the collider's does.
        let local = if fx + fz <= 1.0 {
            let base = h(ix, iz);
            base + fx * (h(ix + 1, iz) - base) + fz * (h(ix, iz + 1) - base)
        } else {
            let base = h(ix + 1, iz + 1);
            base + (1.0 - fx) * (h(ix, iz + 1) - base) + (1.0 - fz) * (h(ix + 1, iz) - base)
        };
        Some(self.origin.y + local)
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

    /// The ground layers, 1 to [`TERRAIN_MAX_LAYERS`] of them.
    pub fn layers(&self) -> &[TerrainLayer] {
        &self.layers
    }

    /// Every point's layer weights, row-major; `None` is layer 0 everywhere.
    pub fn weights(&self) -> Option<&[[u8; TERRAIN_MAX_LAYERS]]> {
        self.weights.as_deref()
    }

    /// The identity of the weights; 0 without them.
    pub fn weights_hash(&self) -> u64 {
        self.weights_hash
    }

    /// Each layer's maps in slot order; empty when no layer has any.
    pub fn layer_maps(&self) -> &[TerrainLayerMaps] {
        &self.maps
    }

    /// The identity of the maps' arrays; 0 without them. Tiling, projection and the scales are
    /// parameters, not part of it.
    pub fn maps_hash(&self) -> u64 {
        self.maps_hash
    }

    /// The identity of the heights and normals.
    pub fn content_hash(&self) -> u64 {
        self.content_hash
    }

    /// The patch tree of the walkable ground.
    pub(crate) fn tree(&self) -> Arc<TerrainTree> {
        let tree = self
            .tree
            .walkable
            .get_or_init(|| Arc::new(TerrainTree::new(self)));
        Arc::clone(tree)
    }

    /// The patch tree over the virtual grid; `None` without a far ring.
    pub(crate) fn extended_tree(&self) -> Option<Arc<TerrainTree>> {
        let far = self.far.as_ref()?;
        let tree = self
            .tree
            .extended
            .get_or_init(|| Arc::new(TerrainTree::extended(self, far)));
        Some(Arc::clone(tree))
    }

    /// The patch tree the camera views select from.
    pub(crate) fn camera_tree(&self) -> Arc<TerrainTree> {
        self.extended_tree().unwrap_or_else(|| self.tree())
    }
}

/// Why [`TerrainDraw`] or [`TerrainFar`] refused its input.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum TerrainDrawError {
    /// A side holds fewer than 2 points or more than a texture can.
    Size([u32; 2]),
    /// `field` does not hold one entry per point.
    Length {
        /// `"heights"`, `"normals"`, `"weights"` or `"layer maps"`.
        field: &'static str,
        /// `size[0] * size[1]`, or the layer count for the layer maps.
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
    /// This many layers: a terrain blends 1 to [`TERRAIN_MAX_LAYERS`].
    Layers(usize),
    /// A layer holds a value that is not finite or out of range.
    Layer {
        /// Its slot.
        index: usize,
    },
    /// A point's weights do not sum to 255, or weigh a slot with no layer.
    Weights {
        /// Its row-major index.
        index: usize,
    },
    /// The far ring does not fit the terrain, for this reason.
    Far(&'static str),
    /// A layer's tiling, normal scale or occlusion strength is out of range.
    LayerMaps {
        /// Its slot.
        index: usize,
    },
    /// A map's size is not the terrain's one map size.
    LayerMapSize {
        /// Its layer's slot.
        layer: usize,
        /// `"albedo"` or `"surface"`.
        map: &'static str,
        /// Its width and height.
        size: [u32; 2],
        /// The first present map's.
        expected: [u32; 2],
    },
    /// A map has a side no texture can hold.
    LayerMapTooLarge {
        /// Its layer's slot.
        layer: usize,
        /// `"albedo"` or `"surface"`.
        map: &'static str,
        /// Its width and height.
        size: [u32; 2],
    },
    /// A map's encoding, colour space or stored bytes do not fit its array.
    LayerMapEncoding {
        /// Its layer's slot.
        layer: usize,
        /// `"albedo"` or `"surface"`.
        map: &'static str,
    },
}

impl TerrainDrawError {
    /// The diagnostic code of a refusal that has one; the caller reports it.
    pub fn code(&self) -> Option<DiagnosticCode> {
        match self {
            Self::LayerMapSize { .. }
            | Self::LayerMapTooLarge { .. }
            | Self::LayerMapEncoding { .. } => Some(ludion_core::codes::code::TERRAIN_LAYER_MAPS),
            _ => None,
        }
    }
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
                    "a terrain of {count} layers: it blends 1 to {TERRAIN_MAX_LAYERS}"
                )
            }
            Self::Layer { index } => write!(
                f,
                "terrain layer {index} has a value that is not finite or out of range: roughness, \
                 metallic and porosity lie in 0 to 1, colour is 0 or more"
            ),
            Self::Weights { index } => write!(
                f,
                "terrain weights {index} must sum to 255 and be 0 past the last layer"
            ),
            Self::Far(reason) => write!(f, "terrain far ring: {reason}"),
            Self::LayerMaps { index } => write!(
                f,
                "terrain layer {index}'s maps: tiling must be finite and above 0, the normal scale \
                 finite and the occlusion strength in 0 to 1"
            ),
            Self::LayerMapSize {
                layer,
                map,
                size: [w, h],
                expected: [ew, eh],
            } => write!(
                f,
                "terrain layer {layer}'s {map} map is {w} x {h}, the terrain's first map is {ew} x \
                 {eh}: resize every layer map to one size, e.g. 1024 x 1024"
            ),
            Self::LayerMapTooLarge {
                layer,
                map,
                size: [w, h],
            } => write!(
                f,
                "terrain layer {layer}'s {map} map is {w} x {h}; a side holds at most \
                 {MAX_TEXTURE_DIMENSION_2D} texels — downsize it"
            ),
            Self::LayerMapEncoding { layer, map } => write!(
                f,
                "terrain layer {layer}'s {map} map does not fit the {map} array: load every layer \
                 map of a terrain on one axis (all source images, or all cooked in one format), \
                 with albedo cooked sRGB and surface linear, and re-cook a damaged one"
            ),
        }
    }
}

impl std::error::Error for TerrainDrawError {}
