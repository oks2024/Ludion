//! The typed `kind: terrain` document.
//!
//! Every optional field is an `Option` (or an empty list, or a `false` bool) that the writer omits,
//! so a round trip adds no key the author did not write; the defaults live in the accessor methods.
//! Reals are `f32` so the canonical writer prints the shortest round-trip form.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The document's `kind:` string.
pub const KIND: &str = "terrain";
/// The most grid points a side may hold.
pub const MAX_POINTS_PER_SIDE: u32 = 4097;
/// The finest grid spacing, in metres.
pub const MIN_SPACING_METRES: f32 = 0.05;
/// The coarsest grid spacing, in metres.
pub const MAX_SPACING_METRES: f32 = 1_000.0;
/// The widest a path may be, `width` plus both banks, in metres.
pub const MAX_PATH_BREADTH_METRES: f32 = 10_000.0;
/// How far beyond the terrain's edge a path point may sit, in metres, on each axis.
pub const MAX_PATH_OVERHANG_METRES: f32 = 1_000.0;
/// The most points one path may have.
pub const MAX_PATH_POINTS: usize = 1_024;
/// The most points all paths together may have.
pub const MAX_TOTAL_PATH_POINTS: usize = 4_096;
/// The most reference samples one path may need: its length divided by the grid spacing.
pub const MAX_PATH_SAMPLES: f64 = 65_536.0;
/// The most reference samples all paths together may need.
pub const MAX_TOTAL_PATH_SAMPLES: f64 = 262_144.0;
/// The most ground layers a terrain may declare.
pub const MAX_LAYERS: usize = 8;
/// The largest magnitude of a height, depth, level, water level or clamp bound, in metres.
pub const MAX_HEIGHT_METRES: f32 = 10_000.0;
/// The largest noise wavelength, stamp radius, pad side or falloff, or mask band value, in metres.
pub const MAX_SPAN_METRES: f32 = 1_000_000.0;
/// The largest `smooth` radius, in grid spacings.
pub const MAX_SMOOTH_CELLS: f32 = 256.0;

fn is_false(value: &bool) -> bool {
    !*value
}

/// A terrain recipe: a height grid built from `heights` steps, painted by `layers`, planted by
/// `scatter`. The grid is centred on the terrain origin, x right, z forward, in metres.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TerrainDocument {
    /// Grid points per side, x then z.
    pub size: [u32; 2],
    /// Metres between neighbouring grid points, [`MIN_SPACING_METRES`]..=[`MAX_SPACING_METRES`].
    pub spacing: f32,
    /// The seed noise steps fall back on when they carry none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<u64>,
    /// Named polylines (rivers, roads) that steps and masks refer to.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<TerrainPath>,
    /// Height steps, applied in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub heights: Vec<HeightStep>,
    /// Ground layers, at most [`MAX_LAYERS`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub layers: Vec<Layer>,
    /// Scatter layers (trees, rocks, grass).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scatter: Vec<ScatterLayer>,
    /// The coarse ring of terrain beyond the walkable edge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub far: Option<FarRing>,
}

impl TerrainDocument {
    /// The walkable extent in metres, x then z: `(size - 1) * spacing`.
    pub fn extent(&self) -> [f32; 2] {
        [
            (self.size[0].saturating_sub(1)) as f32 * self.spacing,
            (self.size[1].saturating_sub(1)) as f32 * self.spacing,
        ]
    }

    /// The path named `name`.
    pub fn path(&self, name: &str) -> Option<&TerrainPath> {
        self.paths.iter().find(|p| p.name == name)
    }
}

/// A named polyline on the ground plane.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TerrainPath {
    /// The name steps and masks refer to.
    pub name: String,
    /// Polyline points `[x, z]` in metres, at least two, each at most
    /// [`MAX_PATH_OVERHANG_METRES`] outside the terrain. At most [`MAX_PATH_POINTS`]
    /// ([`MAX_TOTAL_PATH_POINTS`] over all paths), and a length of at most [`MAX_PATH_SAMPLES`]
    /// grid spacings ([`MAX_TOTAL_PATH_SAMPLES`] over all paths).
    pub points: Vec<[f32; 2]>,
    /// The full width of the core, in metres. With both banks, at most
    /// [`MAX_PATH_BREADTH_METRES`].
    pub width: f32,
    /// The falloff on each side of the core, in metres (default 0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bank: Option<f32>,
    /// The cross-section shape (default `round`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<PathProfile>,
    /// The water level in metres: one value, or one per point so the surface drops with the river.
    /// Within ±[`MAX_HEIGHT_METRES`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub water: Option<Vec<f32>>,
}

impl TerrainPath {
    /// The bank width in metres.
    pub fn bank(&self) -> f32 {
        self.bank.unwrap_or(0.0)
    }

