//! The loaded terrain as the renderer draws it.
//!
//! [`build`] converts the sim's [`LoadedTerrain`] into a [`TerrainDraw`] at the origin; the extract
//! moves it to the entity. The `AssetCache` memoizes the result under the bake key, so the
//! conversion runs once per bake and never per frame. It is a memo, not a load path: the heights are
//! the `Arc` physics holds, and nothing reads them back from it.
//!
//! A terrain the renderer refuses outright fails the extract. A refused layer set or far ring
//! degrades instead: the ground draws in one default layer, or without its ring, and the refusal is
//! kept on the [`TerrainAsset`] for every extract to report, latched per bake and pointer
//! ([`refusal_key`]). While physics' `L1780` rejection of the terrain stands, no ground is drawn.
//! A terrain the sim still has not loaded a tick later is `L1851`.
//!
//! The mapping from a layer material to a ground layer is [`layer_params`], and to its maps
//! [`layer_maps`] (decision 7, provisional: change them here).
//!
//! # Layer maps
//!
//! A layer's textures are named relative to the recipe's directory and read from there, as the bake
//! reads its files. The albedo is `base_color_texture` (sRGB); the surface is one linear map packed
//! from the normal, metallic-roughness and occlusion textures
//! ([`pack_surface`](ludion_assets::terrain_surface::pack_surface)).
//!
//! Under `textures: cooked` both are read under the keys `ludion sync` writes: only for a recipe and
//! maps under one `[cook] roots` directory, uncapped, the albedo by its PNG's hash and the surface by
//! [`surface_hash`] of its PNGs' hashes. One array holds one encoding, so any map of an array that
//! is not read cooked sends the whole array to its PNGs; the cooked copies sync should have written
//! are one `L1271`, and a store change re-tests those fallbacks
//! (`AssetCache::retry_cook_misses`). A missing or undecodable file, and a map set the renderer
//! refuses (`L1850`), are refusals: the ground draws its flat layers.

use std::path::Path;
use std::sync::Arc;

use ludion_assets::cooked::ColorSpace;
use ludion_assets::terrain_surface::{pack_surface, surface_hash};
use ludion_assets::{AssetBytes, AssetRoot, Image, content_hash};
use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::math::glam::Vec3;
use ludion_renderer::{
    MapImage, TerrainDraw, TerrainDrawError, TerrainFar, TerrainLayer, TerrainLayerMaps,
    TerrainProjection, TextureImage,
};
use ludion_terrain::{HeightGrid, Layer, LayerMaterial, LayerTexture, Projection};

use crate::asset_cache::SourceFiles;
use crate::cooked_maps::{CookLookup, CookMiss, CookRole, not_cooked_warning};
use crate::terrain::LoadedTerrain;

/// The ground of a document without layers.
const DEFAULT_COLOR: [f32; 3] = [0.5; 3];
const DEFAULT_ROUGHNESS: f32 = 1.0;

/// One bake, converted.
pub(crate) struct TerrainAsset {
    /// The draw, centred on the world's origin.
    pub(crate) draw: TerrainDraw,
    /// What the renderer refused and the draw went without.
    pub(crate) refusals: Vec<Diagnostic>,
    /// The store reads the draw fell back from, re-tested by `retry_cook_misses`.
    pub(crate) cook_misses: HeldMisses,
}

