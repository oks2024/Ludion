//! Implementation of `ludion terrain check`, `stats`, `probe` and `map`.
//!
//! Every verb parses and validates a `kind: terrain` recipe, verifies the files it names and bakes
//! it (through the project's `.ludion/terrain` cache unless `--no-cache`); files resolve relative
//! to the recipe's directory. `check` reports the grid's size, extent, spacing and height range
//! with the bake time, `stats` summarises the ground, `probe` reads one point, and `map` writes
//! top-down PNGs.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use serde_json::{Value, json};

use crate::diagnostic;

/// Wall clock for the report only: nothing on the bake's path reads it.
struct Stopwatch(std::time::Instant);

impl Stopwatch {
    #[allow(clippy::disallowed_methods)]
    fn start() -> Self {
        Self(std::time::Instant::now())
    }

    #[allow(clippy::disallowed_methods)]
    fn elapsed_ms(&self) -> f64 {
        self.0.elapsed().as_secs_f64() * 1000.0
    }
}

fn path_text(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

fn fail(recipe: &Path, diagnostics: &[Diagnostic], json: bool) -> ExitCode {
    fail_in(recipe, recipe, diagnostics, json)
}

/// [`fail`] for diagnostics raised against `source`, a file other than the recipe.
fn fail_in(source: &Path, recipe: &Path, diagnostics: &[Diagnostic], json: bool) -> ExitCode {
    diagnostic::report(source, diagnostics);
    if json {
        let fields = json!({ "recipe": path_text(recipe) });
        println!(
            "{}",
            Value::Object(diagnostic::json_envelope(false, fields, diagnostics))
        );
    }
    ExitCode::FAILURE
}

/// A recipe read, checked and baked.
struct Loaded {
    doc: ludion_terrain::TerrainDocument,
    grid: ludion_terrain::HeightGrid,
    weights: ludion_terrain::LayerWeights,
    /// `hit`, `miss` or `off`.
    cache: &'static str,
    bake_ms: f64,
}

impl Loaded {
    fn water(&self) -> Option<Vec<f32>> {
        ludion_terrain::water_depths(&self.doc, &self.grid)
    }
}

/// Reads, parses, file-checks and bakes `recipe`; the failure is already reported.
fn load(recipe: &Path, json: bool, no_cache: bool) -> Result<Loaded, ExitCode> {
    let source = match ludion_assets::read_typed(recipe) {
        Ok(source) => source,
        Err(error) => {
            let diagnostic = Diagnostic::new(
                code::SCENE_IO,
                format!("could not read `{}`: {error}", recipe.display()),
            )
            .with_help(ludion_assets::link_help(
                &error,
                "check the path (relative to the current directory) and permissions",
            ));
            return Err(fail(recipe, &[diagnostic], json));
        }
    };
    let doc = match ludion_terrain::parse(&source) {
        Ok(doc) => doc,
        Err(diagnostics) => return Err(fail(recipe, &diagnostics, json)),
    };
    let dir = recipe
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let faults = ludion_engine::terrain_file_faults(dir, dir, &doc);
    if !faults.is_empty() {
        return Err(fail(recipe, &faults, json));
    }

    // Folded as `check_files` folds it, so what exists there is what is read here.
    let read = |file: &str| {
        ludion_assets::read(dir, &dir.join(ludion_core::paths::normalize(file)))
            .map_err(|error| error.to_string())
    };
    let store = ludion_engine::terrain_cache_dir(dir);
    let started = Stopwatch::start();
    let baked = if no_cache || !ludion_assets::check_store(&store) {
        ludion_terrain::bake(&doc, &read).and_then(|grid| {
            let weights = ludion_terrain::bake_layers(&doc, &grid, &read)?;
            Ok((grid, weights, "off"))
        })
    } else {
        ludion_terrain::cache::bake_cached(&doc, &read, &store).map(|baked| {
            let cache = if baked.hit { "hit" } else { "miss" };
            (baked.grid, baked.weights, cache)
        })
    };
    let bake_ms = started.elapsed_ms();
    match baked {
        Ok((grid, weights, cache)) => Ok(Loaded {
            doc,
            grid,
            weights,
            cache,
            bake_ms,
        }),
        Err(diagnostics) => Err(fail(recipe, &diagnostics, json)),
    }
}

fn print_json(fields: Value) {
    println!(
        "{}",
        Value::Object(diagnostic::json_envelope(true, fields, &[]))
    );
}

/// Runs `ludion terrain check <recipe> [--json] [--no-cache]`.
pub fn run_check(recipe: &Path, json: bool, no_cache: bool) -> ExitCode {
    let loaded = match load(recipe, json, no_cache) {
        Ok(loaded) => loaded,
        Err(code) => return code,
    };
    let Loaded {
        grid,
        cache,
        bake_ms,
        ..
    } = loaded;
    let [width, depth] = grid.size();
    let [extent_x, extent_z] = grid.extent();
    let [low, high] = grid.range();
    if json {
        print_json(json!({
            "recipe": path_text(recipe),
            "size": [width, depth],
            "spacing": grid.spacing(),
            "extent": [extent_x, extent_z],
            "height_range": [low, high],
            "bake_ms": bake_ms,
            "cache": cache,
        }));
    } else {
        println!(
            "OK ({width}x{depth} points, spacing {}, extent {extent_x}x{extent_z} m, heights {low:.2}..{high:.2} m, bake {bake_ms:.1} ms, cache {cache})",
            grid.spacing()
        );
    }
    ExitCode::SUCCESS
}

fn percent(fraction: f32) -> String {
    format!("{:.1}%", fraction * 100.0)
}

fn named_fractions(entries: &[(String, f32)]) -> Vec<Value> {
    entries
        .iter()
        .map(|(name, fraction)| json!({ "name": name, "fraction": fraction }))
        .collect()
}

/// Runs `ludion terrain stats <recipe> [--json] [--no-cache]`.
pub fn run_stats(recipe: &Path, json: bool, no_cache: bool) -> ExitCode {
    let loaded = match load(recipe, json, no_cache) {
        Ok(loaded) => loaded,
        Err(code) => return code,
    };
    let water = loaded.water();
    let Loaded {
        doc,
        grid,
        weights,
        cache,
        ..
    } = &loaded;
    let stats = ludion_terrain::stats(doc, grid, weights, water.as_deref());
    let [width, depth] = grid.size();
    let [extent_x, extent_z] = grid.extent();
    let [low, high] = grid.range();
    let bands = ludion_terrain::SLOPE_BANDS;
    if json {
        let slope_bands: serde_json::Map<String, Value> = bands
            .iter()
            .zip(stats.slope_bands)
            .map(|(&(_, label), fraction)| (label.to_string(), json!(fraction)))
            .collect();
        let layers: Vec<Value> = stats
            .layers
            .iter()
            .map(|(name, mean)| json!({ "name": name, "mean_weight": mean }))
            .collect();
        let water_field = water.as_ref().map(
            |_| json!({ "wet_fraction": stats.wet_fraction, "max_depth": stats.max_water_depth }),
        );
        print_json(json!({
            "recipe": path_text(recipe),
            "size": [width, depth],
            "spacing": grid.spacing(),
            "extent": [extent_x, extent_z],
            "height_range": [low, high],
            "height_mean": stats.height_mean,
            "slope_bands": slope_bands,
            "layers": layers,
            "surfaces": named_fractions(&stats.surfaces),
            "water": water_field,
            "cache": cache,
        }));
        return ExitCode::SUCCESS;
    }
    println!(
        "OK ({width}x{depth} points, spacing {}, extent {extent_x}x{extent_z} m, heights {low:.2}..{high:.2} m, mean {:.2} m, cache {cache})",
        grid.spacing(),
        stats.height_mean
    );
    let slopes: Vec<String> = bands
        .iter()
        .zip(stats.slope_bands)
        .map(|(&(_, label), fraction)| format!("{label} {}", percent(fraction)))
        .collect();
    println!("  slopes (deg): {}", slopes.join(", "));
    let layers: Vec<String> = stats
        .layers
        .iter()
        .map(|(name, mean)| format!("{name} {}", percent(*mean)))
        .collect();
    println!("  layers: {}", or_none(&layers));
    let surfaces: Vec<String> = stats
        .surfaces
        .iter()
        .map(|(name, fraction)| format!("{name} {}", percent(*fraction)))
        .collect();
    println!("  surfaces: {}", or_none(&surfaces));
    if water.is_some() {
        println!(
            "  water: {} wet, deepest {:.2} m",
            percent(stats.wet_fraction),
            stats.max_water_depth
        );
    } else {
        println!("  water: none");
    }
    ExitCode::SUCCESS
}

fn or_none(items: &[String]) -> String {
    if items.is_empty() {
        "none".to_string()
    } else {
        items.join(", ")
    }
}

/// Runs `ludion terrain probe <recipe> <x> <z> [--json] [--no-cache]`.
pub fn run_probe(recipe: &Path, x: f32, z: f32, json: bool, no_cache: bool) -> ExitCode {
    let loaded = match load(recipe, json, no_cache) {
        Ok(loaded) => loaded,
        Err(code) => return code,
    };
    let water = loaded.water();
    let Loaded {
        doc, grid, weights, ..
    } = &loaded;
    let Some(at) = ludion_terrain::sample_point(doc, grid, weights, water.as_deref(), x, z) else {
        let [ex, ez] = grid.extent();
        let diagnostic = Diagnostic::new(
            code::TERRAIN_PROBE_OUTSIDE,
            format!("the point ({x}, {z}) is outside the terrain"),
        )
        .with_help(format!(
            "coordinates are terrain-local: x in [{}, {}], z in [{}, {}], both edges inside",
            -ex / 2.0,
            ex / 2.0,
            -ez / 2.0,
            ez / 2.0
        ));
        return fail(recipe, &[diagnostic], json);
    };
    let surface = at.surface.as_deref().unwrap_or("(none)");
    if json {
        let weights: serde_json::Map<String, Value> = at
            .weights
            .iter()
            .map(|(name, weight)| (name.clone(), json!(weight)))
            .collect();
        print_json(json!({
            "recipe": path_text(recipe),
            "point": [x, z],
            "height": at.height,
            "normal": at.normal,
            "slope_deg": at.slope_deg,
            "weights": weights,
            "surface": at.surface,
            "water_depth": at.water_depth,
        }));
        return ExitCode::SUCCESS;
    }
    let layers: Vec<String> = at
        .weights
        .iter()
        .map(|(name, weight)| format!("{name} {weight}"))
        .collect();
    println!(
        "({x}, {z}): height {:.3} m, slope {:.1} deg, normal [{:.3}, {:.3}, {:.3}], surface {surface}, water {:.3} m, weights /255: {}",
        at.height,
        at.slope_deg,
        at.normal[0],
        at.normal[1],
        at.normal[2],
        at.water_depth,
        or_none(&layers)
    );
    ExitCode::SUCCESS
}

/// A `map` layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum MapLayer {
    /// Grey height over the height range.
    Height,
    /// Grey slope, 0 to 90 degrees.
    Slope,
    /// Each layer's `material.color`, blended by weight.
    Layers,
    /// Water depth: black dry, blue scaled to the deepest.
    Water,
    /// Ground-only walkability per nav class of `--scene`.
    Walkable,
}

