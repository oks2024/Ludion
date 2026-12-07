//! The engine's seam behind the `Terrain` component: the [`TerrainGrids`] loader that reads a
//! `kind: terrain` document from the content root and bakes it through the cache under
//! `.ludion/terrain`.
//!
//! Installed beside the collider-mesh library at every world (re)build, never snapshotted or hashed.
//! A body remembers the cache key it was built from, so a restore beside an edited document, or an
//! edited file it reads, rebuilds it.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use ludion_assets::AssetRoot;
use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_physics::{CellSurfaces, TerrainGrid, TerrainGrids};
use ludion_terrain::TerrainDocument;

/// A library that bakes terrain documents named relative to `project_root`.
pub(crate) fn library(project_root: PathBuf) -> TerrainGrids {
    TerrainGrids::new(Box::new(move |source| load(&project_root, source)))
}

/// The document at `source`, parsed, with every file it names present, and its directory. A
/// document with several faults returns the first as the diagnostic, the rest as its `related`.
pub(crate) fn recipe(
    project_root: &Path,
    source: &str,
) -> Result<(TerrainDocument, PathBuf), Diagnostic> {
    let root = AssetRoot::content(project_root);
    let unavailable = |why: &str| {
        Diagnostic::new(
            code::TERRAIN_UNAVAILABLE,
            format!("could not read the terrain document `{source}`: {why}"),
        )
        .with_help("name a `kind: terrain` file relative to the content root")
    };
    let bytes = ludion_assets::load_bytes(root, source)
        .map_err(|cause| unavailable(&cause.message).with_related(cause))?
        .bytes;
    let text = std::str::from_utf8(&bytes).map_err(|_| unavailable("it is not UTF-8 text"))?;
    let doc = ludion_terrain::parse(text).map_err(|faults| fold(source, faults))?;
    let mut dir = ludion_assets::resolve(root, source)?;
    dir.pop();
    let climb = ludion_assets::project_climb(&dir);
    let missing = ludion_terrain::check_files(&doc, climb, &|file| dir.join(file).is_file());
    if !missing.is_empty() {
        return Err(fold(source, missing));
    }
    Ok((doc, dir))
}

fn load(project_root: &Path, source: &str) -> Result<TerrainGrid, Diagnostic> {
    let (doc, dir) = recipe(project_root, source)?;
    let read = |file: &str| {
        ludion_assets::load_bytes(AssetRoot::content(&dir), file)
            .map(|asset| asset.bytes)
            .map_err(|cause| cause.message)
    };
    let store = project_root.join(ludion_terrain::cache::DIR);
    let baked = ludion_terrain::cache::bake_cached(&doc, &read, &store)
        .map_err(|faults| fold(source, faults))?;
    let cells = ludion_terrain::surface_cells(&doc, &baked.weights);
    let cells = (!cells.names().is_empty()).then(|| {
        Arc::new(CellSurfaces {
            surfaces: cells.names().to_vec(),
            runs: cells.runs(),
        })
    });
    Ok(TerrainGrid {
        size: baked.grid.size(),
        spacing: baked.grid.spacing(),
        heights: baked.grid.into_heights(),
        hash: baked.key,
        cells,
    })
}

fn fold(source: &str, faults: Vec<Diagnostic>) -> Diagnostic {
    let mut faults = faults.into_iter();
    let first = faults.next().unwrap_or_else(|| {
        Diagnostic::new(
            code::TERRAIN_UNAVAILABLE,
            format!("`{source}` is not a valid terrain document"),
        )
    });
    faults.fold(first, Diagnostic::with_related)
}
