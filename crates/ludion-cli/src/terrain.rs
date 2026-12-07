//! Implementation of `ludion terrain check`.
//!
//! `check` parses and validates a `kind: terrain` recipe, verifies the files it names, bakes the
//! height grid (through the project's `.ludion/terrain` cache unless `--no-cache`) and reports the
//! grid's size, extent, spacing and height range with the bake time. Files resolve relative to the
//! recipe's directory.

use std::path::Path;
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
    diagnostic::report(recipe, diagnostics);
    if json {
        let fields = json!({ "recipe": path_text(recipe) });
        println!(
            "{}",
            Value::Object(diagnostic::json_envelope(false, fields, diagnostics))
        );
    }
    ExitCode::FAILURE
}

/// Runs `ludion terrain check <recipe> [--json] [--no-cache]`.
pub fn run_check(recipe: &Path, json: bool, no_cache: bool) -> ExitCode {
    let source = match std::fs::read_to_string(recipe) {
        Ok(source) => source,
        Err(error) => {
            let diagnostic = Diagnostic::new(
                code::SCENE_IO,
                format!("could not read `{}`: {error}", recipe.display()),
            )
            .with_help("check the path (relative to the current directory) and permissions");
            return fail(recipe, &[diagnostic], json);
        }
    };
    let doc = match ludion_terrain::parse(&source) {
        Ok(doc) => doc,
        Err(diagnostics) => return fail(recipe, &diagnostics, json),
    };
    let dir = recipe
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let climb = ludion_assets::project_climb(dir);
    let missing = ludion_terrain::check_files(&doc, climb, &|file| dir.join(file).is_file());
    if !missing.is_empty() {
        return fail(recipe, &missing, json);
    }

    // Folded as `check_files` folds it, so what exists there is what is read here.
    let read = |file: &str| {
        std::fs::read(dir.join(ludion_core::paths::normalize(file)))
            .map_err(|error| error.to_string())
    };
    let store = ludion_assets::project_root(dir)
        .map_or_else(|| dir.to_path_buf(), |(root, _)| root)
        .join(ludion_terrain::cache::DIR);
    let started = Stopwatch::start();
    let baked = if no_cache {
        ludion_terrain::bake(&doc, &read).map(|grid| (grid, "off"))
    } else {
        ludion_terrain::cache::bake_cached(&doc, &read, &store)
            .map(|baked| (baked.grid, if baked.hit { "hit" } else { "miss" }))
    };
    let bake_ms = started.elapsed_ms();
    let (grid, cache) = match baked {
        Ok(baked) => baked,
        Err(diagnostics) => return fail(recipe, &diagnostics, json),
    };

    let [width, depth] = grid.size();
    let [extent_x, extent_z] = grid.extent();
    let [low, high] = grid.range();
    if json {
        let fields = json!({
            "recipe": path_text(recipe),
            "size": [width, depth],
            "spacing": grid.spacing(),
            "extent": [extent_x, extent_z],
            "height_range": [low, high],
            "bake_ms": bake_ms,
            "cache": cache,
        });
        println!(
            "{}",
            Value::Object(diagnostic::json_envelope(true, fields, &[]))
        );
    } else {
        println!(
            "OK ({width}x{depth} points, spacing {}, extent {extent_x}x{extent_z} m, heights {low:.2}..{high:.2} m, bake {bake_ms:.1} ms, cache {cache})",
            grid.spacing()
        );
    }
    ExitCode::SUCCESS
}