/// Converts `loaded`, the document named `source`, reading its layer maps (cooked through `cook`).
/// Also returns the map files it read, keyed relative to the content root, with their hashes.
pub(crate) fn build(
    loaded: &LoadedTerrain,
    source: &str,
    cook: Option<&CookLookup>,
) -> Result<(TerrainAsset, SourceFiles), Diagnostic> {
    let grid = &loaded.grid;
    let mut draw = TerrainDraw::new(
        grid.size(),
        grid.spacing(),
        Vec3::ZERO,
        grid.shared_heights(),
        normals(grid),
        DEFAULT_COLOR,
        DEFAULT_ROUGHNESS,
        loaded.key,
    )
    .map_err(|error| refusal(source, &error))?;
    let mut refusals = Vec::new();

    let layers: Vec<TerrainLayer> = loaded
        .document
        .layers
        .iter()
        .map(|layer| layer_params(&layer.material))
        .collect();
    let mut layered = false;
    if !layers.is_empty() {
        let weights = Arc::from(loaded.weights.points());
        match draw
            .clone()
            .with_layers(layers, weights, salted(loaded.key, "weights"))
        {
            Ok(next) => {
                draw = next;
                layered = true;
            }
            Err(error) => refusals.push(refusal(source, &error)),
        }
    }

    let mut files = SourceFiles::new();
    let mut cook_misses = HeldMisses::new();
    let mapped = loaded
        .document
        .layers
        .iter()
        .any(|layer| layer.material.textures().iter().any(|(_, t)| t.is_some()));
    if layered && mapped {
        match layer_map_images(loaded, source, cook, &mut files, &mut cook_misses) {
            Ok((images, misses)) => {
                if !misses.is_empty() {
                    let target = cook.and_then(CookLookup::target);
                    refusals.push(not_cooked_warning(target, &misses));
                }
                let maps = loaded
                    .document
                    .layers
                    .iter()
                    .zip(images)
                    .map(|(layer, (albedo, surface))| layer_maps(layer, albedo, surface))
                    .collect();
                match draw.clone().with_layer_maps(maps) {
                    Ok(next) => draw = next,
                    Err(error) => refusals.push(refusal(source, &error)),
                }
            }
            Err(faults) => refusals.extend(faults),
        }
    }

    if let Some(far) = &loaded.far {
        let heights = far.heights();
        let ring = TerrainFar::new(
            heights.size(),
            heights.spacing(),
            heights.shared_heights(),
            normals(heights),
            salted(loaded.key, "far"),
        )
        .and_then(|ring| {
            // Far weights name the document's layers, which a draw without them cannot hold.
            if layered {
                let weights = Arc::from(far.weights().points());
                ring.with_weights(weights, salted(loaded.key, "far-weights"))
            } else {
                Ok(ring)
            }
        })
        .and_then(|ring| draw.clone().with_far(ring));
        match ring {
            Ok(next) => draw = next,
            Err(error) => refusals.push(refusal(source, &error)),
        }
    }

    let asset = TerrainAsset {
        draw,
        refusals,
        cook_misses,
    };
    Ok((asset, files))
}

/// The ground layer a layer material draws as; the colour's alpha is ignored.
pub(crate) fn layer_params(material: &LayerMaterial) -> TerrainLayer {
    let [r, g, b, _] = material.color();
    TerrainLayer {
        base_color: [r, g, b],
        roughness: material.roughness(),
        metallic: material.metallic(),
        porosity: material.porosity(),
    }
}

/// How a layer's maps are sampled.
pub(crate) fn layer_maps(
    layer: &Layer,
    albedo: Option<MapImage>,
    surface: Option<MapImage>,
) -> TerrainLayerMaps {
    let material = &layer.material;
    TerrainLayerMaps {
        albedo,
        surface,
        tiling: layer.tiling.unwrap_or(1.0),
        projection: match layer.projection() {
            Projection::Top => TerrainProjection::Top,
            Projection::Triplanar => TerrainProjection::Triplanar,
        },
        normal_scale: material
            .normal_texture
            .as_ref()
            .and_then(|texture| texture.scale)
            .unwrap_or(1.0),
        occlusion_strength: material
            .occlusion_texture
            .as_ref()
            .and_then(|texture| texture.strength)
            .unwrap_or(1.0),
    }
}

/// One layer texture's PNG, read and not yet decoded.
struct Png<'a> {
    /// The path as the recipe spells it.
    reference: &'a str,
    /// The path relative to the content root.
    rel: String,
    bytes: AssetBytes,
}

/// A layer's PNGs: the albedo's, then the surface's normal, metallic-roughness and occlusion.
struct LayerPngs<'a> {
    albedo: Option<Png<'a>>,
    surface: [Option<Png<'a>>; 3],
}