    /// The cross-section shape.
    pub fn profile(&self) -> PathProfile {
        self.profile.unwrap_or(PathProfile::Round)
    }
}

/// The cross-section of a path's cut or raise.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PathProfile {
    /// A flat bed with sloped banks.
    Flat,
    /// A rounded bed.
    Round,
    /// A V-shaped bed.
    V,
}

/// One height step. Generators (`noise`, `stamp`) add; `pad` sets a level; `path` cuts or raises
/// along a path, against the water level when the path has one; `smooth`, `clamp` and `relax`
/// filter. A step's `mask` scales its effect from 0 to 1.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum HeightStep {
    /// Adds fractal noise.
    Noise(NoiseStep),
    /// Adds a heightmap image.
    Image(ImageStep),
    /// Adds a round bump or dip.
    Stamp(StampStep),
    /// Sets a flat rectangle to a level.
    Pad(PadStep),
    /// Cuts or raises along a path.
    Path(PathStep),
    /// Blurs the height.
    Smooth(SmoothStep),
    /// Limits the height to a range.
    Clamp(ClampStep),
    /// Erodes slopes steeper than a limit.
    Relax(RelaxStep),
}

impl HeightStep {
    /// The step's mask, when it has one.
    pub fn mask(&self) -> Option<&Mask> {
        match self {
            Self::Noise(s) => s.mask.as_ref(),
            Self::Image(s) => s.mask.as_ref(),
            Self::Stamp(s) => s.mask.as_ref(),
            Self::Pad(s) => s.mask.as_ref(),
            Self::Path(s) => s.mask.as_ref(),
            Self::Smooth(s) => s.mask.as_ref(),
            Self::Clamp(s) => s.mask.as_ref(),
            Self::Relax(s) => s.mask.as_ref(),
        }
    }

    /// The step's `op` name.
    pub fn op(&self) -> &'static str {
        match self {
            Self::Noise(_) => "noise",
            Self::Image(_) => "image",
            Self::Stamp(_) => "stamp",
            Self::Pad(_) => "pad",
            Self::Path(_) => "path",
            Self::Smooth(_) => "smooth",
            Self::Clamp(_) => "clamp",
            Self::Relax(_) => "relax",
        }
    }
}

/// The two noise flavours.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NoiseKind {
    /// Rolling value noise.
    Smooth,
    /// Sharp ridges.
    Ridged,
}

/// Fractal noise added to the height.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NoiseStep {
    /// The flavour.
    #[serde(rename = "type")]
    pub kind: NoiseKind,
    /// The wavelength of the first octave, in metres, at most [`MAX_SPAN_METRES`].
    pub scale: f32,
    /// The amplitude in metres, within ±[`MAX_HEIGHT_METRES`].
    pub height: f32,
    /// Octave count, 1..=16 (default 4).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub octaves: Option<u32>,
    /// Frequency multiplier per octave, 1..=4 (default 2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lacunarity: Option<f32>,
    /// Amplitude multiplier per octave, in (0, 1] (default 0.5).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gain: Option<f32>,
    /// The seed; the document's seed when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<u64>,
    /// Scales the step's effect.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mask: Option<Mask>,
}

impl NoiseStep {
    /// Octave count.
    pub fn octaves(&self) -> u32 {
        self.octaves.unwrap_or(4)
    }
    /// Frequency multiplier per octave.
    pub fn lacunarity(&self) -> f32 {
        self.lacunarity.unwrap_or(2.0)
    }
    /// Amplitude multiplier per octave.
    pub fn gain(&self) -> f32 {
        self.gain.unwrap_or(0.5)
    }
}

/// A 16-bit grayscale heightmap stretched over the terrain, added to the height.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ImageStep {
    /// The PNG, relative to the content root.
    pub file: String,
    /// The height in metres of a black pixel, within ±[`MAX_HEIGHT_METRES`].
    pub low: f32,
    /// The height in metres of a white pixel, within ±[`MAX_HEIGHT_METRES`].
    pub high: f32,
    /// Scales the step's effect.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mask: Option<Mask>,
}

/// A round bump (positive `height`) or dip (negative).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StampStep {
    /// The centre `[x, z]` in metres.
    pub at: [f32; 2],
    /// The radius in metres, at most [`MAX_SPAN_METRES`].
    pub radius: f32,
    /// The peak height in metres; negative digs. Within ±[`MAX_HEIGHT_METRES`].
    pub height: f32,
    /// Scales the step's effect.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mask: Option<Mask>,
}