/// What `ludion terrain map` was asked for.
pub struct MapRequest<'a> {
    /// The recipe.
    pub recipe: &'a Path,
    /// The output directory.
    pub out: &'a Path,
    /// The layers, empty for the default set.
    pub layers: &'a [MapLayer],
    /// A scene whose `nav:` classes drive `walkable`.
    pub scene: Option<&'a Path>,
    /// Grid points per pixel, `None` for the default.
    pub stride: Option<u32>,
    /// Print one JSON object.
    pub json: bool,
    /// Bake without the cache.
    pub no_cache: bool,
}

const LEGEND: [(&str, &str); 5] = [
    ("height", "grey: black lowest, white highest"),
    ("slope", "grey: black flat, white 90 degrees"),
    ("layers", "each layer's material colour blended by weight"),
    ("water", "black dry; blue, brighter where deeper"),
    ("walkable", "white walkable, red too steep, blue too deep"),
];

fn srgb_byte(linear: f32) -> u8 {
    let linear = linear.clamp(0.0, 1.0);
    let encoded = if linear <= 0.003_130_8 {
        linear * 12.92
    } else {
        1.055 * ludion_core::math::powf(linear, 1.0 / 2.4) - 0.055
    };
    (encoded * 255.0 + 0.5) as u8
}

