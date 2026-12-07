//! A content-keyed disk cache of baked grids.
//!
//! The store holds `<key:016x>.heights` files; the key hashes the bake version, the document's
//! canonical text and the bytes of every height-affecting file, so any input change misses.

use std::path::Path;

use crate::bake::{Loaded, bake_loaded, load_files};
use crate::document::TerrainDocument;
use crate::grid::HeightGrid;
use ludion_core::atomic::write_atomic;
use ludion_core::diagnostics::Diagnostic;
use xxhash_rust::xxh3::Xxh3;

/// Bumped whenever the bake maths change, so stale cache files miss.
pub const BAKE_VERSION: u32 = 2;
/// The store's directory under a project root.
pub const DIR: &str = ".ludion/terrain";

/// The cache key of a document and the `(path, bytes)` of its height-affecting files.
pub fn key(doc: &TerrainDocument, files: &[(String, Vec<u8>)]) -> u64 {
    let mut hasher = Xxh3::new();
    hasher.update(&BAKE_VERSION.to_le_bytes());
    hasher.update(crate::emit(doc).as_bytes());
    for (path, bytes) in files {
        hasher.update(&(path.len() as u64).to_le_bytes());
        hasher.update(path.as_bytes());
        hasher.update(&(bytes.len() as u64).to_le_bytes());
        hasher.update(bytes);
    }
    hasher.digest()
}

/// What [`bake_cached`] returns.
#[derive(Clone, Debug, PartialEq)]
pub struct Baked {
    /// The height grid.
    pub grid: HeightGrid,
    /// The [`key`] the grid is stored under.
    pub key: u64,
    /// Whether the grid came from the store rather than a bake.
    pub hit: bool,
}

/// Whether a stored grid can stand in for a bake of `doc`.
fn usable(grid: &HeightGrid, doc: &TerrainDocument) -> bool {
    grid.size() == doc.size
        && grid.spacing().to_bits() == doc.spacing.to_bits()
        && grid.heights().iter().all(|h| h.is_finite())
}

/// [`bake`](crate::bake) through the cache in `store` (a directory, usually `<project>/` + [`DIR`]).
/// A hit costs one file read; a miss bakes from the bytes already read and stores the result. A
/// failed store write is not an error, and a cache file that is corrupt, of another size or spacing,
/// or holds a non-finite height is re-baked and replaced.
///
/// # Errors
/// As [`bake`](crate::bake).
pub fn bake_cached(
    doc: &TerrainDocument,
    read: &dyn Fn(&str) -> Result<Vec<u8>, String>,
    store: &Path,
) -> Result<Baked, Vec<Diagnostic>> {
    let found = crate::validate(doc);
    if !found.is_empty() {
        return Err(found);
    }
    let loaded = load_files(doc, read)?;
    let files: Vec<(String, Vec<u8>)> = loaded
        .iter()
        .map(|Loaded { path, bytes, .. }| (path.clone(), bytes.clone()))
        .collect();
    let key = key(doc, &files);
    let entry = store.join(format!("{key:016x}.heights"));
    if let Some(grid) = std::fs::read(&entry)
        .ok()
        .and_then(|bytes| HeightGrid::from_bytes(&bytes))
        && usable(&grid, doc)
    {
        return Ok(Baked {
            grid,
            key,
            hit: true,
        });
    }
    let grid = bake_loaded(doc, &loaded)?;
    let _ = write_atomic(&entry, grid.to_bytes());
    Ok(Baked {
        grid,
        key,
        hit: false,
    })
}
