//! The `kind: terrain` document for Ludion: a height-grid recipe of named paths, height steps,
//! ground layers, scatter and a far ring, as typed Rust.
//!
//! [`parse`] reads and validates a document, [`emit`] writes it in canonical form (field order from
//! the schema, floats as shortest round-trip), [`schema`] is its JSON Schema, [`validate()`] the
//! semantic checks, and [`check_files`] the referenced-file check. The crate reads no file: the
//! caller supplies the existence test. [`TerrainDocument::files`] lists every file the document
//! names, in document order. [`bake`] evaluates the `heights` steps into a [`HeightGrid`],
//! bit-identical on every platform and thread count. On top of that grid, [`bake_layers`] gives the
//! ground layers' weights per point and [`surface_cells`] one physics surface per cell;
//! [`bake_far`] gives the coarse [`FarGrid`] of the `far:` ring. [`cache`] keeps all three on disk.
//! [`water_depths`] gives the depth of the paths' water over the baked bed. [`sample_point`] reads
//! every one of them at a single point and [`stats`] summarises a bake.
//!
//! # Example
//! ```
//! let text = "format: 1
//! kind: terrain
//! size:
//!   - 129
//!   - 129
//! spacing: 0.5
//! heights:
//!   - op: noise
//!     type: smooth
//!     scale: 32.0
//!     height: 6.0
//! ";
//! let doc = ludion_terrain::parse(text).unwrap();
//! assert_eq!(doc.size, [129, 129]);
//! assert_eq!(doc.extent(), [64.0, 64.0]);
//! assert_eq!(ludion_terrain::emit(&doc), text);
//!
//! let grid = ludion_terrain::bake(&doc, &|_| Err("no files".into())).unwrap();
//! assert_eq!(grid.size(), [129, 129]);
//! assert!(grid.sample(0.0, 0.0).is_some());
//! assert!(grid.sample(40.0, 0.0).is_none());
//! ```

#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod bake;
pub mod cache;
pub mod document;
mod far;
pub mod files;
mod grid;
mod layers;
mod mask;
mod noise;
mod path;
mod sample;
pub mod validate;
mod water;

pub use crate::bake::bake;
pub use crate::document::*;
pub use crate::far::{FarGrid, bake_far};
pub use crate::files::{FileRef, check_files};
pub use crate::grid::HeightGrid;
pub use crate::layers::{LayerWeights, SurfaceCells, bake_layers, surface_cells};
pub use crate::sample::{PointSample, SLOPE_BANDS, TerrainStats, sample_point, stats};
pub use crate::validate::validate;
pub use crate::water::water_depths;

use ludion_core::diagnostics::Diagnostic;

/// The JSON Schema of a `kind: terrain` document.
pub fn schema() -> serde_json::Value {
    serde_json::to_value(schemars::schema_for!(TerrainDocument))
        .expect("a schema serializes to JSON")
}

/// Parses and validates a `kind: terrain` document.
///
/// # Errors
/// `L1119`/`L1120` and the strict-YAML codes for shape, or every [`validate()`] diagnostic
/// (`L1774`–`L1777`) for a document that parses but does not hang together.
pub fn parse(text: &str) -> Result<TerrainDocument, Vec<Diagnostic>> {
    if let Ok(raw) = ludion_scene::check_doc(text, KIND, &serde_json::json!({})) {
        let found = enum_values(&raw);
        if !found.is_empty() {
            return Err(found);
        }
    }
    let doc: TerrainDocument = ludion_scene::parse_doc(text, KIND)?;
    let found = validate(&doc);
    if found.is_empty() {
        Ok(doc)
    } else {
        Err(found)
    }
}

const OPS: [&str; 8] = [
    "noise", "image", "stamp", "pad", "path", "smooth", "clamp", "relax",
];

/// Reports a misspelled `op`, `type`, `profile` or `projection` at its own pointer with the valid
/// values; the schema's `oneOf` match names only the branch that came closest.
fn enum_values(raw: &serde_json::Value) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let mut check = |value: Option<&serde_json::Value>, valid: &[&str], pointer: String| {
        let Some(text) = value.and_then(serde_json::Value::as_str) else {
            return;
        };
        if valid.contains(&text) {
            return;
        }
        let help = match ludion_core::suggest::nearest(text, valid.iter().copied()) {
            Some(near) => format!("did you mean `{near}`? valid: {}", valid.join(", ")),
            None => format!("valid: {}", valid.join(", ")),
        };
        out.push(
            Diagnostic::new(
                ludion_core::codes::code::DOC_SCHEMA_MISMATCH,
                format!("`{text}` is not a valid value here"),
            )
            .with_path(pointer)
            .with_help(help),
        );
    };
    let list = |key: &str| {
        raw.get(key)
            .and_then(serde_json::Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default()
    };
    for (i, step) in list("heights").iter().enumerate() {
        check(step.get("op"), &OPS, format!("/heights/{i}/op"));
        if step.get("op").and_then(serde_json::Value::as_str) == Some("noise") {
            check(
                step.get("type"),
                &["smooth", "ridged"],
                format!("/heights/{i}/type"),
            );
        }
        if step.get("op").and_then(serde_json::Value::as_str) == Some("path") {
            check(
                step.get("mode"),
                &["cut", "raise"],
                format!("/heights/{i}/mode"),
            );
        }
    }
    for (i, path) in list("paths").iter().enumerate() {
        check(
            path.get("profile"),
            &["flat", "round", "v"],
            format!("/paths/{i}/profile"),
        );
    }
    for (i, layer) in list("layers").iter().enumerate() {
        check(
            layer.get("projection"),
            &["top", "triplanar"],
            format!("/layers/{i}/projection"),
        );
    }
    out
}

/// Writes `doc` in canonical form.
pub fn emit(doc: &TerrainDocument) -> String {
    let value = serde_json::to_value(doc).expect("a terrain document serializes to JSON");
    ludion_scene::emit_doc(KIND, &value, &schema())
}

/// Checks a document without keeping it; the check the `kind: terrain` row of
/// [`ludion_scene::KINDS`] names.
///
/// # Errors
/// As [`parse`].
pub fn check(text: &str) -> Result<(), Vec<Diagnostic>> {
    parse(text).map(drop)
}