/// Each layer's `(albedo, surface)`.
type LayerImages = Vec<(Option<MapImage>, Option<MapImage>)>;

/// Cooked copies sync should have written and the load did not use, each with its label.
type CookMisses = Vec<(String, CookMiss)>;

/// The same copies as what `CookLookup::read` was asked: source hash, role and why it missed.
pub(crate) type HeldMisses = Vec<(u64, CookRole, CookMiss)>;

/// Reads `texture`'s PNG from the recipe's directory `dir`, appending it to `files`.
fn read_png<'a>(
    dir: &Path,
    source: &str,
    texture: &'a LayerTexture,
    files: &mut SourceFiles,
) -> Result<Png<'a>, Diagnostic> {
    let reference = texture.path.as_str();
    let bytes = ludion_assets::load_bytes(AssetRoot::content(dir), reference)?;
    let rel = map_rel(source, reference);
    files.push((rel.clone(), bytes.hash));
    Ok(Png {
        reference,
        rel,
        bytes,
    })
}

/// Loads every layer's maps, appending each file read to `files` and each store miss to `held`.
fn layer_map_images(
    loaded: &LoadedTerrain,
    source: &str,
    cook: Option<&CookLookup>,
    files: &mut SourceFiles,
    held: &mut HeldMisses,
) -> Result<(LayerImages, CookMisses), Vec<Diagnostic>> {
    let dir = loaded.path.parent().unwrap_or_else(|| Path::new(""));
    let mut faults = Vec::new();
    let mut layers = Vec::new();
    for (index, layer) in loaded.document.layers.iter().enumerate() {
        let [base, mr, normal, occlusion] = layer.material.textures().map(|(field, texture)| {
            match read_png(dir, source, texture?, files) {
                Ok(png) => Some(png),
                Err(fault) => {
                    faults.push(map_fault(source, index, field, fault));
                    None
                }
            }
        });
        layers.push(LayerPngs {
            albedo: base,
            surface: [normal, mr, occlusion],
        });
    }
    if !faults.is_empty() {
        return Err(faults);
    }

    let mut misses = Vec::new();
    let cooked_albedo = cook.and_then(|cook| {
        let wanted = layers.iter().enumerate().map(|(index, layer)| {
            layer.albedo.as_ref().map(|png| {
                let covered = cook.covers_terrain_map(source, png.reference);
                let label = format!("{source}#/layers/{index}/material/base_color_texture");
                covered.then_some((png.bytes.hash, label))
            })
        });
        cooked_array(cook, ColorSpace::Srgb, wanted, &mut misses, held)
    });
    let cooked_surface = cook.and_then(|cook| {
        let wanted = layers.iter().enumerate().map(|(index, layer)| {
            let present = || layer.surface.iter().flatten();
            present().next().map(|_| {
                let covered = present().all(|png| cook.covers_terrain_map(source, png.reference));
                let [normal, mr, occlusion] = layer
                    .surface
                    .each_ref()
                    .map(|png| Some(png.as_ref()?.bytes.hash));
                let label = format!("{source}#/layers/{index}/material (surface)");
                covered.then(|| (surface_hash(normal, mr, occlusion), label))
            })
        });
        cooked_array(cook, ColorSpace::Linear, wanted, &mut misses, held)
    });

    let albedo = cooked_albedo.unwrap_or_else(|| {
        layers
            .iter()
            .enumerate()
            .map(|(index, layer)| {
                let png = layer.albedo.as_ref()?;
                decode(png)
                    .map(source_map)
                    .map_err(|fault| {
                        faults.push(map_fault(source, index, "base_color_texture", fault));
                    })
                    .ok()
            })
            .collect()
    });
    let surface = cooked_surface.unwrap_or_else(|| {
        layers
            .iter()
            .enumerate()
            .map(|(index, layer)| {
                source_surface(source, index, &layer.surface)
                    .map_err(|fault| faults.push(fault))
                    .ok()
                    .flatten()
            })
            .collect()
    });
    if !faults.is_empty() {
        return Err(faults);
    }
    Ok((albedo.into_iter().zip(surface).collect(), misses))
}