fn grey(t: f32) -> [u8; 3] {
    let v = (t.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
    [v, v, v]
}

/// One RGBA pixel per sampled grid point, rows top (+z) to bottom.
fn paint(
    width: u32,
    height: u32,
    size_z: u32,
    stride: u32,
    mut pixel: impl FnMut(u32, u32) -> [u8; 3],
) -> Vec<u8> {
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    for row in 0..height {
        let iz = (size_z - 1) - row * stride;
        for col in 0..width {
            let [r, g, b] = pixel(col * stride, iz);
            rgba.extend([r, g, b, 255]);
        }
    }
    rgba
}

fn write_png(path: &Path, width: u32, height: u32, rgba: &[u8]) -> Result<(), String> {
    let bytes = ludion_assets::encode_png(width, height, rgba)
        .map_err(|e| format!("could not encode `{}`: {e}", path.display()))?;
    ludion_core::atomic::write_atomic(path, &bytes)
        .map_err(|e| format!("could not write `{}`: {e}", path.display()))
}

/// The nav classes of `scene`, or the default config's.
fn scene_classes(scene: &Path) -> Result<Vec<ludion_engine::NavClass>, Vec<Diagnostic>> {
    let text = ludion_assets::read_typed(scene).map_err(|error| {
        vec![
            Diagnostic::new(
                code::SCENE_IO,
                format!("could not read `{}`: {error}", scene.display()),
            )
            .with_help(ludion_assets::link_help(
                &error,
                "check the path (relative to the current directory) and permissions",
            )),
        ]
    })?;
    let parsed = ludion_scene::parse(&text)?;
    let config = ludion_engine::scene_nav_config(&parsed)?.unwrap_or_default();
    Ok(config.resolved_classes())
}

/// Runs `ludion terrain map`.
pub fn run_map(request: &MapRequest) -> ExitCode {
    let MapRequest {
        recipe,
        out,
        layers,
        scene,
        stride,
        json,
        no_cache,
    } = *request;
    let wants = |layer: MapLayer| {
        if layers.is_empty() {
            layer != MapLayer::Walkable || scene.is_some()
        } else {
            layers.contains(&layer)
        }
    };
    debug_assert!(
        !wants(MapLayer::Walkable) || scene.is_some(),
        "main.rs rejects it"
    );
    let loaded = match load(recipe, json, no_cache) {
        Ok(loaded) => loaded,
        Err(code) => return code,
    };
    let classes = match scene
        .filter(|_| wants(MapLayer::Walkable))
        .map(scene_classes)
    {
        Some(Ok(classes)) => classes,
        Some(Err(diagnostics)) => {
            return fail_in(scene.unwrap_or(recipe), recipe, &diagnostics, json);
        }
        None => Vec::new(),
    };
    let water = loaded.water();
    let Loaded {
        doc,
        grid,
        weights,
        cache,
        ..
    } = &loaded;
    let [sx, sz] = grid.size();
    let stride = stride
        .unwrap_or_else(|| sx.max(sz).div_ceil(1024).max(1))
        .max(1);
    let (width, height) = (sx.div_ceil(stride), sz.div_ceil(stride));
    let [low, high] = grid.range();
    let span = (high - low).max(f32::MIN_POSITIVE);
    let max_depth = water
        .as_ref()
        .map_or(0.0, |w| w.iter().fold(0.0f32, |m, &d| m.max(d)));
    let at = |ix: u32, iz: u32| (iz * sx + ix) as usize;
    let colors: Vec<[f32; 3]> = doc
        .layers
        .iter()
        .map(|layer| {
            let [r, g, b, _] = layer.material.color();
            [r, g, b]
        })
        .collect();

    let mut files: Vec<(String, Option<String>, PathBuf, Vec<u8>)> = Vec::new();
    let mut push = |layer: &str, class: Option<&str>, name: String, rgba: Vec<u8>| {
        files.push((
            layer.to_string(),
            class.map(str::to_string),
            out.join(name),
            rgba,
        ));
    };
    if wants(MapLayer::Height) {
        let rgba = paint(width, height, sz, stride, |ix, iz| {
            grey((grid.height(ix, iz) - low) / span)
        });
        push("height", None, "height.png".into(), rgba);
    }
    if wants(MapLayer::Slope) {
        let rgba = paint(width, height, sz, stride, |ix, iz| {
            let up = grid.point_normal(ix, iz)[1].clamp(-1.0, 1.0);
            grey(ludion_core::math::acos(up).to_degrees() / 90.0)
        });
        push("slope", None, "slope.png".into(), rgba);
    }
    if wants(MapLayer::Layers) {
        let rgba = paint(width, height, sz, stride, |ix, iz| {
            let entry = &weights.points()[at(ix, iz)];
            let mut blend = [0.0f32; 3];
            for (l, color) in colors.iter().enumerate().take(weights.layers()) {
                let w = f32::from(entry[l]) / 255.0;
                for c in 0..3 {
                    blend[c] += w * color[c];
                }
            }
            if colors.is_empty() {
                blend = [1.0; 3];
            }
            blend.map(srgb_byte)
        });
        push("layers", None, "layers.png".into(), rgba);
    }
    if wants(MapLayer::Water) {
        let rgba = paint(width, height, sz, stride, |ix, iz| {
            let depth = water.as_ref().map_or(0.0, |w| w[at(ix, iz)]);
            if depth <= 0.0 {
                return [0, 0, 0];
            }
            let t = (depth / max_depth.max(f32::MIN_POSITIVE)).clamp(0.0, 1.0);
            [0, (60.0 + 120.0 * t) as u8, (100.0 + 155.0 * t) as u8]
        });
        push("water", None, "water.png".into(), rgba);
    }
    if wants(MapLayer::Walkable) {
        for class in &classes {
            let cos_max = ludion_core::math::cos(class.max_slope_deg.to_radians());
            let rgba = paint(width, height, sz, stride, |ix, iz| {
                let depth = water.as_ref().map_or(0.0, |w| w[at(ix, iz)]);
                if class.max_water_depth.is_some_and(|max| depth > max) {
                    [40, 90, 220]
                } else if grid.point_normal(ix, iz)[1] < cos_max {
                    [220, 50, 40]
                } else {
                    [255, 255, 255]
                }
            });
            let name = if class.name.is_empty() {
                "walkable.png".to_string()
            } else {
                format!("walkable-{}.png", class.name)
            };
            push("walkable", Some(&class.name), name, rgba);
        }
    }

    let mut listed = Vec::new();
    for (layer, class, path, rgba) in &files {
        if let Err(message) = write_png(path, width, height, rgba) {
            let diagnostic = Diagnostic::new(code::SCENE_IO, message);
            return fail(recipe, &[diagnostic], json);
        }
        let mut entry = json!({ "layer": layer, "path": path_text(path), "size": [width, height] });
        if let Some(class) = class {
            entry["class"] = json!(class);
        }
        listed.push(entry);
    }
    if json {
        let legend: serde_json::Map<String, Value> = LEGEND
            .iter()
            .map(|&(layer, meaning)| (layer.to_string(), json!(meaning)))
            .collect();
        print_json(json!({
            "recipe": path_text(recipe),
            "out": path_text(out),
            "stride": stride,
            "orientation": "x right, +z up",
            "height_range": [low, high],
            "max_water_depth": max_depth,
            "files": listed,
            "legend": legend,
            "cache": cache,
        }));
    } else {
        for file in &listed {
            println!("{}", file["path"].as_str().unwrap_or_default());
        }
        println!(
            "OK ({} maps, {width}x{height} px, stride {stride}, x right, +z up, cache {cache})",
            listed.len()
        );
    }
    ExitCode::SUCCESS
}
