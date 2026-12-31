//! Implementation of `ludion texture build | check | seeds | vendor`.
//!
//! `build` evaluates a `kind: texture` recipe (`ludion-texgen`) into its committed, write-only map
//! set plus a `generated.json` provenance sidecar, writing over only a set of its own; `check`
//! rebuilds at the recorded size and byte-compares (the drift gate `mesh apply --check`
//! established); `vendor` copies an embedded `std:` recipe next to the project so it can be edited;
//! `seeds` evaluates a recipe once per seed and reports each seed's validators and the first clean
//! one, writing nothing. `build`, `check` and `seeds` run the engine's PBR plausibility validators,
//! with bounds a rules TOML may override.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use ludion_core::atomic::{create_new_atomic, write_atomic};
use ludion_core::codes::code;
use ludion_core::diagnostics::{Diagnostic, DiagnosticCode, Severity};
use ludion_core::ownership::{foreign_output, same_file, without_missing_dots};
use ludion_texgen::validate::{self, Level, Rule};
use ludion_texgen::{FsResolver, Image, MapSet, Maps, Resolver, Source};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::diagnostic;
use crate::generate_map::unreadable;
use crate::texture_feedback;
use crate::texture_preview;

/// The default build size.
pub const DEFAULT_SIZE: u32 = 1024;

const SIDECAR: &str = "generated.json";
const BASE_COLOR: &str = "base_color.png";
const METALLIC_ROUGHNESS: &str = "metallic_roughness.png";
const NORMAL: &str = "normal.png";
const OCCLUSION: &str = "occlusion.png";
const EMISSIVE: &str = "emissive.png";
/// Lists what previews wrote into a `--preview-out` folder.
const MARKER: &str = ".ludion-preview.json";
const MARKER_OWNER: &str = "ludion texture build --preview";
const RECIPE_SUFFIX: &str = ".texture.yaml";

// --- rules --------------------------------------------------------------------------------------

/// One validator's overrides; each field left out keeps the value below it.
#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RuleSpec {
    min: Option<f32>,
    max: Option<f32>,
    level: Option<LevelSpec>,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
enum LevelSpec {
    Warn,
    Error,
}

/// A rules file: project-wide bounds by validator name, plus per-recipe overrides keyed by the
/// recipe's file name.
#[derive(Debug, Default, Deserialize)]
struct Rules {
    #[serde(default)]
    textures: BTreeMap<String, BTreeMap<String, RuleSpec>>,
    #[serde(flatten)]
    base: BTreeMap<String, RuleSpec>,
}

impl Rules {
    fn load(path: &Path) -> Result<Rules, Vec<Diagnostic>> {
        let invalid = |message: String| {
            vec![
                Diagnostic::new(code::TEXTURE_RULES_INVALID, message)
                    .with_help("the shape is `<validator> = { min, max, level }` plus `[textures.\"<recipe file>\"]` tables; `ludion explain L1289`"),
            ]
        };
        let text = ludion_assets::read_typed(path).map_err(|error| {
            invalid(format!(
                "could not read rules `{}`: {error}",
                path.display()
            ))
            .into_iter()
            .map(|refused| {
                let help = ludion_assets::link_help(&error, "").to_string();
                if help.is_empty() {
                    refused
                } else {
                    refused.with_help(help)
                }
            })
            .collect::<Vec<_>>()
        })?;
        let rules: Rules = toml::from_str(&text)
            .map_err(|error| invalid(format!("rules `{}`: {error}", path.display())))?;
        let unknown: Vec<Diagnostic> = rules
            .base
            .keys()
            .map(|name| (name, name.clone()))
            .chain(rules.textures.iter().flat_map(|(file, set)| {
                set.keys()
                    .map(move |name| (name, format!("textures.\"{file}\".{name}")))
            }))
            .filter(|(name, _)| validate::default_rule(name).is_none())
            .map(|(name, at)| {
                let help = match ludion_core::suggest::nearest(name, validate::NAMES) {
                    Some(near) => format!("did you mean `{near}`?"),
                    None => format!("the validators are: {}", validate::NAMES.join(", ")),
                };
                Diagnostic::new(
                    code::TEXTURE_RULES_INVALID,
                    format!("rules `{}`: `{at}` is not a validator", path.display()),
                )
                .with_help(help)
            })
            .collect();
        if unknown.is_empty() {
            Ok(rules)
        } else {
            Err(unknown)
        }
    }

    /// The bounds for `name` on the recipe `file`: the engine default, overlaid by the project
    /// base, overlaid by the recipe's own override, field by field.
    fn rule(&self, file: &str, name: &str) -> Rule {
        let mut rule = validate::default_rule(name).expect("validator names are checked on load");
        let specs = [
            self.base.get(name),
            self.textures.get(file).and_then(|set| set.get(name)),
        ];
        for spec in specs.into_iter().flatten() {
            rule.min = spec.min.or(rule.min);
            rule.max = spec.max.or(rule.max);
            rule.level = match spec.level {
                Some(LevelSpec::Warn) => Level::Warn,
                Some(LevelSpec::Error) => Level::Error,
                None => rule.level,
            };
        }
        rule
    }
}

// --- reports ------------------------------------------------------------------------------------

#[derive(Serialize)]
struct StepTime {
    name: String,
    ms: f64,
}

#[derive(Serialize)]
struct Verdict {
    name: &'static str,
    value: f32,
    min: Option<f32>,
    max: Option<f32>,
    level: &'static str,
    pass: bool,
}

/// What `generated.json` records: enough for `check` to rebuild without being told the size.
#[derive(Serialize, Deserialize)]
struct Sidecar {
    generated_by: String,
    recipe: String,
    size: u32,
    maps: Vec<String>,
}

fn level_text(level: Level) -> &'static str {
    match level {
        Level::Warn => "warn",
        Level::Error => "error",
    }
}

/// The map a validator is about, as the `/outputs/<map>` pointer names it.
fn output_of(validator: &str) -> &'static str {
    match validator {
        "albedo_out_of_range" | "seam_base_color" | "repetition_peak" | "repetition_lowfreq" => {
            "base_color"
        }
        "metallic_ambiguous" => "metallic",
        "roughness_mirror" => "roughness",
        "normal_invalid" => "normal",
        _ => "height",
    }
}

fn bounds_text(rule: &Rule) -> String {
    match (rule.min, rule.max) {
        (Some(min), Some(max)) => format!("{min}..{max}"),
        (Some(min), None) => format!("at least {min}"),
        (None, Some(max)) => format!("at most {max}"),
        (None, None) => "unbounded".to_string(),
    }
}