/// One array from the cooked store, or `None` when any present map is not read from it. `wanted`
/// holds, per layer, `None` for no map, `Some(None)` for a map sync does not cook, else the map's
/// source hash and label.
fn cooked_array(
    cook: &CookLookup,
    space: ColorSpace,
    wanted: impl Iterator<Item = Option<Option<(u64, String)>>>,
    misses: &mut CookMisses,
    held: &mut HeldMisses,
) -> Option<Vec<Option<MapImage>>> {
    let role = CookRole {
        space,
        alpha_cutoff: None,
    };
    let mut whole = true;
    let images: Vec<Option<MapImage>> = wanted
        .map(|map| {
            let Some((hash, label)) = map? else {
                whole = false;
                return None;
            };
            match cook.read(hash, role, None) {
                Ok(cooked) => Some(MapImage::Cooked(cooked)),
                Err(miss) => {
                    whole = false;
                    held.push((hash, role, miss.clone()));
                    misses.push((label, miss));
                    None
                }
            }
        })
        .collect();
    whole.then_some(images)
}

fn decode(png: &Png) -> Result<Image, Diagnostic> {
    let (width, height, rgba) = ludion_assets::decode_png(&png.bytes.bytes, &png.rel)?;
    Ok(Image {
        width,
        height,
        rgba,
        hash: png.bytes.hash,
    })
}

/// Layer `index`'s surface packed from its PNGs, `None` when it has none.
fn source_surface(
    source: &str,
    index: usize,
    pngs: &[Option<Png>; 3],
) -> Result<Option<MapImage>, Diagnostic> {
    let fields = [
        "normal_texture",
        "metallic_roughness_texture",
        "occlusion_texture",
    ];
    let mut images = [None, None, None];
    for ((image, png), field) in images.iter_mut().zip(pngs).zip(fields) {
        if let Some(png) = png {
            *image = Some(decode(png).map_err(|fault| map_fault(source, index, field, fault))?);
        }
    }
    let [normal, mr, occlusion] = images.each_ref().map(Option::as_ref);
    let packed = pack_surface(normal, mr, occlusion).map_err(|mut fault| {
        fault.message = format!("terrain `{source}`: {}", fault.message);
        fault.with_path(format!("/layers/{index}/material"))
    })?;
    Ok(packed.map(source_map))
}

fn source_map(image: Image) -> MapImage {
    let mean = ludion_assets::srgb_mean(&image.rgba);
    MapImage::Source(Arc::new(TextureImage {
        width: image.width,
        height: image.height,
        rgba: image.rgba,
        hash: image.hash,
        filter_linear: true,
        premultiplied_on_load: false,
        mean,
    }))
}

/// The content-root-relative spelling of `reference`, which the recipe at `source` names relative to
/// its own directory.
fn map_rel(source: &str, reference: &str) -> String {
    let source = ludion_core::paths::normalize(source);
    match source.rsplit_once('/') {
        Some((dir, _)) => ludion_core::paths::normalize(&format!("{dir}/{reference}")),
        None => ludion_core::paths::normalize(reference),
    }
}

fn map_fault(source: &str, index: usize, field: &str, mut fault: Diagnostic) -> Diagnostic {
    fault.message = format!("terrain `{source}`: {}", fault.message);
    fault.with_path(format!("/layers/{index}/material/{field}"))
}