/// A flat rectangle set to a level.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PadStep {
    /// The centre `[x, z]` in metres.
    pub at: [f32; 2],
    /// The full extent `[x, z]` in metres, each at most [`MAX_SPAN_METRES`].
    pub size: [f32; 2],
    /// The rotation about the vertical axis, in degrees (default 0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub yaw: Option<f32>,
    /// The height in metres the pad is set to, within ±[`MAX_HEIGHT_METRES`].
    pub level: f32,
    /// The blend distance outside the pad, in metres (default 0), at most [`MAX_SPAN_METRES`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub falloff: Option<f32>,
    /// Scales the step's effect.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mask: Option<Mask>,
}

impl PadStep {
    /// The rotation in degrees.
    pub fn yaw(&self) -> f32 {
        self.yaw.unwrap_or(0.0)
    }
    /// The blend distance in metres.
    pub fn falloff(&self) -> f32 {
        self.falloff.unwrap_or(0.0)
    }
}

/// Whether a path step digs or builds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PathMode {
    /// Digs a channel.
    Cut,
    /// Builds an embankment.
    Raise,
}

/// Cuts or raises the ground along a named path.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PathStep {
    /// The path's name.
    pub path: String,
    /// Dig or build.
    pub mode: PathMode,
    /// The depth in metres: below the water level when the path has one, else below the ground.
    /// At most [`MAX_HEIGHT_METRES`].
    pub depth: f32,
    /// Scales the step's effect.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mask: Option<Mask>,
}

/// Blurs the height.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SmoothStep {
    /// The blur radius in metres, at most [`MAX_SMOOTH_CELLS`] grid spacings.
    pub radius: f32,
    /// Scales the step's effect.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mask: Option<Mask>,
}

/// Limits the height to a range.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClampStep {
    /// The lowest height in metres, within ±[`MAX_HEIGHT_METRES`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f32>,
    /// The highest height in metres, within ±[`MAX_HEIGHT_METRES`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f32>,
    /// Scales the step's effect.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mask: Option<Mask>,
}

/// Erodes slopes steeper than a limit.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RelaxStep {
    /// The steepest slope to keep, in degrees, inside (0, 90).
    pub max_slope: f32,
    /// How many passes, 1..=64 (default 1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passes: Option<u32>,
    /// Scales the step's effect.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mask: Option<Mask>,
}

impl RelaxStep {
    /// The pass count.
    pub fn passes(&self) -> u32 {
        self.passes.unwrap_or(1)
    }
}

/// A 0..1 weight over the terrain. The terms multiply. The same type is a step `mask`, a layer
/// `rule` and a scatter `rule`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Mask {
    /// A band over the height in metres.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<Band>,
    /// A band over the slope in degrees.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slope: Option<Band>,
    /// A band over the distance from a path's edge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBand>,
    /// A noise threshold.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub noise: Option<NoiseBand>,
    /// A layer's weight; scatter rules only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer: Option<LayerBand>,
    /// A grayscale PNG read as a weight, relative to the content root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    /// Replaces the weight with one minus itself.
    #[serde(default, skip_serializing_if = "is_false")]
    pub invert: bool,
}

impl Mask {
    /// Whether any term is set.
    pub fn has_term(&self) -> bool {
        self.height.is_some()
            || self.slope.is_some()
            || self.path.is_some()
            || self.noise.is_some()
            || self.layer.is_some()
            || self.image.is_some()
    }
}

/// Weight 1 between `min` and `max`, fading to 0 over `fade` outside them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Band {
    /// The lower bound (metres within ±[`MAX_SPAN_METRES`], or degrees).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f32>,
    /// The upper bound.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f32>,
    /// The fade distance outside the bounds (default 0, a hard edge), at most [`MAX_SPAN_METRES`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fade: Option<f32>,
}

/// A [`Band`] over the distance, in metres, from a path's edge.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PathBand {
    /// The path's name.
    pub path: String,
    /// The nearest distance, within ±[`MAX_SPAN_METRES`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f32>,
    /// The farthest distance, within ±[`MAX_SPAN_METRES`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f32>,
    /// The fade distance outside the bounds, at most [`MAX_SPAN_METRES`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fade: Option<f32>,
}

/// Weight 1 where a noise field exceeds `threshold`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NoiseBand {
    /// The wavelength in metres, at most [`MAX_SPAN_METRES`].
    pub scale: f32,
    /// The noise value (0..1) above which the weight is 1.
    pub threshold: f32,
    /// The fade below the threshold.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fade: Option<f32>,
    /// The seed; the document's seed when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<u64>,
}

/// Reads a layer's weight: 1 where it is at least `min`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LayerBand {
    /// The layer's name.
    pub layer: String,
    /// The least weight (0..1) that counts.
    pub min: f32,
}

/// How a layer's texture is projected.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Projection {
    /// Straight down.
    Top,
    /// Along all three axes, blended by the normal.
    Triplanar,
}