fn validate_maps(maps: &Maps, rules: &Rules, file: &str) -> (Vec<Verdict>, Vec<Diagnostic>) {
    let mut verdicts = Vec::new();
    let mut diagnostics = Vec::new();
    for measure in validate::measure(maps) {
        let rule = rules.rule(file, measure.name);
        let pass = rule.passes(measure.value);
        if !pass {
            let code = match rule.level {
                Level::Warn => code::TEXTURE_CHECK_WARNING,
                Level::Error => code::TEXTURE_CHECK_FAILED,
            };
            diagnostics.push(
                Diagnostic::new(
                    code,
                    format!(
                        "validator `{}` measured {:.4}, outside {}",
                        measure.name,
                        measure.value,
                        bounds_text(&rule)
                    ),
                )
                .with_path(format!("/outputs/{}", output_of(measure.name)))
                .with_help(
                    "adjust the recipe, or relax the bound with `--rules` when the departure is intended",
                ),
            );
        }
        verdicts.push(Verdict {
            name: measure.name,
            value: measure.value,
            min: rule.min,
            max: rule.max,
            level: level_text(rule.level),
            pass,
        });
    }
    (verdicts, diagnostics)
}

/// Wall-clock timing for the build report. The CLI is not sim-side, so this carries the sim-side
/// denylist's one `allow`, as `check_scene`'s `timed` does.
#[derive(Clone, Copy)]
struct Stopwatch(std::time::Instant);

impl Stopwatch {
    #[allow(clippy::disallowed_methods)]
    fn start() -> Self {
        Stopwatch(std::time::Instant::now())
    }

    #[allow(clippy::disallowed_methods)]
    fn elapsed(self) -> Duration {
        self.0.elapsed()
    }
}

// --- shared -------------------------------------------------------------------------------------

struct Built {
    maps: Maps,
    set: MapSet,
    steps: Vec<StepTime>,
    /// The files the recipe read besides itself, relative to its folder.
    sources: BTreeSet<String>,
    /// Top-level step images downsampled for the contact sheet; empty unless asked for.
    thumbs: Vec<(String, Image)>,
    thumbnail_ms: f64,
    total_ms: f64,
}

/// The side step thumbnails are downsampled to while the recipe evaluates.
const THUMB_SIDE: u32 = 128;

/// What `--preview` asks for beyond the build.
#[derive(Clone, Copy)]
pub struct Preview<'a> {
    /// The feedback folder; defaults to `<recipe dir>/.ludion/texture/<name>/`.
    pub dir: Option<&'a Path>,
    /// Whether to render the lit preview (needs a GPU adapter).
    pub render: bool,
}

fn io_error(message: String) -> Diagnostic {
    Diagnostic::new(code::SCENE_IO, message)
        .with_help("check the path (relative to the current directory) and permissions")
}

fn unread_recipe(recipe: &Path, error: &std::io::Error) -> Diagnostic {
    let read = io_error(format!("could not read `{}`: {error}", recipe.display()));
    let help = ludion_assets::link_help(error, "");
    if help.is_empty() {
        read
    } else {
        read.with_help(help)
    }
}

fn recipe_file(recipe: &Path) -> String {
    recipe
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
}

/// The folder a recipe's references are relative to.
fn recipe_dir(recipe: &Path) -> &Path {
    recipe
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

fn default_out(recipe: &Path) -> PathBuf {
    let file = recipe_file(recipe);
    let stem = file.strip_suffix(RECIPE_SUFFIX).unwrap_or_else(|| {
        recipe
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("texture")
    });
    recipe.with_file_name(stem)
}

/// A path as it is on disk now: the path itself, or the existing ancestor plus the rest.
fn canonical_or_parent(path: &Path) -> PathBuf {
    let mut rest = Vec::new();
    let mut at = path;
    loop {
        if let Ok(real) = at.canonicalize() {
            return rest.iter().rev().fold(real, |p, part| p.join(part));
        }
        match (at.parent(), at.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name);
                at = if parent.as_os_str().is_empty() {
                    Path::new(".")
                } else {
                    parent
                };
            }
            _ => return path.to_path_buf(),
        }
    }
}

/// The recipe's files, none of them read through a link out of its project.
struct Confined {
    files: FsResolver,
    dir: PathBuf,
}

impl Confined {
    fn check(&self, reference: &str, from: Option<&str>) -> Result<(), String> {
        // A `std:` recipe is built in, and a refused spelling is the reader's to report.
        if reference.starts_with("std:") {
            return Ok(());
        }
        let id = ludion_core::paths::sibling(from.unwrap_or(""), reference);
        if ludion_core::paths::content_refusal(&id).is_some() {
            return Ok(());
        }
        ludion_assets::check_links(&self.dir, &self.dir.join(&id)).map_err(|error| {
            match ludion_assets::link_help(&error, "") {
                "" => format!("cannot read `{id}`: {error}"),
                help => format!("cannot read `{id}`: {error}; {help}"),
            }
        })
    }
}

impl Resolver for Confined {
    fn read(&self, reference: &str, from: Option<&str>) -> Result<Source, String> {
        self.check(reference, from)?;
        self.files.read(reference, from)
    }

    fn read_bytes(&self, reference: &str, from: Option<&str>) -> Result<(String, Vec<u8>), String> {
        self.check(reference, from)?;
        self.files.read_bytes(reference, from)
    }
}

/// Reads and loads a recipe from disk, with the root seed replaced when `seed` is given.
fn load_recipe(recipe: &Path, seed: Option<u64>) -> Result<ludion_texgen::Loaded, Vec<Diagnostic>> {
    let text = ludion_assets::read_typed(recipe).map_err(|e| vec![unread_recipe(recipe, &e)])?;
    let dir = recipe_dir(recipe);
    let resolver = Confined {
        files: FsResolver::new(dir),
        dir: dir.to_path_buf(),
    };
    match seed {
        None => ludion_texgen::load(&text, &resolver),
        Some(seed) => ludion_texgen::load_with_seed(&text, &resolver, seed),
    }
}

fn evaluate_recipe(
    recipe: &Path,
    size: u32,
    seed: Option<u64>,
    thumbs: bool,
) -> Result<Built, Vec<Diagnostic>> {
    ludion_texgen::check_size(size)?;
    let loaded = load_recipe(recipe, seed)?;
    let start = Stopwatch::start();
    let mut last = Duration::ZERO;
    let mut steps = Vec::new();
    let mut collected = Vec::new();
    let mut thumbnail_time = Duration::ZERO;
    let maps = ludion_texgen::evaluate(&loaded, size, &mut |name, image| {
        let now = start.elapsed();
        steps.push(StepTime {
            name: name.to_string(),
            ms: (now - last).as_secs_f64() * 1000.0,
        });
        if thumbs {
            collected.push((name.to_string(), image.downsample(THUMB_SIDE)));
            thumbnail_time += start.elapsed() - now;
        }
        last = start.elapsed();
    });
    ludion_texgen::check_finite(&maps)?;
    let set = ludion_texgen::encode(&maps)
        .map_err(|reason| vec![Diagnostic::new(code::TEXTURE_DATA, reason).with_path("/size")])?;
    Ok(Built {
        maps,
        set,
        steps,
        sources: loaded.files,
        thumbs: collected,
        thumbnail_ms: thumbnail_time.as_secs_f64() * 1000.0,
        total_ms: start.elapsed().as_secs_f64() * 1000.0,
    })
}