/// A refusal as a diagnostic. Its path points into the terrain document; a refusal no one field
/// explains has none, and the caller points it at the scene's reference.
pub(crate) fn refusal(source: &str, error: &TerrainDrawError) -> Diagnostic {
    let diagnostic = Diagnostic::new(
        error.code().unwrap_or(code::TERRAIN_UNAVAILABLE),
        format!("terrain `{source}`: {error}"),
    )
    .with_help("change the terrain document to what the renderer accepts");
    let pointer = match *error {
        TerrainDrawError::Layer { index } | TerrainDrawError::LayerMaps { index } => {
            format!("/layers/{index}/material")
        }
        TerrainDrawError::LayerMapSize { layer, .. }
        | TerrainDrawError::LayerMapTooLarge { layer, .. }
        | TerrainDrawError::LayerMapEncoding { layer, .. } => format!("/layers/{layer}/material"),
        TerrainDrawError::Layers(_) => "/layers".to_string(),
        TerrainDrawError::Far(_) => "/far".to_string(),
        TerrainDrawError::Size(_) => "/size".to_string(),
        TerrainDrawError::Spacing(_) => "/spacing".to_string(),
        _ => return diagnostic,
    };
    diagnostic.with_path(pointer)
}

/// The latch key of refusal `index` of the bake `bake`: one report per fault, and a rebuilt draw
/// reports again.
pub(crate) fn refusal_key(offender: &str, bake: u64, index: usize, d: &Diagnostic) -> String {
    let pointer = d.path.as_deref().unwrap_or("");
    format!("{offender}/terrain/{bake:016x}/{index}{pointer}")
}

fn normals(grid: &HeightGrid) -> Arc<[[f32; 3]]> {
    let [size_x, size_z] = grid.size();
    (0..size_z)
        .flat_map(|iz| (0..size_x).map(move |ix| grid.normal(ix, iz)))
        .collect()
}