/// A ground layer: where its rule (or painted weight) is high, it shows.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Layer {
    /// The layer's name.
    pub name: String,
    /// The surface the layer paints.
    pub material: LayerMaterial,
    /// Where the layer shows; everywhere when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule: Option<Mask>,
    /// A painted weight PNG, relative to the content root; overrides `rule`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weight: Option<String>,
    /// The projection (default `top`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projection: Option<Projection>,
    /// Texture repeats per metre (default 1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tiling: Option<f32>,
    /// The physics surface tag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surface: Option<String>,
}

impl Layer {
    /// The projection.
    pub fn projection(&self) -> Projection {
        self.projection.unwrap_or(Projection::Top)
    }
}

/// A layer's surface, with the mesh material's field names. Ground layers tile by
/// [`Layer::tiling`], so there is no `wrap` and no emissive.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LayerMaterial {
    /// Linear RGBA multiplier (default white).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<[f32; 4]>,
    /// Roughness, 0..=1 (default 1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub roughness: Option<f32>,
    /// Metallic, 0..=1 (default 0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metallic: Option<f32>,
    /// Porosity, 0..=1 (default 0.5).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub porosity: Option<f32>,
    /// The base colour map.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_color_texture: Option<LayerTexture>,
    /// The metallic-roughness map.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metallic_roughness_texture: Option<LayerTexture>,
    /// The normal map; `scale` applies here only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normal_texture: Option<LayerTexture>,
    /// The occlusion map; `strength` applies here only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub occlusion_texture: Option<LayerTexture>,
}

impl LayerMaterial {
    /// Linear RGBA multiplier.
    pub fn color(&self) -> [f32; 4] {
        self.color.unwrap_or([1.0; 4])
    }
    /// Roughness.
    pub fn roughness(&self) -> f32 {
        self.roughness.unwrap_or(1.0)
    }
    /// Metallic.
    pub fn metallic(&self) -> f32 {
        self.metallic.unwrap_or(0.0)
    }
    /// Porosity.
    pub fn porosity(&self) -> f32 {
        self.porosity.unwrap_or(0.5)
    }
    /// The textures with their field names, in declaration order.
    pub fn textures(&self) -> [(&'static str, Option<&LayerTexture>); 4] {
        [
            ("base_color_texture", self.base_color_texture.as_ref()),
            (
                "metallic_roughness_texture",
                self.metallic_roughness_texture.as_ref(),
            ),
            ("normal_texture", self.normal_texture.as_ref()),
            ("occlusion_texture", self.occlusion_texture.as_ref()),
        ]
    }
}

/// A texture reference of a layer material.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LayerTexture {
    /// The image, relative to the recipe's directory.
    pub path: String,
    /// Normal-map intensity (default 1); `normal_texture` only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<f32>,
    /// Occlusion strength, 0..=1 (default 1); `occlusion_texture` only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strength: Option<f32>,
}

/// Instances planted over the terrain.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScatterLayer {
    /// The layer's name.
    pub name: String,
    /// Instances per square metre.
    pub density: f32,
    /// The seed; the document's seed when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<u64>,
    /// Where to plant; everywhere when absent. May read layers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule: Option<Mask>,
    /// What to plant, picked by weight.
    pub kinds: Vec<ScatterKind>,
}

/// One thing a scatter layer plants.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScatterKind {
    /// The mesh file, relative to the content root.
    pub mesh: String,
    /// The pick weight (default 1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weight: Option<f32>,
    /// The random uniform scale range `[min, max]` (default 1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<[f32; 2]>,
    /// How far the instance follows the slope, 0..=1 (default 0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tilt: Option<f32>,
    /// A collider for the instance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collider: Option<ScatterCollider>,
    /// The draw distance in metres.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<f32>,
    /// Whether the instance casts shadows.
    #[serde(default, skip_serializing_if = "is_false")]
    pub cast_shadows: bool,
}

impl ScatterKind {
    /// The pick weight.
    pub fn weight(&self) -> f32 {
        self.weight.unwrap_or(1.0)
    }
    /// The scale range.
    pub fn scale(&self) -> [f32; 2] {
        self.scale.unwrap_or([1.0, 1.0])
    }
    /// The slope-following amount.
    pub fn tilt(&self) -> f32 {
        self.tilt.unwrap_or(0.0)
    }
}

/// A collider shape for a scattered instance.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "shape", rename_all = "snake_case", deny_unknown_fields)]
pub enum ScatterCollider {
    /// A vertical capsule.
    Capsule {
        /// The radius in metres.
        radius: f32,
        /// The total height in metres.
        height: f32,
    },
    /// An axis-aligned box.
    Box {
        /// The full size `[x, y, z]` in metres.
        size: [f32; 3],
    },
}

/// The coarse ring of terrain beyond the walkable edge.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FarRing {
    /// The ring's width beyond the walkable edge, in metres.
    pub width: f32,
    /// The grid spacing of the ring, in metres; at least the terrain's.
    pub spacing: f32,
}
