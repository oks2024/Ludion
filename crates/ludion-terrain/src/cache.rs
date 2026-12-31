//! A content-keyed disk cache of bakes.
//!
//! The store holds one `<key:016x>.bake` file per key, so a hit is all or nothing: the magic
//! `LTBK`, then the heights, the weights and the far grid (empty without a `far:` block), each
//! behind its `u64` little-endian length. The key hashes the bake version, the document's canonical
//! text and the bytes of every file the bake reads, so any input change misses.

use std::path::Path;

use crate::bake::{Frame, Loaded, bake_walkable, load_files, load_pictures};
use crate::document::TerrainDocument;
use crate::far::{FarGrid, far_size};
use crate::grid::HeightGrid;
use crate::layers::{LayerWeights, evaluate, layer_env};
use ludion_core::atomic::write_atomic;
use ludion_core::diagnostics::Diagnostic;
use std::sync::atomic::{AtomicBool, Ordering};
use xxhash_rust::xxh3::Xxh3;

/// Bumped whenever the bake maths or the stored layout change, so stale cache files miss.
pub const BAKE_VERSION: u32 = 3;
/// The store's directory under a project root.
pub const DIR: &str = ".ludion/terrain";
const MAGIC: &[u8; 4] = b"LTBK";

/// The cache key of a document and the `(path, bytes)` of the files its bake reads.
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
    /// The layer weights at the grid's points.
    pub weights: LayerWeights,
    /// The far grid, when the document has a `far:` block.
    pub far: Option<FarGrid>,
    /// The [`key`] the bake is stored under.
    pub key: u64,
    /// Whether the bake came from the store.
    pub hit: bool,
}

pub(crate) fn put_section(out: &mut Vec<u8>, section: &[u8]) {
    out.extend((section.len() as u64).to_le_bytes());
    out.extend(section);
}

pub(crate) fn take_section<'a>(rest: &mut &'a [u8]) -> Option<&'a [u8]> {
    let (len, tail) = rest.split_first_chunk::<8>()?;
    let len = usize::try_from(u64::from_le_bytes(*len)).ok()?;
    let (section, tail) = tail.split_at_checked(len)?;
    *rest = tail;
    Some(section)
}

fn encode(grid: &HeightGrid, weights: &LayerWeights, far: Option<&FarGrid>) -> Vec<u8> {
    let mut out = MAGIC.to_vec();
    put_section(&mut out, &grid.to_bytes());
    put_section(&mut out, &weights.to_bytes());
    put_section(&mut out, &far.map(FarGrid::to_bytes).unwrap_or_default());
    out
}

/// The file name of the store entry for a bake `key`.
pub fn entry_name(key: u64) -> String {
    format!("{key:016x}.bake")
}

/// Writes `baked` into `store` as the entry [`bake_cached`] looks up for its key, and returns the
/// entry's path. An export uses this to ship a bake beside the content it was made from.
///
/// # Errors
/// The store directory or the entry could not be written.
pub fn store_entry(baked: &Baked, store: &Path) -> std::io::Result<std::path::PathBuf> {
    let entry = store.join(entry_name(baked.key));
    write_atomic(
        &entry,
        encode(&baked.grid, &baked.weights, baked.far.as_ref()),
    )?;
    Ok(entry)
}

fn decode(bytes: &[u8]) -> Option<(HeightGrid, LayerWeights, Option<FarGrid>)> {
    let mut rest = bytes.strip_prefix(MAGIC)?;
    let grid = HeightGrid::from_bytes(take_section(&mut rest)?)?;
    let weights = LayerWeights::from_bytes(take_section(&mut rest)?)?;
    let far = match take_section(&mut rest)? {
        [] => None,
        section => Some(FarGrid::from_bytes(section)?),
    };
    rest.is_empty().then_some((grid, weights, far))
}

/// Whether a stored grid has the shape a bake would give it, and finite heights.
fn grid_fits(grid: &HeightGrid, size: [u32; 2], spacing: f32) -> bool {
    grid.size() == size
        && grid.spacing().to_bits() == spacing.to_bits()
        && grid.heights().iter().all(|h| h.is_finite())
}