/// An identity of one part of the bake `key`.
fn salted(key: u64, salt: &str) -> u64 {
    let mut bytes = key.to_le_bytes().to_vec();
    bytes.extend(salt.as_bytes());
    content_hash(&bytes)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::Engine;

    const SOURCE: &str = "ground.terrain.yaml";
    const DOCUMENT: &str = "format: 1
kind: terrain
size:
  - 33
  - 33
spacing: 2.0
seed: 11
heights:
  - op: noise
    type: smooth
    scale: 30.0
    height: 1.5
layers:
  - name: grass
    material: {}
far:
  width: 64.0
  spacing: 8.0
";
    const SCENE: &str = "format: 1
physics:
  space: free
entities:
  - name: ground
    components:
      Transform: {}
      Terrain:
        source: ground.terrain.yaml
";

    fn scratch_with(name: &str, document: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ludion-draw-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(SOURCE), document).unwrap();
        dir
    }

    #[test]
    fn the_draw_shares_the_physics_heights() {
        let dir = scratch_with("shares", DOCUMENT);
        let mut engine = Engine::builder().project_root(dir).build().expect("boots");
        engine
            .load_scene_document(SCENE.to_string(), "")
            .expect("loads");
        let loaded = crate::terrain::loaded(engine.world(), SOURCE)
            .expect("loaded")
            .expect("bakes");

        let (asset, _) = build(&loaded, SOURCE, None).expect("draws");
        assert!(asset.refusals.is_empty(), "{:?}", asset.refusals);
        assert_eq!(
            asset.draw.heights().as_ptr(),
            loaded.grid.heights().as_ptr()
        );
        assert_eq!(asset.draw.content_hash(), loaded.key);
        assert_eq!(asset.draw.weights(), Some(loaded.weights.points()));
        let far = asset.draw.far().expect("a ring");
        let baked = loaded.far.as_ref().expect("a ring");
        assert_eq!(far.heights().as_ptr(), baked.heights().heights().as_ptr());
        assert_eq!(far.weights(), Some(baked.weights().points()));
    }

    /// The report's pointer, which only the crate can read back.
    #[test]
    fn an_unloaded_terrain_points_at_the_scene_reference() {
        let dir = scratch_with("unloaded", DOCUMENT);
        let mut engine = Engine::builder().project_root(dir).build().expect("boots");
        let scene = SCENE.replace("physics:\n  space: free\n", "");
        engine.load_inline_scene(&scene).expect("loads");
        let ground = engine.world().entities().next().unwrap();
        let terrain = engine
            .world_mut()
            .get_mut::<ludion_physics::Terrain>(ground)
            .unwrap();
        terrain.expect("a terrain").source = "other.terrain.yaml".to_string();
        engine.extract_present_scene().expect("the frame draws");
        engine.advance_live();
        engine.extract_present_scene().expect("the frame draws");
        let reports = engine
            .world_mut()
            .resource_mut::<crate::Diagnostics>()
            .unwrap()
            .take();
        let report = reports
            .iter()
            .find(|d| d.code == code::TERRAIN_NOT_LOADED)
            .expect("reported");
        assert_eq!(
            report.path.as_deref(),
            Some("/entities/0/components/Terrain/source")
        );
    }

    #[test]
    fn layer_params_takes_the_materials_values_and_defaults() {
        let material = |text: &str| serde_json::from_str::<LayerMaterial>(text).expect("parses");
        let plain = layer_params(&material("{}"));
        assert_eq!(plain.base_color, [1.0; 3]);
        assert_eq!(
            [plain.roughness, plain.metallic, plain.porosity],
            [1.0, 0.0, 0.5]
        );
        let set = layer_params(&material(
            r#"{"color": [0.1, 0.2, 0.3, 0.4], "roughness": 0.6, "metallic": 0.7, "porosity": 0.8}"#,
        ));
        assert_eq!(set.base_color, [0.1, 0.2, 0.3]);
        assert_eq!([set.roughness, set.metallic, set.porosity], [0.6, 0.7, 0.8]);
    }

    #[test]
    fn a_refusal_points_at_the_field_it_explains() {
        let of = |error| refusal(SOURCE, &error);
        let layer = of(TerrainDrawError::Layer { index: 2 });
        assert_eq!(layer.code, code::TERRAIN_UNAVAILABLE);
        assert_eq!(layer.path.as_deref(), Some("/layers/2/material"));
        assert!(layer.message.starts_with("terrain `ground.terrain.yaml`: "));
        let map = of(TerrainDrawError::LayerMapEncoding {
            layer: 1,
            map: "albedo",
        });
        assert_eq!(map.code, code::TERRAIN_LAYER_MAPS);
        assert_eq!(map.path.as_deref(), Some("/layers/1/material"));
        let far = of(TerrainDrawError::Far("it is smaller"));
        assert_eq!(far.path.as_deref(), Some("/far"));
        assert_eq!(of(TerrainDrawError::Height { index: 0 }).path, None);
    }

    #[test]
    fn a_refusal_key_tells_pointers_and_bakes_apart() {
        let far = refusal(SOURCE, &TerrainDrawError::Far("it is smaller"));
        let size = refusal(SOURCE, &TerrainDrawError::Size([1, 1]));
        assert_eq!(far.code, size.code);
        let key = |bake, d| refusal_key("/ground", bake, 0, d);
        assert_ne!(key(1, &far), key(1, &size));
        assert_ne!(key(1, &far), key(2, &far));
    }

    #[test]
    fn layer_maps_takes_the_layers_values_and_defaults() {
        let layer = |text: &str| serde_json::from_str::<Layer>(text).expect("parses");
        let plain = layer_maps(&layer(r#"{"name": "a", "material": {}}"#), None, None);
        assert_eq!(plain.tiling, 1.0);
        assert_eq!(plain.projection, TerrainProjection::Top);
        assert_eq!([plain.normal_scale, plain.occlusion_strength], [1.0, 1.0]);
        let set = layer_maps(
            &layer(
                r#"{"name": "a", "tiling": 0.25, "projection": "triplanar", "material": {
                    "normal_texture": {"path": "n.png", "scale": 2.0},
                    "occlusion_texture": {"path": "o.png", "strength": 0.5}}}"#,
            ),
            None,
            None,
        );
        assert_eq!(set.tiling, 0.25);
        assert_eq!(set.projection, TerrainProjection::Triplanar);
        assert_eq!([set.normal_scale, set.occlusion_strength], [2.0, 0.5]);
    }

    fn png(dir: &std::path::Path, name: &str, side: u32, texel: [u8; 4]) {
        let rgba = texel.repeat((side * side) as usize);
        let bytes = ludion_assets::encode_png(side, side, &rgba).expect("encodes");
        std::fs::write(dir.join(name), bytes).unwrap();
    }

    /// Builds a two-layer terrain from a recipe one directory below the content root.
    fn built(name: &str, materials: [&str; 2]) -> (TerrainAsset, SourceFiles, PathBuf) {
        let dir = std::env::temp_dir().join(format!("ludion-maps-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let recipe = dir.join("ground");
        std::fs::create_dir_all(&recipe).unwrap();
        png(&recipe, "a.png", 4, [200, 10, 10, 255]);
        png(&recipe, "big.png", 8, [10, 200, 10, 255]);
        png(&recipe, "n.png", 4, [90, 100, 255, 255]);
        png(&recipe, "o.png", 4, [60, 0, 0, 255]);
        let text = format!(
            "format: 1\nkind: terrain\nsize:\n  - 9\n  - 9\nspacing: 1.0\nlayers:\n  \
             - name: low\n    material: {}\n  - name: high\n    material: {}\n",
            materials[0], materials[1]
        );
        std::fs::write(recipe.join(SOURCE), text).unwrap();
        let source = format!("ground/{SOURCE}");
        let mut engine = Engine::builder()
            .project_root(dir.clone())
            .build()
            .expect("boots");
        engine
            .load_scene_document(SCENE.replace(SOURCE, &source), "")
            .expect("loads");
        let loaded = crate::terrain::loaded(engine.world(), &source)
            .expect("loaded")
            .expect("bakes");
        let (asset, files) = build(&loaded, &source, None).expect("draws");
        (asset, files, recipe)
    }

    #[test]
    fn a_layer_with_only_a_base_colour_has_no_surface() {
        let (asset, files, _) = built(
            "albedo",
            ["\n      base_color_texture:\n        path: a.png", "{}"],
        );
        assert!(asset.refusals.is_empty(), "{:?}", asset.refusals);
        let maps = asset.draw.layer_maps();
        assert_eq!(maps.len(), 2);
        assert!(maps[0].albedo.is_some() && maps[0].surface.is_none());
        assert!(maps[1].albedo.is_none() && maps[1].surface.is_none());
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].0, "ground/a.png");
    }

    #[test]
    fn a_surface_is_packed_from_the_layers_maps() {
        let (asset, files, recipe) = built(
            "surface",
            [
                "\n      normal_texture:\n        path: n.png\n      occlusion_texture:\n        \
                 path: o.png",
                "{}",
            ],
        );
        assert!(asset.refusals.is_empty(), "{:?}", asset.refusals);
        let load = |name| ludion_assets::load_png(AssetRoot::content(&recipe), name).unwrap();
        let (normal, occlusion) = (load("n.png"), load("o.png"));
        let packed = pack_surface(Some(&normal), None, Some(&occlusion))
            .unwrap()
            .unwrap();
        let Some(MapImage::Source(surface)) = &asset.draw.layer_maps()[0].surface else {
            panic!("a source surface");
        };
        assert_eq!(surface.rgba, packed.rgba);
        assert_eq!(
            surface.hash,
            surface_hash(Some(normal.hash), None, Some(occlusion.hash))
        );
        assert_eq!(files.len(), 2);
    }

    #[test]
    fn albedos_of_two_sizes_draw_flat_and_report_l1850() {
        let (asset, _, _) = built(
            "sizes",
            [
                "\n      base_color_texture:\n        path: a.png",
                "\n      base_color_texture:\n        path: big.png",
            ],
        );
        assert!(asset.draw.layer_maps().is_empty());
        assert!(asset.draw.weights().is_some());
        assert_eq!(asset.refusals.len(), 1, "{:?}", asset.refusals);
        assert_eq!(asset.refusals[0].code, code::TERRAIN_LAYER_MAPS);
        assert_eq!(
            asset.refusals[0].path.as_deref(),
            Some("/layers/1/material")
        );
    }
}