/// Every file a set holds, in write order.
fn set_files(set: &MapSet) -> Vec<(&'static str, &[u8])> {
    let mut files = vec![
        (BASE_COLOR, set.base_color.as_slice()),
        (METALLIC_ROUGHNESS, set.metallic_roughness.as_slice()),
        (NORMAL, set.normal.as_slice()),
        (OCCLUSION, set.occlusion.as_slice()),
    ];
    if let Some(emissive) = &set.emissive {
        files.push((EMISSIVE, emissive));
    }
    files.push(("height.png", set.height.as_slice()));
    files
}

fn sidecar_bytes(
    recipe: &Path,
    out_dir: &Path,
    size: u32,
    set: &MapSet,
) -> Result<Vec<u8>, Diagnostic> {
    let sidecar = Sidecar {
        generated_by: "ludion texture build".to_string(),
        recipe: ludion_import::relative_to(out_dir, recipe, code::OUTPUT_IO)?,
        size,
        maps: set_files(set)
            .iter()
            .map(|(n, _)| (*n).to_string())
            .collect(),
    };
    let mut text = serde_json::to_string_pretty(&sidecar).expect("sidecar serializes");
    text.push('\n');
    Ok(text.into_bytes())
}

fn map_report(maps: &Maps, out_dir: &Path) -> Value {
    let mut object = serde_json::Map::new();
    for (name, stat) in validate::map_stats(maps) {
        let file = if name == "metallic" || name == "roughness" {
            "metallic_roughness.png".to_string()
        } else {
            format!("{name}.png")
        };
        object.insert(
            name.to_string(),
            json!({
                "path": path_text(&out_dir.join(file)),
                "min": stat.min,
                "mean": stat.mean,
                "max": stat.max,
            }),
        );
    }
    Value::Object(object)
}

fn verdict_line(v: &Verdict) -> String {
    let mut bounds = Vec::new();
    if let Some(min) = v.min {
        bounds.push(format!("min {min}"));
    }
    if let Some(max) = v.max {
        bounds.push(format!("max {max}"));
    }
    format!(
        "  validator {} {:.4} ({}) {}",
        v.name,
        v.value,
        bounds.join(", "),
        if v.pass { "ok" } else { v.level }
    )
}

fn has_error(diagnostics: &[Diagnostic]) -> bool {
    diagnostics.iter().any(|d| d.severity == Severity::Error)
}

/// A runtime failure: diagnostics to stderr and, under `--json`, one `{ok: false, …}` object.
fn fail(path: &Path, diagnostics: &[Diagnostic], json: bool) -> ExitCode {
    diagnostic::report(path, diagnostics);
    if json {
        let fields = json!({ "recipe": path_text(path) });
        print_json(&Value::Object(diagnostic::json_envelope(
            false,
            fields,
            diagnostics,
        )));
    }
    ExitCode::FAILURE
}