/// Whether a stored bake can stand in for a bake of `doc`.
fn usable(
    (grid, weights, far): &(HeightGrid, LayerWeights, Option<FarGrid>),
    doc: &TerrainDocument,
) -> bool {
    let fits = |w: &LayerWeights, size| w.size() == size && w.layers() == doc.layers.len();
    grid_fits(grid, doc.size, doc.spacing)
        && fits(weights, doc.size)
        && match (&doc.far, far) {
            (None, None) => true,
            (Some(ring), Some(far)) => {
                let size = far_size(doc, ring);
                grid_fits(far.heights(), size, ring.spacing) && fits(far.weights(), size)
            }
            _ => false,
        }
}

/// [`bake`](crate::bake), [`bake_layers`](crate::bake_layers) and [`bake_far`](crate::bake_far)
/// through the cache in `store` (a directory, usually `<project>/` + [`DIR`]). A hit costs one read
/// per input file and one of the entry; a miss bakes from the bytes already read and stores the
/// result. A failed store write is not an error, and an entry that is corrupt, of another shape or
/// holds a non-finite height is re-baked and replaced.
///
/// # Errors
/// As [`bake_far`](crate::bake_far).
pub fn bake_cached(
    doc: &TerrainDocument,
    read: &dyn Fn(&str) -> Result<Vec<u8>, String>,
    store: &Path,
) -> Result<Baked, Vec<Diagnostic>> {
    bake_with(doc, read, Some(store))
}

/// [`bake_cached`] with no store: nothing is looked up and nothing is written.
///
/// # Errors
/// As [`bake_far`](crate::bake_far).
///
/// # Example
/// ```
/// let doc = ludion_terrain::parse(
///     "format: 1\nkind: terrain\nsize:\n  - 9\n  - 9\nspacing: 1.0\n",
/// )
/// .unwrap();
/// let baked = ludion_terrain::cache::bake_unstored(&doc, &|_| Err("no files".into())).unwrap();
/// assert!(!baked.hit);
/// ```
pub fn bake_unstored(
    doc: &TerrainDocument,
    read: &dyn Fn(&str) -> Result<Vec<u8>, String>,
) -> Result<Baked, Vec<Diagnostic>> {
    bake_with(doc, read, None)
}

static STORE_UNWRITTEN: AtomicBool = AtomicBool::new(false);

/// Makes every later [`bake_cached`] of this process leave its store as it is: stored bakes are
/// still read, and a miss bakes without storing the result. A host that may write nothing but its
/// own output calls it at startup.
///
/// # Example
/// ```
/// ludion_terrain::cache::keep_store_unwritten();
/// ```
pub fn keep_store_unwritten() {
    STORE_UNWRITTEN.store(true, Ordering::Relaxed);
}

fn bake_with(
    doc: &TerrainDocument,
    read: &dyn Fn(&str) -> Result<Vec<u8>, String>,
    store: Option<&Path>,
) -> Result<Baked, Vec<Diagnostic>> {
    let found = crate::validate(doc);
    if !found.is_empty() {
        return Err(found);
    }
    let loaded = load_files(doc, read, true)?;
    let files: Vec<(String, Vec<u8>)> = loaded
        .iter()
        .map(|Loaded { path, bytes, .. }| (path.clone(), bytes.clone()))
        .collect();
    let key = key(doc, &files);
    let entry = store.map(|store| store.join(entry_name(key)));
    let kept = entry.as_ref().and_then(|entry| std::fs::read(entry).ok());
    if let Some(stored) = kept.and_then(|bytes| decode(&bytes))
        && usable(&stored, doc)
    {
        let (grid, weights, far) = stored;
        return Ok(Baked {
            grid,
            weights,
            far,
            key,
            hit: true,
        });
    }
    let pics = load_pictures(&loaded)?;
    let grid = bake_walkable(doc, &pics)?;
    let weights = evaluate(&layer_env(doc, &pics, &grid, Frame::Walkable), &grid);
    let far = doc
        .far
        .as_ref()
        .map(|ring| crate::far::build(doc, ring, &pics, &grid))
        .transpose()?;
    if let Some(entry) = entry
        && !STORE_UNWRITTEN.load(Ordering::Relaxed)
    {
        let _ = write_atomic(&entry, encode(&grid, &weights, far.as_ref()));
    }
    Ok(Baked {
        grid,
        weights,
        far,
        key,
        hit: false,
    })
}