fn path_text(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

fn print_json(value: &Value) {
    let mut text = serde_json::to_string(value).unwrap_or_else(|_| "null".to_string());
    text.push('\n');
    print!("{text}");
}

fn load_rules(rules: Option<&Path>) -> Result<Rules, Vec<Diagnostic>> {
    rules.map_or_else(|| Ok(Rules::default()), Rules::load)
}

// --- build --------------------------------------------------------------------------------------

/// What a `--preview` run wrote, for the report.
struct Feedback {
    dir: PathBuf,
    sheets: texture_feedback::Sheets,
    preview: Option<PathBuf>,
    skipped: Option<String>,
    sheets_ms: f64,
    render_ms: f64,
}

fn write_feedback(
    recipe: &Path,
    out_dir: &Path,
    built: &Built,
    preview: Preview<'_>,
    mut folder: PreviewFolder,
    render: Renderer,
) -> Result<Feedback, Vec<Diagnostic>> {
    let written = preview_into(recipe, out_dir, built, preview, &mut folder, render);
    let settled = folder.settle();
    let feedback = written?;
    settled?;
    Ok(feedback)
}

/// Writes the preview's files, each group announced to the folder's list just before it.
fn preview_into(
    recipe: &Path,
    out_dir: &Path,
    built: &Built,
    preview: Preview<'_>,
    folder: &mut PreviewFolder,
    render: Renderer,
) -> Result<Feedback, Vec<Diagnostic>> {
    let dir = folder.dir.clone();
    let timer = Stopwatch::start();
    folder.announce(&texture_feedback::SHEET_FILES)?;
    let sheets = texture_feedback::write_sheets(&dir, &built.maps, &built.thumbs)
        .map_err(|e| vec![io_error(e)])?;
    let sheets_ms = timer.elapsed().as_secs_f64() * 1000.0;

    let (mut rendered, mut skipped, mut render_ms) = (None, None, 0.0);
    if preview.render {
        // The preview scene is rooted at `dir`, and a content path cannot climb out of its root: the
        // maps are copied beside it and named bare.
        let mut maps = vec![BASE_COLOR, METALLIC_ROUGHNESS, NORMAL, OCCLUSION];
        if built.set.emissive.is_some() {
            maps.push(EMISSIVE);
        }
        if !folder.is_out {
            folder.announce(&maps)?;
            for name in maps {
                ludion_core::atomic::copy_atomic(&out_dir.join(name), &dir.join(name))
                    .map_err(|e| vec![io_error(e.to_string())])?;
            }
        }
        let refs = texture_preview::MapRefs {
            base_color: BASE_COLOR.to_string(),
            metallic_roughness: METALLIC_ROUGHNESS.to_string(),
            normal: NORMAL.to_string(),
            occlusion: OCCLUSION.to_string(),
            emissive: built.set.emissive.as_ref().map(|_| EMISSIVE.to_string()),
        };
        let timer = Stopwatch::start();
        let [sphere, cube, panel] = texture_preview::MESH_FILES;
        folder.announce(&[sphere, cube, panel, texture_preview::SCENE_FILE])?;
        texture_preview::write_scene(
            &dir,
            &ludion_import::relative_to(&dir, recipe, code::OUTPUT_IO).map_err(|d| vec![d])?,
            &refs,
        )?;
        match render(&dir)? {
            texture_preview::Rendered::Image(image) => {
                folder.announce(&[texture_preview::IMAGE_FILE])?;
                let path = dir.join(texture_preview::IMAGE_FILE);
                image.write_png(&path).map_err(|d| vec![d])?;
                rendered = Some(path);
            }
            texture_preview::Rendered::NoAdapter(reason) => skipped = Some(reason),
        }
        render_ms = timer.elapsed().as_secs_f64() * 1000.0;
    } else {
        skipped = Some("--no-render".to_string());
    }
    Ok(Feedback {
        dir,
        sheets,
        preview: rendered,
        skipped,
        sheets_ms,
        render_ms,
    })
}

fn feedback_json(f: &Feedback, thumbnail_ms: f64) -> Value {
    let mut object = json!({
        "dir": path_text(&f.dir),
        "maps": path_text(&f.sheets.maps),
        "steps": path_text(&f.sheets.steps),
        "tiling": {
            "base_color": path_text(&f.sheets.tiling_base_color),
            "height": path_text(&f.sheets.tiling_height),
        },
        "preview": f.preview.as_deref().map(path_text),
        "ms": { "thumbnails": thumbnail_ms, "sheets": f.sheets_ms, "render": f.render_ms },
    });
    if let Some(reason) = &f.skipped {
        object["preview_skipped"] = json!(reason);
    }
    object
}

/// Runs `ludion texture build <recipe> [--size N] [--out DIR] [--seed N] [--rules TOML]
/// [--preview ...] [--json]`.
pub fn run_build(
    recipe: &Path,
    size: u32,
    out: Option<&Path>,
    rules: Option<&Path>,
    preview: Option<Preview<'_>>,
    seed: Option<u64>,
    json: bool,
) -> ExitCode {
    let out = out.map(without_missing_dots);
    let out = out.as_deref();
    let rules = match load_rules(rules) {
        Ok(rules) => rules,
        Err(diagnostics) => return fail(recipe, &diagnostics, json),
    };
    if let (Some(seed), Some(out)) = (seed, out)
        && canonical_or_parent(out) == canonical_or_parent(&default_out(recipe))
    {
        let diagnostic = Diagnostic::new(
            code::SCENE_IO,
            format!(
                "`--seed {seed}` would overwrite the committed set in `{}`",
                path_text(out)
            ),
        )
        .with_help(
            "a set built from another seed is not the committed one; pass another `--out DIR`, \
                 or set `seed:` in the recipe to commit it",
        );
        return fail(recipe, &[diagnostic], json);
    }
    let built = match evaluate_recipe(recipe, size, seed, preview.is_some()) {
        Ok(built) => built,
        Err(diagnostics) => return fail(recipe, &diagnostics, json),
    };
    let out_dir = out.map_or_else(|| default_out(recipe), Path::to_path_buf);
    if let Err(diagnostic) = check_set(&out_dir) {
        return fail(recipe, &[diagnostic], json);
    }
    let sidecar = match sidecar_bytes(recipe, &out_dir, size, &built.set) {
        Ok(bytes) => bytes,
        Err(diagnostic) => return fail(recipe, &[diagnostic], json),
    };
    let owned = match claim(recipe, &built, &out_dir, &sidecar) {
        Ok(owned) => owned,
        Err(diagnostic) => return fail(recipe, &[diagnostic], json),
    };
    let folder = match preview
        .map(|p| claim_preview(recipe, &built, &out_dir, p))
        .transpose()
    {
        Ok(folder) => folder,
        Err(diagnostic) => return fail(recipe, &[diagnostic], json),
    };
    let mut written = Vec::new();
    if let Err(error) = write_set(&out_dir, &built.set, &sidecar, &owned, &mut written) {
        return fail(recipe, &[io_error(error)], json);
    }
    let wanted = preview.zip(folder);
    let feedback = match wanted
        .map(|(p, f)| write_feedback(recipe, &out_dir, &built, p, f, texture_preview::render))
    {
        Some(Ok(feedback)) => Some(feedback),
        Some(Err(diagnostics)) => return fail(recipe, &diagnostics, json),
        None => None,
    };
    let (verdicts, diagnostics) = validate_maps(&built.maps, &rules, &recipe_file(recipe));
    let ok = !has_error(&diagnostics);

    if json {
        let mut fields = json!({
            "recipe": path_text(recipe),
            "out_dir": path_text(&out_dir),
            "size": size,
            "total_ms": built.total_ms,
            "steps": built.steps,
            "maps": map_report(&built.maps, &out_dir),
            "validators": verdicts,
            "written": written.iter().map(|p| path_text(p)).collect::<Vec<_>>(),
        });
        if let Some(seed) = seed {
            fields["seed"] = json!(seed);
        }
        if let Some(f) = &feedback {
            fields["feedback"] = feedback_json(f, built.thumbnail_ms);
        }
        print_json(&Value::Object(diagnostic::json_envelope(
            ok,
            fields,
            &diagnostics,
        )));
        diagnostic::report(recipe, &diagnostics);
        return if ok {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    println!(
        "{}: built {size}x{size} -> {} ({:.0} ms)",
        path_text(recipe),
        path_text(&out_dir),
        built.total_ms
    );
    for path in &written {
        let bytes = std::fs::metadata(path).map_or(0, |m| m.len());
        println!("  {} ({bytes} bytes)", path_text(path));
    }
    for verdict in &verdicts {
        println!("{}", verdict_line(verdict));
    }
    if let Some(f) = &feedback {
        println!("feedback: {}", path_text(&f.dir));
        for path in [
            &f.sheets.maps,
            &f.sheets.steps,
            &f.sheets.tiling_base_color,
            &f.sheets.tiling_height,
        ] {
            println!("  {}", path_text(path));
        }
        match (&f.preview, &f.skipped) {
            (Some(path), _) => println!("  {}", path_text(path)),
            (None, Some(why)) => println!("  preview skipped ({why})"),
            (None, None) => {}
        }
        println!(
            "  ms: thumbnails {:.0}, sheets {:.0}, render {:.0}",
            built.thumbnail_ms, f.sheets_ms, f.render_ms
        );
    }
    diagnostic::report(recipe, &diagnostics)
}

// --- what a build may write over ----------------------------------------------------------------

fn refusal(code: DiagnosticCode, message: String, help: &str) -> Diagnostic {
    Diagnostic::new(code, format!("{message}; nothing was written")).with_help(help)
}

fn unreadable_target(path: &Path, why: &str) -> Diagnostic {
    refusal(
        code::OUTPUT_IO,
        format!("`{}` {why}", path_text(path)),
        "fix its permissions or move it aside, or pass another `--out DIR`",
    )
}

/// The maps of a set the sidecar text shows this recipe wrote, `None` when it names another recipe
/// or none. A text that does not parse (a merge conflict) is read line by line.
fn own_maps(text: &str, recipe: &str) -> Option<Vec<String>> {
    if let Ok(sidecar) = serde_json::from_str::<Sidecar>(text) {
        return sidecar
            .recipe
            .eq_ignore_ascii_case(recipe)
            .then_some(sidecar.maps);
    }
    let mut named = text
        .lines()
        .filter_map(|line| line.trim().strip_prefix("\"recipe\""))
        .map(|rest| {
            let value = rest.trim_start().strip_prefix(':')?.trim();
            serde_json::from_str::<String>(value.trim_end_matches(',')).ok()
        })
        .peekable();
    named.peek()?;
    if !named.all(|name| name.is_some_and(|name| name.eq_ignore_ascii_case(recipe))) {
        return None;
    }
    // Every map counts as this recipe's, but `emissive.png` only where the text lists it: most
    // sets have none, so one standing beside them was made by hand.
    let mut maps: Vec<String> = [
        "base_color.png",
        "metallic_roughness.png",
        "normal.png",
        "occlusion.png",
        "height.png",
    ]
    .map(String::from)
    .to_vec();
    if text.contains(&format!("\"{EMISSIVE}\"")) {
        maps.push(EMISSIVE.to_string());
    }
    Some(maps)
}

/// Refuses a set folder, or a file of one, that a link takes out of the project.
fn check_set(out_dir: &Path) -> Result<(), Diagnostic> {
    // The sidecar first: the folder itself being the link, it is what the message names.
    for name in [
        SIDECAR,
        BASE_COLOR,
        METALLIC_ROUGHNESS,
        NORMAL,
        OCCLUSION,
        EMISSIVE,
        "height.png",
    ] {
        crate::diagnostic::check_output(
            &out_dir.join(name),
            ", or pass an `--out` outside the project",
        )
        .map_err(|refused| *refused)?;
    }
    Ok(())
}

/// Refuses a build that would write onto a file the recipe reads, or over maps it did not make,
/// before anything is written. Returns the maps in `out_dir` that are this recipe's.
fn claim(
    recipe: &Path,
    built: &Built,
    out_dir: &Path,
    sidecar: &[u8],
) -> Result<Vec<String>, Diagnostic> {
    let made = set_files(&built.set);
    let mut targets: Vec<(&str, Option<&[u8]>)> = made
        .iter()
        .map(|&(name, bytes)| (name, Some(bytes)))
        .collect();
    if built.set.emissive.is_none() {
        targets.push((EMISSIVE, None));
    }

    let inputs = inputs_of(recipe, built);
    for name in targets.iter().map(|&(name, _)| name).chain([SIDECAR]) {
        let path = out_dir.join(name);
        if inputs.iter().any(|input| same_file(input, &path)) {
            return Err(refusal(
                code::OUTPUT_IO,
                format!(
                    "`{}` is a file this recipe reads; building would overwrite it",
                    path_text(&path)
                ),
                "move that input out of the output folder, or pass another `--out DIR`",
            ));
        }
        if let Some(why) = unreadable(&path) {
            return Err(unreadable_target(&path, &why));
        }
    }

    let sidecar_path = out_dir.join(SIDECAR);
    let owned = match std::fs::read(&sidecar_path) {
        Ok(found) => {
            let ours: Sidecar = serde_json::from_slice(sidecar).expect("our sidecar parses");
            own_maps(&String::from_utf8_lossy(&found), &ours.recipe).ok_or_else(|| {
                refusal(
                    code::CREATE_TARGET_EXISTS,
                    format!(
                        "`{}` does not record `{}`: the folder holds a set this recipe did not \
                         build",
                        path_text(&sidecar_path),
                        ours.recipe
                    ),
                    "pass another `--out DIR`; if the recipe was renamed or moved, move the old \
                     set aside (hand-made files in it are not rebuilt)",
                )
            })?
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => {
            let why = format!("could not be read ({error})");
            return Err(unreadable_target(&sidecar_path, &why));
        }
    };

    for (name, bytes) in targets {
        if owned.iter().any(|map| map == name) {
            continue;
        }
        let path = out_dir.join(name);
        let foreign = match bytes {
            Some(bytes) => foreign_output([(path.as_path(), bytes)])
                .map_err(|e| unreadable_target(&path, &format!("could not be read ({e})")))?
                .is_some(),
            None => path.symlink_metadata().is_ok(),
        };
        if foreign {
            return Err(refusal(
                code::CREATE_TARGET_EXISTS,
                format!(
                    "`{}` exists and was not built by this recipe",
                    path_text(&path)
                ),
                "move that file aside, or pass another `--out DIR`",
            ));
        }
    }
    Ok(owned)
}

/// The recipe and every file it reads.
fn inputs_of(recipe: &Path, built: &Built) -> Vec<PathBuf> {
    let base = recipe_dir(recipe);
    std::iter::once(recipe.to_path_buf())
        .chain(built.sources.iter().map(|id| base.join(id)))
        .collect()
}

#[derive(Serialize, Deserialize)]
struct Marker {
    generated_by: String,
    files: BTreeSet<String>,
}

/// Where a preview goes, checked before anything is written.
struct PreviewFolder {
    dir: PathBuf,
    /// The folder is the output folder, so the maps are already there.
    is_out: bool,
    /// The names previews have written here; the default folder belongs to the tool and keeps none.
    listed: Option<BTreeSet<String>>,
}

impl PreviewFolder {
    /// Adds `names` to the list on disk, directly before the files are written, so that a run that
    /// dies halfway is finished by the next one.
    fn announce(&mut self, names: &[&str]) -> Result<(), Vec<Diagnostic>> {
        if let Some(listed) = &mut self.listed {
            listed.extend(names.iter().map(|&name| name.to_string()));
        }
        self.save()
    }

    /// Takes the names with no file back off the list: a later file there is someone else's.
    fn settle(&mut self) -> Result<(), Vec<Diagnostic>> {
        if let Some(listed) = &mut self.listed {
            drop_gone(&self.dir, listed);
        }
        self.save()
    }

    fn save(&self) -> Result<(), Vec<Diagnostic>> {
        let Some(listed) = &self.listed else {
            return Ok(());
        };
        let marker = Marker {
            generated_by: MARKER_OWNER.to_string(),
            files: listed.clone(),
        };
        let mut text = serde_json::to_string_pretty(&marker).expect("a marker serializes");
        text.push('\n');
        let path = self.dir.join(MARKER);
        write_atomic(&path, text).map_err(|e| {
            vec![io_error(format!(
                "could not write `{}`: {e}",
                path.display()
            ))]
        })
    }
}

/// Drops the names nothing stands at. A name that cannot be looked up is kept.
fn drop_gone(dir: &Path, listed: &mut BTreeSet<String>) {
    listed.retain(|name| {
        !matches!(
            dir.join(name).symlink_metadata(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound
        )
    });
}

/// Renders the preview scene in a folder; a parameter so that a skipped render can be tested.
type Renderer = fn(&Path) -> Result<texture_preview::Rendered, Vec<Diagnostic>>;

/// Every file a preview writes into its folder, the marker aside.
fn preview_files(render: bool, emissive: bool, is_out: bool) -> Vec<&'static str> {
    let mut files = texture_feedback::SHEET_FILES.to_vec();
    if render {
        if !is_out {
            files.extend([BASE_COLOR, METALLIC_ROUGHNESS, NORMAL, OCCLUSION]);
            if emissive {
                files.push(EMISSIVE);
            }
        }
        files.extend(texture_preview::MESH_FILES);
        files.extend([texture_preview::SCENE_FILE, texture_preview::IMAGE_FILE]);
    }
    files
}

/// Refuses a preview that would write onto a file the recipe reads, or over one no preview made.
fn claim_preview(
    recipe: &Path,
    built: &Built,
    out_dir: &Path,
    preview: Preview<'_>,
) -> Result<PreviewFolder, Diagnostic> {
    let stem = default_out(recipe)
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    let default = recipe_dir(recipe).join(".ludion/texture").join(stem);
    let dir = preview
        .dir
        .map_or_else(|| default.clone(), without_missing_dots);
    let written = preview_files(preview.render, built.set.emissive.is_some(), false);
    for name in written.into_iter().chain([MARKER, SIDECAR]) {
        crate::diagnostic::check_output(
            &dir.join(name),
            ", or pass a `--preview-out` outside the project",
        )
        .map_err(|refused| *refused)?;
    }
    let is_default = preview.dir.is_none() || same_file(&dir, &default);
    let is_out = same_file(&dir, out_dir);
    if dir.symlink_metadata().is_ok() && !dir.is_dir() {
        return Err(unwritable_preview(&dir, "is not a folder"));
    }

    let files = preview_files(preview.render, built.set.emissive.is_some(), is_out);
    let inputs = inputs_of(recipe, built);
    for name in files.iter().copied().chain([MARKER]) {
        let path = dir.join(name);
        if inputs.iter().any(|input| same_file(input, &path)) {
            return Err(refusal(
                code::OUTPUT_IO,
                format!(
                    "`{}` is a file this recipe reads; the preview would overwrite it",
                    path_text(&path)
                ),
                "move that input out of the preview folder, or pass another `--preview-out DIR`",
            ));
        }
        if (name != MARKER || !is_default)
            && let Some(why) = unreadable(&path)
        {
            return Err(unwritable_preview(&path, &why));
        }
    }
    if is_default {
        return Ok(PreviewFolder {
            dir,
            is_out,
            listed: None,
        });
    }

    let foreign = |path: &Path, why: &str| {
        refusal(
            code::CREATE_TARGET_EXISTS,
            format!("`{}` {why}", path_text(path)),
            "pass another `--preview-out DIR`, or move it aside; delete it only if nothing in it \
             was made by hand",
        )
    };
    let set = dir.join(SIDECAR);
    if !is_out && set.symlink_metadata().is_ok() {
        return Err(foreign(&set, "marks the folder as a built map set"));
    }
    let marker_path = dir.join(MARKER);
    let found = match std::fs::read(&marker_path) {
        Ok(found) => Some(
            serde_json::from_slice::<Marker>(&found)
                .ok()
                .filter(|marker| marker.generated_by == MARKER_OWNER)
                .ok_or_else(|| foreign(&marker_path, "is not a preview's list of its files"))?
                .files,
        ),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => {
            let why = format!("could not be read ({e})");
            return Err(unwritable_preview(&marker_path, &why));
        }
    };
    let has_list = found.is_some();
    let mut listed = found.unwrap_or_default();
    drop_gone(&dir, &mut listed);
    let in_the_way: Vec<&str> = files
        .iter()
        .copied()
        .filter(|&name| !listed.contains(name) && dir.join(name).symlink_metadata().is_ok())
        .collect();
    if let Some(&first) = in_the_way.first() {
        return Err(if has_list {
            foreign(&dir.join(first), "exists and no preview made it")
        } else {
            unlisted(&dir, &in_the_way)
        });
    }
    Ok(PreviewFolder {
        dir,
        is_out,
        listed: Some(listed),
    })
}

/// One refusal for a folder without a list, whose files may or may not be an earlier preview's.
fn unlisted(dir: &Path, in_the_way: &[&str]) -> Diagnostic {
    let mut names: Vec<String> = in_the_way
        .iter()
        .take(3)
        .map(|name| format!("`{name}`"))
        .collect();
    if in_the_way.len() > 3 {
        names.push(format!("and {} more", in_the_way.len() - 3));
    }
    refusal(
        code::CREATE_TARGET_EXISTS,
        format!(
            "`{}` holds files a preview would write ({}) and has no preview list (`{MARKER}`; \
             older versions kept none)",
            path_text(dir),
            names.join(", ")
        ),
        "move the folder aside, or pass another `--preview-out DIR`",
    )
}

fn unwritable_preview(path: &Path, why: &str) -> Diagnostic {
    refusal(
        code::OUTPUT_IO,
        format!("`{}` {why}", path_text(path)),
        "fix its permissions or move it aside, or pass another `--preview-out DIR`",
    )
}

/// Writes the set so that a kill at any point leaves a folder the next build recognises as its own:
/// the stale emissive goes while the old sidecar still lists it, and the new sidecar lands before
/// the maps it lists.
fn write_set(
    out_dir: &Path,
    set: &MapSet,
    sidecar: &[u8],
    owned: &[String],
    written: &mut Vec<PathBuf>,
) -> Result<(), String> {
    std::fs::create_dir_all(out_dir)
        .map_err(|e| format!("could not create `{}`: {e}", out_dir.display()))?;
    if set.emissive.is_none() && owned.iter().any(|map| map == EMISSIVE) {
        let stale = out_dir.join(EMISSIVE);
        match std::fs::remove_file(&stale) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(format!("could not remove `{}`: {e}", stale.display()));
            }
            _ => {}
        }
    }
    let mut files = vec![(SIDECAR, sidecar)];
    files.extend(set_files(set));
    for (name, bytes) in files {
        let path = out_dir.join(name);
        write_atomic(&path, bytes)
            .map_err(|e| format!("could not write `{}`: {e}", path.display()))?;
        written.push(path);
    }
    Ok(())
}

// --- check --------------------------------------------------------------------------------------

fn drift(path: &Path, why: &str) -> Diagnostic {
    Diagnostic::new(code::TEXTURE_DRIFT, format!("DRIFT {}: {why}", path_text(path)))
        .with_help("run `ludion texture build <recipe>` (same --size) and commit the result; never edit the maps by hand")
}

/// The sidecar a built set records, or why it cannot be read.
fn recorded(out_dir: &Path) -> Result<Sidecar, String> {
    ludion_assets::read_typed(&out_dir.join(SIDECAR))
        .map_err(|e| e.to_string())
        .and_then(|text| serde_json::from_str::<Sidecar>(&text).map_err(|e| e.to_string()))
}

/// Runs `ludion texture check <recipe> [--out DIR] [--rules TOML] [--json]`.
pub fn run_check(recipe: &Path, out: Option<&Path>, rules: Option<&Path>, json: bool) -> ExitCode {
    let rules = match load_rules(rules) {
        Ok(rules) => rules,
        Err(diagnostics) => return fail(recipe, &diagnostics, json),
    };
    let out_dir = out.map_or_else(|| default_out(recipe), Path::to_path_buf);
    if let Err(diagnostic) = check_set(&out_dir) {
        return fail(recipe, &[diagnostic], json);
    }
    let sidecar_path = out_dir.join(SIDECAR);
    let recorded = recorded(&out_dir);
    let recorded = match recorded {
        Ok(recorded) => recorded,
        Err(why) => {
            let never = drift(
                &sidecar_path,
                &format!("never built: no readable provenance sidecar ({why})"),
            )
            .with_help(format!("run `ludion texture build {}`", path_text(recipe)));
            return fail(recipe, &[never], json);
        }
    };
    let size = recorded.size;
    let built = match evaluate_recipe(recipe, size, None, false) {
        Ok(built) => built,
        Err(diagnostics) => return fail(recipe, &diagnostics, json),
    };
    let sidecar = match sidecar_bytes(recipe, &out_dir, size, &built.set) {
        Ok(bytes) => bytes,
        Err(diagnostic) => return fail(recipe, &[diagnostic], json),
    };
    let mut expected = set_files(&built.set);
    expected.push((SIDECAR, sidecar.as_slice()));

    let mut drifted = Vec::new();
    for (name, bytes) in &expected {
        let path = out_dir.join(name);
        match std::fs::read(&path) {
            Ok(committed) if committed == *bytes => {}
            Ok(_) => drifted.push(drift(
                &path,
                "the committed file differs from what the recipe now builds",
            )),
            Err(error) => drifted.push(drift(
                &path,
                &format!("could not read the committed file to compare: {error}"),
            )),
        }
    }
    if let Ok(entries) = std::fs::read_dir(&out_dir) {
        let mut stray: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "png"))
            .filter(|p| {
                !expected
                    .iter()
                    .any(|(n, _)| p.file_name().is_some_and(|f| f == *n))
            })
            .collect();
        stray.sort();
        for path in stray {
            drifted.push(drift(&path, "the recipe does not build that file"));
        }
    }
    let (verdicts, mut diagnostics) = validate_maps(&built.maps, &rules, &recipe_file(recipe));
    let drift_lines: Vec<String> = drifted.iter().map(|d| d.message.clone()).collect();
    diagnostics.splice(0..0, drifted);
    let ok = !has_error(&diagnostics);

    if json {
        let fields = json!({
            "recipe": path_text(recipe),
            "out_dir": path_text(&out_dir),
            "size": size,
            "drift": drift_lines,
            "validators": verdicts,
        });
        print_json(&Value::Object(diagnostic::json_envelope(
            ok,
            fields,
            &diagnostics,
        )));
        diagnostic::report(recipe, &diagnostics);
        return if ok {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    if drift_lines.is_empty() {
        println!(
            "{}: up to date -> {} ({} files, {size}x{size})",
            path_text(recipe),
            path_text(&out_dir),
            expected.len()
        );
    }
    for verdict in &verdicts {
        println!("{}", verdict_line(verdict));
    }
    diagnostic::report(recipe, &diagnostics)
}

// --- seeds --------------------------------------------------------------------------------------

/// The most seeds one `seeds` run evaluates.
const MAX_SEEDS: usize = 256;

/// A validated, ordered list of root seeds.
#[derive(Clone, Debug)]
pub struct SeedList(pub Vec<u64>);

/// Parses `--seeds`: a half-open range `A..B` or a comma list `3,7,11`.
pub fn parse_seeds(text: &str) -> Result<SeedList, String> {
    let forms = "use a half-open range `A..B` (A < B) or a comma list `3,7,11`";
    let number = |t: &str| {
        t.trim()
            .parse::<u64>()
            .map_err(|_| format!("`{t}` is not a seed number; {forms}"))
    };
    let seeds: Vec<u64> = if let Some((a, b)) = text.split_once("..") {
        let (a, b) = (number(a)?, number(b)?);
        if a >= b {
            return Err(format!("the range `{text}` is empty; {forms}"));
        }
        if b - a > MAX_SEEDS as u64 {
            return Err(format!(
                "the range `{text}` holds more than {MAX_SEEDS} seeds"
            ));
        }
        (a..b).collect()
    } else {
        text.split(',').map(number).collect::<Result<_, _>>()?
    };
    if seeds.len() > MAX_SEEDS {
        return Err(format!("more than {MAX_SEEDS} seeds; {forms}"));
    }
    let mut sorted = seeds.clone();
    sorted.sort_unstable();
    if let Some(pair) = sorted.windows(2).find(|w| w[0] == w[1]) {
        return Err(format!("seed {} appears twice; {forms}", pair[0]));
    }
    Ok(SeedList(seeds))
}

fn failing_text(verdicts: &[&Verdict]) -> String {
    let parts: Vec<String> = verdicts
        .iter()
        .map(|v| {
            let bound = match (v.min, v.max) {
                (_, Some(max)) if v.value > max => format!("at most {max}"),
                (Some(min), _) => format!("at least {min}"),
                _ => String::new(),
            };
            format!("{} {:.4} ({bound})", v.name, v.value)
        })
        .collect();
    format!(
        "{} outside bounds \u{2014} {}",
        verdicts.len(),
        parts.join(", ")
    )
}

/// Runs `ludion texture seeds <recipe> [--seeds LIST] [--size N] [--rules TOML] [--json]`.
pub fn run_seeds(
    recipe: &Path,
    seeds: &[u64],
    size: Option<u32>,
    rules: Option<&Path>,
    json: bool,
) -> ExitCode {
    let rules = match load_rules(rules) {
        Ok(rules) => rules,
        Err(diagnostics) => return fail(recipe, &diagnostics, json),
    };
    let size = size
        .or_else(|| recorded(&default_out(recipe)).ok().map(|s| s.size))
        .unwrap_or(DEFAULT_SIZE);
    if let Err(diagnostics) = ludion_texgen::check_size(size) {
        return fail(recipe, &diagnostics, json);
    }
    let recipe_seed = match ludion_assets::read_typed(recipe) {
        Ok(text) => match ludion_texgen::parse(&text) {
            Ok(parsed) => parsed.seed,
            Err(diagnostics) => return fail(recipe, &diagnostics, json),
        },
        Err(e) => return fail(recipe, &[unread_recipe(recipe, &e)], json),
    };
    let file = recipe_file(recipe);
    let mut results = Vec::new();
    for &seed in seeds {
        let loaded = match load_recipe(recipe, Some(seed)) {
            Ok(loaded) => loaded,
            Err(diagnostics) => return fail(recipe, &diagnostics, json),
        };
        let maps = ludion_texgen::evaluate(&loaded, size, &mut |_, _| {});
        results.push((seed, validate_maps(&maps, &rules, &file).0));
    }
    let first_clean = results
        .iter()
        .find(|(_, verdicts)| verdicts.iter().all(|v| v.pass))
        .map(|(seed, _)| *seed);
    let mut diagnostics = Vec::new();
    if first_clean.is_none() {
        let list = seeds
            .iter()
            .map(u64::to_string)
            .collect::<Vec<_>>()
            .join(",");
        diagnostics.push(
            Diagnostic::new(
                code::TEXTURE_CHECK_WARNING,
                format!("no seed in {list} passes every validator"),
            )
            .with_help("try a wider `--seeds` range, or relax a bound with `--rules`"),
        );
    }
    if json {
        let entries: Vec<Value> = results
            .iter()
            .map(|(seed, verdicts)| {
                let failing: Vec<&str> = verdicts
                    .iter()
                    .filter(|v| !v.pass)
                    .map(|v| v.name)
                    .collect();
                json!({
                    "seed": seed,
                    "clean": failing.is_empty(),
                    "failing": failing,
                    "validators": verdicts,
                })
            })
            .collect();
        let fields = json!({
            "recipe": path_text(recipe),
            "size": size,
            "recipe_seed": recipe_seed,
            "first_clean": first_clean,
            "seeds": entries,
        });
        print_json(&Value::Object(diagnostic::json_envelope(
            true,
            fields,
            &diagnostics,
        )));
    } else {
        for (seed, verdicts) in &results {
            let failing: Vec<&Verdict> = verdicts.iter().filter(|v| !v.pass).collect();
            if failing.is_empty() {
                println!("seed {seed}: clean");
            } else {
                println!("seed {seed}: {}", failing_text(&failing));
            }
        }
        if let Some(seed) = first_clean {
            println!("first clean seed: {seed} (recipe seed: {recipe_seed})");
        }
    }
    diagnostic::report(recipe, &diagnostics)
}

// --- vendor -------------------------------------------------------------------------------------

/// Runs `ludion texture vendor <name> [dest] [--json]`.
pub fn run_vendor(name: &str, dest: Option<&Path>, json: bool) -> ExitCode {
    let bare = name.strip_prefix("std:").unwrap_or(name);
    let source = Path::new(name);
    let Some(text) = ludion_texgen::stdlib::get(bare) else {
        let help = match ludion_core::suggest::nearest(bare, ludion_texgen::stdlib::names()) {
            Some(near) => format!("did you mean `std:{near}`?"),
            None => format!(
                "the embedded recipes are: {}",
                ludion_texgen::stdlib::names()
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        };
        let unknown = Diagnostic::new(
            code::TEXTURE_GRAPH,
            format!("there is no embedded recipe `std:{bare}`"),
        )
        .with_help(help);
        return fail(source, &[unknown], json);
    };
    let dest = dest.map_or_else(
        || PathBuf::from(format!("{bare}{RECIPE_SUFFIX}")),
        Path::to_path_buf,
    );
    if let Err(error) = create_new_atomic(&dest, text) {
        // A regular file where a parent folder belongs reports `AlreadyExists` too; the target is
        // then absent and the failure is an ordinary write error.
        let exists = error.kind() == std::io::ErrorKind::AlreadyExists && dest.exists();
        let failure = if exists {
            io_error(format!(
                "`{}` already exists; vendor never overwrites",
                dest.display()
            ))
            .with_help("pick another destination or remove the file first")
        } else {
            io_error(format!("could not write `{}`: {error}", dest.display()))
        };
        return fail(source, &[failure], json);
    }
    if json {
        let fields = json!({ "name": format!("std:{bare}"), "dest": path_text(&dest) });
        print_json(&Value::Object(diagnostic::json_envelope(true, fields, &[])));
    } else {
        println!(
            "wrote {}; reference it as path: {} instead of std:{bare}",
            path_text(&dest),
            path_text(&dest)
        );
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(text: &str) -> Rules {
        toml::from_str(text).unwrap()
    }

    #[test]
    fn rule_resolution_is_default_then_base_then_recipe_override() {
        let r = rules(
            "seam_height = { max = 3.0 }\n\
             height_range = { min = 0.2, level = \"error\" }\n\
             [textures.\"wall.texture.yaml\"]\n\
             seam_height = { max = 9.0, level = \"error\" }\n",
        );
        let default = validate::default_rule("seam_height").unwrap();
        assert_eq!(default.max, Some(1.5));
        assert_eq!(r.rule("other.texture.yaml", "seam_height").max, Some(3.0));
        let wall = r.rule("wall.texture.yaml", "seam_height");
        assert_eq!((wall.max, wall.level), (Some(9.0), Level::Error));
        let height = r.rule("other.texture.yaml", "height_range");
        assert_eq!((height.min, height.level), (Some(0.2), Level::Error));
        assert_eq!(
            r.rule("x", "albedo_out_of_range"),
            validate::default_rule("albedo_out_of_range").unwrap()
        );
    }

    #[test]
    fn a_misspelled_rule_field_or_level_does_not_parse() {
        assert!(toml::from_str::<Rules>("seam_height = { mx = 1.0 }").is_err());
        assert!(toml::from_str::<Rules>("seam_height = { level = \"fatal\" }").is_err());
    }

    const FLAT: &str = "format: 1\nkind: texture\nsteps:\n  src:\n    op: constant\n    \
                        value: 0.5\noutputs:\n  base_color: src\n  roughness: src\n  height: src\n";

    fn no_adapter(_: &Path) -> Result<texture_preview::Rendered, Vec<Diagnostic>> {
        Ok(texture_preview::Rendered::NoAdapter("none".to_string()))
    }

    fn failing(_: &Path) -> Result<texture_preview::Rendered, Vec<Diagnostic>> {
        Err(vec![io_error("the renderer failed".to_string())])
    }

    #[test]
    fn a_render_that_makes_no_picture_does_not_list_one() {
        for (name, render) in [
            ("skipped", no_adapter as Renderer),
            ("failed", failing as Renderer),
        ] {
            let root =
                std::env::temp_dir().join(format!("ludion-preview-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();
            let recipe = root.join("t.texture.yaml");
            std::fs::write(&recipe, FLAT).unwrap();
            let art = root.join("art");
            let preview = Preview {
                dir: Some(&art),
                render: true,
            };
            let built = evaluate_recipe(&recipe, 16, None, true).unwrap();
            let out = default_out(&recipe);
            let sidecar = sidecar_bytes(&recipe, &out, 16, &built.set).unwrap();
            write_set(&out, &built.set, &sidecar, &[], &mut Vec::new()).unwrap();

            let folder = claim_preview(&recipe, &built, &out, preview).unwrap();
            let result = write_feedback(&recipe, &out, &built, preview, folder, render);
            assert_eq!(result.is_ok(), name == "skipped", "{name}");

            let text = std::fs::read(art.join(MARKER)).unwrap();
            let marker: Marker = serde_json::from_slice(&text).unwrap();
            assert!(marker.files.contains(texture_preview::SCENE_FILE), "{name}");
            assert!(marker.files.iter().all(|f| art.join(f).is_file()), "{name}");
            assert!(
                !marker.files.contains(texture_preview::IMAGE_FILE),
                "{name}"
            );

            std::fs::write(art.join(texture_preview::IMAGE_FILE), "mine").unwrap();
            let refused = claim_preview(&recipe, &built, &out, preview)
                .err()
                .expect("a hand-made picture is not replaced");
            assert_eq!(refused.code, code::CREATE_TARGET_EXISTS, "{name}");
            let _ = std::fs::remove_dir_all(&root);
        }
    }

    #[test]
    fn the_default_out_dir_is_the_recipe_stem() {
        assert_eq!(
            default_out(Path::new("tex/tiles.texture.yaml")),
            PathBuf::from("tex/tiles")
        );
    }
}
