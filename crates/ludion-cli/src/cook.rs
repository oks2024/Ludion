//! The cook stage of `ludion sync`: compresses every PNG map a `*.mesh.yaml` or `*.terrain.yaml`
//! under a root references into a KTX2 file of `<project>/.ludion/cooked/<target>/<key>.ktx2`,
//! `<key>` being [`ludion_assets::cooked::cook_key`] over the source's hash and the cook settings. A
//! terrain layer's base-colour map cooks as a mesh's does; its normal, metallic-roughness and
//! occlusion maps cook as one packed [surface map](ludion_assets::terrain_surface), whose source
//! hash is [`surface_hash`].
//!
//! The stage is incremental by key (a file already in the store is reused, so a changed source, cap
//! or cooker is a new key and a new file) and parallel through `ludion_core::par` (the store is
//! byte-identical at any thread count). Afterwards every store entry no live document references is
//! deleted: the store is the sync's alone, and `write_atomic` temp debris from a killed run goes
//! with it.
//!
//! Two inputs feed the stage. An `[[import]]` tree's meshes (`<to>/<stem>/`) cook under the table's
//! `max_texture_size`; a `[cook] roots` directory is walked for every `*.mesh.yaml` and
//! `*.terrain.yaml` below it (dot entries skipped) and cooks uncapped. A tree is not searched for
//! terrain recipes, which no import writes. A map that leaves its directory is skipped: quietly for
//! a tree, with one `L1325` warning for a root. A surface with any map outside its root is not
//! packed at all.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

use ludion_assets::cooked::{ColorSpace, CookSettings, CookTarget, cook_key, cooked_file_name};
use ludion_assets::import_sync::collect_files;
use ludion_assets::terrain_surface::{pack_surface, surface_hash};
use ludion_assets::{Image, content_hash, decode_png};
use ludion_core::atomic::write_atomic;
use ludion_core::codes::code::{
    COOK_ENCODE_FAILED, COOK_MAP_LEAVES_ROOT, COOK_ROOT_INVALID, IMPORT_OUTPUT_IO,
};
use ludion_core::diagnostics::Diagnostic;
use ludion_scene::{AlphaMode, MeshTextures, parse_mesh};
use ludion_terrain::LayerTexture;

use crate::sync::io_failure;

/// The store's location under the project root.
const STORE: &str = ".ludion/cooked";

/// What the caller asks of the stage beyond the manifest.
pub(crate) struct CookRequest {
    /// `false` skips the stage and its GC (`--no-cook`).
    pub enabled: bool,
    /// Targets to cook besides the manifest's.
    pub extra_targets: Vec<CookTarget>,
}

impl Default for CookRequest {
    fn default() -> Self {
        CookRequest {
            enabled: true,
            extra_targets: Vec::new(),
        }
    }
}

/// One map that did not cook.
#[derive(Debug)]
pub(crate) struct CookFailure {
    /// The map, the terrain layer or the document that failed: project-relative with `/` separators.
    pub map: String,
    /// The target it failed for; `all` when the failure does not depend on one.
    pub target: &'static str,
    pub diagnostics: Vec<Diagnostic>,
}

/// What one cook did. Counts are unique keys summed over the targets.
#[derive(Debug, Default)]
pub(crate) struct CookOutcome {
    pub cooked: usize,
    pub reused: usize,
    pub failed: Vec<CookFailure>,
    /// The bytes left in the cooked target directories.
    pub store_bytes: u64,
    /// Findings that do not fail the run: the one `L1325` when a root's document names a map outside it.
    pub warnings: Vec<Diagnostic>,
}

/// One `[[import]]` table's derived tree.
pub(crate) struct CookTree {
    /// The absolute derived root.
    pub to: PathBuf,
    /// The stems the table found: each `<to>/<stem>/` is walked for meshes.
    pub stems: Vec<String>,
    pub max_texture_size: Option<u32>,
}

impl CookTree {
    /// A tree whose stems are every non-dot subdirectory of `to`, sorted: what a sync left there.
    pub(crate) fn whole(to: PathBuf, max_texture_size: Option<u32>) -> std::io::Result<CookTree> {
        let mut stems = Vec::new();
        if to.is_dir() {
            for entry in to.read_dir()? {
                let entry = entry?;
                let name = entry.file_name().to_string_lossy().into_owned();
                if !name.starts_with('.') && entry.path().is_dir() {
                    stems.push(name);
                }
            }
        }
        stems.sort();
        Ok(CookTree {
            to,
            stems,
            max_texture_size,
        })
    }
}

/// A mesh document to read.
struct MeshFile {
    path: PathBuf,
    /// The stem directory the mesh and its maps must stay inside.
    stem_dir: PathBuf,
    max_texture_size: Option<u32>,
    /// A `[cook] roots` mesh: a map it names outside the root is reported, not skipped quietly.
    reports_leaving: bool,
}

/// The files one store entry is made from.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum MapSource {
    Png(PathBuf),
    /// A terrain layer's surface map; at least one slot is present.
    Surface {
        normal: Option<PathBuf>,
        metallic_roughness: Option<PathBuf>,
        occlusion: Option<PathBuf>,
    },
}

impl MapSource {
    /// The PNGs it reads, in slot order.
    fn pngs(&self) -> impl Iterator<Item = &Path> {
        let slots = match self {
            MapSource::Png(png) => [Some(png), None, None],
            MapSource::Surface {
                normal,
                metallic_roughness,
                occlusion,
            } => [
                normal.as_ref(),
                metallic_roughness.as_ref(),
                occlusion.as_ref(),
            ],
        };
        slots.into_iter().flatten().map(PathBuf::as_path)
    }

    /// The hash its key is made from; `None` when a PNG of it was not read.
    fn hash(&self, hashes: &BTreeMap<PathBuf, u64>) -> Option<u64> {
        match self {
            MapSource::Png(png) => hashes.get(png).copied(),
            MapSource::Surface {
                normal,
                metallic_roughness,
                occlusion,
            } => {
                let slot = |png: &Option<PathBuf>| match png {
                    Some(png) => hashes.get(png).map(|&hash| Some(hash)),
                    None => Some(None),
                };
                Some(surface_hash(
                    slot(normal)?,
                    slot(metallic_roughness)?,
                    slot(occlusion)?,
                ))
            }
        }
    }
}

/// One map in one colour role, before the target is chosen.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct MapUse {
    source: MapSource,
    srgb: bool,
    max_texture_size: Option<u32>,
    /// `f32::to_bits` of the `alpha_mode: mask` cutoff, on the base-colour map only.
    alpha_cutoff: Option<u32>,
}

/// One store entry to produce.
struct Unit {
    map: MapUse,
    hash: u64,
}

/// The maps a mesh document names, in their colour role: colour maps are sRGB, data maps linear.
/// Only the base-colour map carries the mesh's mask cutoff, as `f32::to_bits`.
fn roles(textures: &MeshTextures, alpha_mode: AlphaMode) -> Vec<(ColorSpace, &str, Option<u32>)> {
    let cutoff = match alpha_mode {
        AlphaMode::Opaque | AlphaMode::Blend => None,
        AlphaMode::Mask { cutoff } => Some((cutoff as f32).to_bits()),
    };
    [
        (ColorSpace::Srgb, &textures.base_color, cutoff),
        (ColorSpace::Linear, &textures.metallic_roughness, None),
        (ColorSpace::Linear, &textures.normal, None),
        (ColorSpace::Linear, &textures.occlusion, None),
        (ColorSpace::Srgb, &textures.emissive, None),
    ]
    .into_iter()
    .filter_map(|(space, map, cutoff)| map.as_ref().map(|map| (space, map.path.as_str(), cutoff)))
    .collect()
}

/// `reference` resolved against the directory of `mesh` (any document), lexically, relative to `stem_dir`; `None`
/// when it is absolute or climbs out of `stem_dir`.
fn resolve_map(stem_dir: &Path, mesh: &Path, reference: &str) -> Option<PathBuf> {
    let mut parts: Vec<std::ffi::OsString> = mesh
        .strip_prefix(stem_dir)
        .ok()?
        .parent()?
        .components()
        .map(|part| part.as_os_str().to_owned())
        .collect();
    for part in Path::new(reference).components() {
        match part {
            Component::Normal(name) => parts.push(name.to_owned()),
            Component::CurDir => {}
            Component::ParentDir => {
                parts.pop()?;
            }
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    (!parts.is_empty()).then(|| stem_dir.join(parts.iter().collect::<PathBuf>()))
}

/// [`resolve_map`] under a `[cook] roots` directory, which also leaves out a map behind a dot
/// segment: the walk never enters one.
fn resolve_root_map(root_dir: &Path, document: &Path, reference: &str) -> Option<PathBuf> {
    resolve_map(root_dir, document, reference).filter(|png| {
        png.strip_prefix(root_dir).is_ok_and(|below| {
            below
                .components()
                .all(|part| !part.as_os_str().to_string_lossy().starts_with('.'))
        })
    })
}

/// `path` project-relative with `/` separators.
fn display(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

fn failure(map: String, target: &'static str, diagnostic: Diagnostic) -> CookFailure {
    CookFailure {
        map,
        target,
        diagnostics: vec![diagnostic],
    }
}

/// A root document and a map reference of it that the cook leaves out, project-relative.
type Left = (String, String);

/// What the trees' and roots' documents reference, hashed.
struct Scan {
    uses: BTreeSet<MapUse>,
    hashes: BTreeMap<PathBuf, u64>,
    /// The first terrain layer naming each surface, as `<recipe>#/layers/<n>/material`.
    layers: BTreeMap<MapSource, String>,
    /// `false` when a document or PNG could not be read, so the referenced set is not the whole truth.
    complete: bool,
    failed: Vec<CookFailure>,
    /// The references of root documents that leave their root, sorted.
    left: Vec<Left>,
}

/// Every `*.mesh.yaml` and `*.terrain.yaml` under `dir`, recursively. Entries whose name starts with `.` are skipped and
/// other files ignored; a symbolic link or junction is `InvalidInput`, as in `collect_files`.
fn collect_documents(dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in dir.read_dir()? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let kind = entry.file_type()?;
        if kind.is_symlink() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!(
                    "`{}` is a symbolic link or junction",
                    entry.path().display()
                ),
            ));
        }
        if kind.is_dir() {
            collect_documents(&entry.path(), out)?;
        } else if kind.is_file()
            && (name.ends_with(".mesh.yaml") || name.ends_with(".terrain.yaml"))
        {
            out.push(entry.path());
        }
    }
    Ok(())
}

/// What stands at `path`, reached from `root` without following a link.
pub(crate) enum Walked {
    /// The first link on the way, `path` itself included.
    Link(PathBuf),
    /// Some part does not exist.
    Missing,
    Present(std::fs::Metadata),
}

/// Walks the parts of `path` below `root`, stopping at the first link or missing part. `Err` names
/// the part that could not be read.
pub(crate) fn walk_links(root: &Path, path: &Path) -> Result<Walked, (PathBuf, std::io::Error)> {
    let mut walked = root.to_path_buf();
    let mut found = None;
    for part in path.strip_prefix(root).unwrap_or(path).components() {
        walked.push(part);
        match std::fs::symlink_metadata(&walked) {
            Ok(meta) if meta.file_type().is_symlink() => return Ok(Walked::Link(walked)),
            Ok(meta) => found = Some(meta),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Walked::Missing);
            }
            Err(error) => return Err((walked, error)),
        }
    }
    Ok(found.map_or(Walked::Missing, Walked::Present))
}

/// Refuses `[cook] roots` the walk cannot trust: absent, not a directory, or behind a symbolic link
/// or junction. `roots` are absolute and below `root`. An absent root is never read as an empty
/// one, which would sweep its maps.
pub(crate) fn check_roots(root: &Path, roots: &[PathBuf]) -> Vec<Diagnostic> {
    let invalid = |root_path: &Path, why: &str, help: &str| {
        Diagnostic::new(
            COOK_ROOT_INVALID,
            format!("`[cook] roots` entry `{}` {why}", display(root, root_path)),
        )
        .with_help(help.to_string())
    };
    let mut found = Vec::new();
    for path in roots {
        match walk_links(root, path) {
            Ok(Walked::Link(link)) => found.push(invalid(
                path,
                &format!("passes through the link `{}`", display(root, &link)),
                "replace the link with the real directory",
            )),
            Ok(Walked::Present(meta)) if !meta.is_dir() => found.push(invalid(
                path,
                "is not a directory",
                "point the root at a directory, or drop it from `[cook] roots`",
            )),
            Ok(Walked::Present(_)) => {}
            Ok(Walked::Missing) => found.push(invalid(
                path,
                "does not exist",
                "run the import that writes it, or drop the root from `[cook] roots`",
            )),
            Err((part, error)) => found.push(io_failure("read", &part, &error)),
        }
    }
    found
}

/// Walks the trees' and roots' documents and hashes every map they reference.
fn scan(root: &Path, trees: &[CookTree], roots: &[PathBuf]) -> Scan {
    let mut complete = true;
    let mut failed: Vec<CookFailure> = Vec::new();

    let mut meshes: Vec<MeshFile> = Vec::new();
    // Each terrain recipe with its root.
    let mut recipes: Vec<(PathBuf, &Path)> = Vec::new();
    for tree in trees {
        for stem in &tree.stems {
            let stem_dir = tree.to.join(stem);
            let mut files = Vec::new();
            if stem_dir.is_dir()
                && let Err(error) = collect_files(&stem_dir, &stem_dir, &mut files)
            {
                complete = false;
                failed.push(failure(
                    display(root, &stem_dir),
                    "all",
                    io_failure("read", &stem_dir, &error),
                ));
                continue;
            }
            files.sort();
            meshes.extend(
                files
                    .iter()
                    .filter(|file| file.ends_with(".mesh.yaml"))
                    .map(|file| MeshFile {
                        path: stem_dir.join(file),
                        stem_dir: stem_dir.clone(),
                        max_texture_size: tree.max_texture_size,
                        reports_leaving: false,
                    }),
            );
        }
    }
    for dir in roots {
        let mut files = Vec::new();
        if let Err(error) = collect_documents(dir, &mut files) {
            complete = false;
            let diagnostic = if error.kind() == std::io::ErrorKind::InvalidInput {
                Diagnostic::new(COOK_ROOT_INVALID, error.to_string())
                    .with_help("replace the link with the real files, or drop the root")
            } else {
                io_failure("read", dir, &error)
            };
            failed.push(failure(display(root, dir), "all", diagnostic));
            continue;
        }
        files.sort();
        for path in files {
            if path.to_string_lossy().ends_with(".terrain.yaml") {
                recipes.push((path, dir));
            } else {
                meshes.push(MeshFile {
                    path,
                    stem_dir: dir.clone(),
                    max_texture_size: None,
                    reports_leaving: true,
                });
            }
        }
    }

    let mut parsed = ludion_core::par::par_map_chunks(&meshes, 1, |_, chunk| read_mesh(&chunk[0]));
    parsed.extend(ludion_core::par::par_map_chunks(&recipes, 1, |_, chunk| {
        read_terrain(&chunk[0].0, chunk[0].1)
    }));
    let mut uses: BTreeSet<MapUse> = BTreeSet::new();
    let mut layers: BTreeMap<MapSource, String> = BTreeMap::new();
    let mut left: Vec<Left> = Vec::new();
    for result in parsed {
        match result {
            Ok(found) => {
                uses.extend(found.uses);
                for (surface, recipe, layer) in found.surfaces {
                    layers.entry(surface).or_insert_with(|| {
                        format!("{}#/layers/{layer}/material", display(root, &recipe))
                    });
                }
                left.extend(
                    found
                        .left
                        .into_iter()
                        .map(|(document, reference)| (display(root, &document), reference)),
                );
            }
            Err((path, diagnostics)) => {
                complete = false;
                failed.push(CookFailure {
                    map: display(root, &path),
                    target: "all",
                    diagnostics,
                });
            }
        }
    }

    let pngs: Vec<&Path> = uses
        .iter()
        .flat_map(|map| map.source.pngs())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let hashed = ludion_core::par::par_map_chunks(&pngs, 1, |_, chunk| {
        std::fs::read(chunk[0]).map(|bytes| content_hash(&bytes))
    });
    let mut hashes: BTreeMap<PathBuf, u64> = BTreeMap::new();
    for (png, result) in pngs.iter().zip(hashed) {
        match result {
            Ok(hash) => {
                hashes.insert(png.to_path_buf(), hash);
            }
            Err(error) => {
                complete = false;
                failed.push(failure(
                    display(root, png),
                    "all",
                    io_failure("read", png, &error),
                ));
            }
        }
    }
    left.sort();
    left.dedup();
    Scan {
        uses,
        hashes,
        layers,
        complete,
        failed,
        left,
    }
}

/// The store entries `target` needs, by key.
fn units(scan: &Scan, target: CookTarget) -> BTreeMap<u64, Unit> {
    let mut units: BTreeMap<u64, Unit> = BTreeMap::new();
    for map in &scan.uses {
        let Some(hash) = map.source.hash(&scan.hashes) else {
            continue;
        };
        units
            .entry(cook_key(hash, &settings(target, map)))
            .or_insert(Unit {
                map: map.clone(),
                hash,
            });
    }
    units
}

/// The store entries the trees reference for one target.
pub(crate) struct Referenced {
    /// `cooked_file_name(key)` of every entry.
    pub files: BTreeSet<String>,
    pub failed: Vec<CookFailure>,
}

/// The file names `target`'s store holds for the trees' and roots' documents.
pub(crate) fn referenced_files(
    root: &Path,
    trees: &[CookTree],
    roots: &[PathBuf],
    target: CookTarget,
) -> Referenced {
    let scan = scan(root, trees, roots);
    let files = units(&scan, target)
        .keys()
        .map(|&key| cooked_file_name(key))
        .collect();
    Referenced {
        files,
        failed: scan.failed,
    }
}

/// `target`'s store directory under the project root.
pub(crate) fn store_dir(root: &Path, target: CookTarget) -> PathBuf {
    root.join(STORE).join(target.name())
}

/// Cooks every map the trees' and roots' documents reference for each target, then sweeps the store.
/// `trees`, `roots` (absolute) and `targets` are in manifest order; the result does not depend on
/// the thread count.
pub(crate) fn cook_project(
    root: &Path,
    trees: &[CookTree],
    roots: &[PathBuf],
    targets: &[CookTarget],
) -> CookOutcome {
    let mut scan = scan(root, trees, roots);
    let mut outcome = CookOutcome {
        failed: std::mem::take(&mut scan.failed),
        warnings: leaves_root_warning(&scan.left).into_iter().collect(),
        ..CookOutcome::default()
    };
    // A run that could not read every document or PNG does not know what the store should hold.
    let complete = scan.complete;

    for &target in targets {
        let store = store_dir(root, target);
        let units = units(&scan, target);
        let mut jobs: Vec<(u64, &Unit)> = Vec::new();
        for (&key, unit) in &units {
            if store.join(cooked_file_name(key)).is_file() {
                outcome.reused += 1;
            } else {
                jobs.push((key, unit));
            }
        }
        if !jobs.is_empty()
            && let Err(error) = std::fs::create_dir_all(&store)
        {
            outcome.failed.push(failure(
                display(root, &store),
                target.name(),
                io_failure("create", &store, &error),
            ));
            continue;
        }
        let encoded = ludion_core::par::par_map_chunks(&jobs, 1, |_, chunk| {
            let (key, unit) = chunk[0];
            encode(root, &store, target, key, unit, &scan)
        });
        for result in encoded {
            match result {
                Ok(()) => outcome.cooked += 1,
                Err(failed) => outcome.failed.push(failed),
            }
        }
        if complete {
            sweep(root, &store, &units, target, &mut outcome);
        }
        outcome.store_bytes += directory_bytes(&store);
    }
    outcome
        .failed
        .sort_by(|a, b| a.target.cmp(b.target).then_with(|| a.map.cmp(&b.map)));
    outcome
}

fn settings(target: CookTarget, map: &MapUse) -> CookSettings {
    CookSettings {
        target,
        color_space: if map.srgb {
            ColorSpace::Srgb
        } else {
            ColorSpace::Linear
        },
        max_texture_size: map.max_texture_size,
        alpha_cutoff: map.alpha_cutoff.map(f32::from_bits),
    }
}

/// How many references one `L1325` lists in full.
const LISTED: usize = 8;

/// The one warning for root documents whose maps are not cooked because they leave the root.
fn leaves_root_warning(left: &[Left]) -> Option<Diagnostic> {
    if left.is_empty() {
        return None;
    }
    let more = left.len().saturating_sub(LISTED);
    let tail = if more > 0 {
        format!(" (and {more} more)")
    } else {
        String::new()
    };
    let mut diagnostic = Diagnostic::new(
        COOK_MAP_LEAVES_ROOT,
        format!(
            "{} map references leave their `[cook] roots` directory and are not cooked{tail}",
            left.len()
        ),
    )
    .with_help("move the map inside the root, or add its directory to `[cook] roots`");
    for (document, reference) in left.iter().take(LISTED) {
        diagnostic = diagnostic.with_related(
            Diagnostic::new(
                COOK_MAP_LEAVES_ROOT,
                format!("references `{reference}`, outside its root"),
            )
            .with_path(document.clone()),
        );
    }
    Some(diagnostic)
}

/// One document's cookable maps.
#[derive(Default)]
struct DocumentMaps {
    uses: Vec<MapUse>,
    /// `(document, reference)` of a root document's maps that leave the root.
    left: Vec<(PathBuf, String)>,
    /// A terrain recipe's surfaces, each with the recipe and the layer's index.
    surfaces: Vec<(MapSource, PathBuf, usize)>,
}

/// A document's maps, or the document and why it could not be read.
type ReadDocument = Result<DocumentMaps, (PathBuf, Vec<Diagnostic>)>;

/// Reads one mesh document and lists its in-tree maps. A reference that resolves outside
/// `stem_dir` is left out; a mesh that `reports_leaving` also leaves out one through a dot segment,
/// and lists both.
fn read_mesh(mesh: &MeshFile) -> ReadDocument {
    let text = std::fs::read_to_string(&mesh.path).map_err(|error| {
        (
            mesh.path.clone(),
            vec![io_failure("read", &mesh.path, &error)],
        )
    })?;
    let document = parse_mesh(&text).map_err(|diagnostics| (mesh.path.clone(), diagnostics))?;
    let mut maps = DocumentMaps::default();
    for (space, reference, alpha_cutoff) in roles(&document.textures, document.alpha_mode) {
        let png = if mesh.reports_leaving {
            resolve_root_map(&mesh.stem_dir, &mesh.path, reference)
        } else {
            resolve_map(&mesh.stem_dir, &mesh.path, reference)
        };
        match png {
            Some(png) => maps.uses.push(MapUse {
                source: MapSource::Png(png),
                srgb: space == ColorSpace::Srgb,
                max_texture_size: mesh.max_texture_size,
                alpha_cutoff,
            }),
            None if mesh.reports_leaving => {
                maps.left.push((mesh.path.clone(), reference.to_string()))
            }
            None => {}
        }
    }
    Ok(maps)
}

/// Reads one terrain recipe under `root_dir` and lists its layers' maps, whose paths are relative
/// to the recipe's directory.
fn read_terrain(path: &Path, root_dir: &Path) -> ReadDocument {
    let text = std::fs::read_to_string(path)
        .map_err(|error| (path.to_path_buf(), vec![io_failure("read", path, &error)]))?;
    let document =
        ludion_terrain::parse(&text).map_err(|diagnostics| (path.to_path_buf(), diagnostics))?;
    let mut maps = DocumentMaps::default();
    let map_use = |source, srgb| MapUse {
        source,
        srgb,
        max_texture_size: None,
        alpha_cutoff: None,
    };
    let resolve = |texture: &Option<LayerTexture>, left: &mut Vec<(PathBuf, String)>| {
        let reference = &texture.as_ref()?.path;
        let png = resolve_root_map(root_dir, path, reference);
        if png.is_none() {
            left.push((path.to_path_buf(), reference.clone()));
        }
        png
    };
    for (index, layer) in document.layers.iter().enumerate() {
        let material = &layer.material;
        let albedo = resolve(&material.base_color_texture, &mut maps.left);
        let left_before = maps.left.len();
        let normal = resolve(&material.normal_texture, &mut maps.left);
        let metallic_roughness = resolve(&material.metallic_roughness_texture, &mut maps.left);
        let occlusion = resolve(&material.occlusion_texture, &mut maps.left);
        let surface_leaves = maps.left.len() > left_before;

        if let Some(png) = albedo {
            maps.uses.push(map_use(MapSource::Png(png), true));
        }
        let present = normal.is_some() || metallic_roughness.is_some() || occlusion.is_some();
        if present && !surface_leaves {
            let surface = MapSource::Surface {
                normal,
                metallic_roughness,
                occlusion,
            };
            maps.surfaces
                .push((surface.clone(), path.to_path_buf(), index));
            maps.uses.push(map_use(surface, false));
        }
    }
    Ok(maps)
}

/// Decodes, cooks and stores one map, so a worker holds one store entry's sources at a time.
fn encode(
    root: &Path,
    store: &Path,
    target: CookTarget,
    key: u64,
    unit: &Unit,
    scan: &Scan,
) -> Result<(), CookFailure> {
    let source = &unit.map.source;
    let map = source
        .pngs()
        .next()
        .map_or_else(String::new, |png| display(root, png));
    let fail = |diagnostic| failure(map.clone(), target.name(), diagnostic);
    let load = |png: &Path, hash: u64| {
        let name = display(root, png);
        let fail = |diagnostic| failure(name.clone(), target.name(), diagnostic);
        let bytes = std::fs::read(png).map_err(|error| fail(io_failure("read", png, &error)))?;
        let (width, height, rgba) = decode_png(&bytes, &name).map_err(fail)?;
        Ok(Image {
            width,
            height,
            rgba,
            hash,
        })
    };
    let image = match source {
        MapSource::Png(png) => load(png, unit.hash)?,
        MapSource::Surface {
            normal,
            metallic_roughness,
            occlusion,
        } => {
            let slot = |png: &Option<PathBuf>| {
                png.as_ref()
                    .map(|png| load(png, scan.hashes[png]))
                    .transpose()
            };
            let (normal, metallic_roughness, occlusion) =
                (slot(normal)?, slot(metallic_roughness)?, slot(occlusion)?);
            pack_surface(
                normal.as_ref(),
                metallic_roughness.as_ref(),
                occlusion.as_ref(),
            )
            .map_err(|diagnostic| failure(scan.layers[source].clone(), target.name(), diagnostic))?
            .expect("a surface source holds a map")
        }
    };
    let cooked = ludion_cook::cook(&image, &settings(target, &unit.map)).map_err(|error| {
        fail(
            Diagnostic::new(
                COOK_ENCODE_FAILED,
                format!("could not cook `{map}` for {}: {error}", target.name()),
            )
            .with_help("re-export the PNG, or report the encoder error"),
        )
    })?;
    let path = store.join(cooked_file_name(key));
    write_atomic(&path, ludion_cook::write_ktx2(&cooked))
        .map_err(|error| fail(io_failure("write", &path, &error)))
}

/// Deletes every entry of `store` that is not a referenced `<key>.ktx2`.
fn sweep(
    root: &Path,
    store: &Path,
    units: &BTreeMap<u64, Unit>,
    target: CookTarget,
    outcome: &mut CookOutcome,
) {
    let Ok(entries) = store.read_dir() else {
        return;
    };
    let keep: BTreeSet<String> = units.keys().map(|&key| cooked_file_name(key)).collect();
    let mut stale: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .filter(|entry| !keep.contains(entry.file_name().to_string_lossy().as_ref()))
        .map(|entry| entry.path())
        .collect();
    stale.sort();
    for path in stale {
        let removed = if path.is_dir() {
            std::fs::remove_dir_all(&path)
        } else {
            std::fs::remove_file(&path)
        };
        if let Err(error) = removed {
            outcome.failed.push(CookFailure {
                map: display(root, &path),
                target: target.name(),
                diagnostics: vec![Diagnostic::new(
                    IMPORT_OUTPUT_IO,
                    format!("could not remove `{}`: {error}", path.display()),
                )],
            });
        }
    }
}

fn directory_bytes(dir: &Path) -> u64 {
    dir.read_dir().map_or(0, |entries| {
        entries
            .filter_map(Result::ok)
            .filter_map(|entry| entry.metadata().ok())
            .filter(std::fs::Metadata::is_file)
            .map(|meta| meta.len())
            .sum()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_map_resolves_against_its_meshs_directory_and_stays_inside_the_stem() {
        let stem = Path::new("/p/to/kit");
        let mesh = stem.join("meshes").join("a.mesh.yaml");
        let resolved = |reference| resolve_map(stem, &mesh, reference);
        assert_eq!(
            resolved("../textures/x.png"),
            Some(stem.join("textures").join("x.png"))
        );
        assert_eq!(resolved("./x.png"), Some(stem.join("meshes").join("x.png")));
        assert_eq!(resolved("../../x.png"), None);
        assert_eq!(resolved("../../../outside.png"), None);
        assert_eq!(resolved("/abs/x.png"), None);
    }

    #[test]
    fn collect_documents_recurses_and_skips_dot_entries_and_other_files() {
        let dir = std::env::temp_dir().join(format!("ludion-cook-collect-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for sub in ["a/b", ".hidden", "c"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
        }
        for file in [
            "top.mesh.yaml",
            "a/b/deep.mesh.yaml",
            "a/valley.terrain.yaml",
            "a/review.yaml",
            "a/tex.png",
            ".hidden/skip.mesh.yaml",
            ".dot.mesh.yaml",
        ] {
            std::fs::write(dir.join(file), b"x").unwrap();
        }
        let mut found = Vec::new();
        collect_documents(&dir, &mut found).unwrap();
        let mut names: Vec<String> = found.iter().map(|path| display(&dir, path)).collect();
        names.sort();
        assert_eq!(
            names,
            [
                "a/b/deep.mesh.yaml",
                "a/valley.terrain.yaml",
                "top.mesh.yaml"
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_absent_or_non_directory_root_is_l1324() {
        let dir = std::env::temp_dir().join(format!("ludion-cook-absent-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("here")).unwrap();
        std::fs::write(dir.join("file"), b"x").unwrap();
        let found = check_roots(
            &dir,
            &[dir.join("here"), dir.join("gone/deeper"), dir.join("file")],
        );
        assert_eq!(found.len(), 2);
        assert!(found.iter().all(|d| d.code == COOK_ROOT_INVALID));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_whole_tree_lists_its_sorted_non_dot_directories() {
        let to = std::env::temp_dir().join(format!("ludion-cook-whole-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&to);
        for dir in ["b", "a", ".ludion"] {
            std::fs::create_dir_all(to.join(dir)).unwrap();
        }
        std::fs::write(to.join("file.txt"), b"x").unwrap();
        let tree = CookTree::whole(to.clone(), Some(512)).unwrap();
        assert_eq!(tree.stems, ["a", "b"]);
        assert_eq!(tree.max_texture_size, Some(512));
        std::fs::remove_dir_all(&to).unwrap();
        assert!(CookTree::whole(to, None).unwrap().stems.is_empty());
    }

    #[test]
    fn export_lists_terrain_maps() {
        let dir = std::env::temp_dir().join(format!("ludion-cook-terrain-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let maps = dir.join("assets");
        std::fs::create_dir_all(&maps).unwrap();
        let recipe = [
            "format: 1",
            "kind: terrain",
            "size:",
            "  - 3",
            "  - 3",
            "spacing: 1.0",
            "seed: 1",
            "layers:",
            "  - name: a",
            "    material:",
            "      base_color_texture:",
            "        path: b.png",
            "      occlusion_texture:",
            "        path: o.png",
        ];
        std::fs::write(maps.join("a.terrain.yaml"), recipe.join("\n") + "\n").unwrap();
        // Listing hashes the sources and never decodes them.
        std::fs::write(maps.join("b.png"), b"b").unwrap();
        std::fs::write(maps.join("o.png"), b"o").unwrap();
        let referenced = referenced_files(&dir, &[], std::slice::from_ref(&maps), CookTarget::Ios);
        assert!(referenced.failed.is_empty(), "{:?}", referenced.failed);
        let name = |hash, color_space| {
            cooked_file_name(cook_key(
                hash,
                &CookSettings {
                    target: CookTarget::Ios,
                    color_space,
                    max_texture_size: None,
                    alpha_cutoff: None,
                },
            ))
        };
        let surface = surface_hash(None, None, Some(content_hash(b"o")));
        assert_eq!(
            referenced.files,
            BTreeSet::from([
                name(content_hash(b"b"), ColorSpace::Srgb),
                name(surface, ColorSpace::Linear),
            ])
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn colour_slots_are_srgb_and_data_slots_linear() {
        use ludion_scene::TextureRef;
        let map = |path: &str| Some(TextureRef::new(path));
        let textures = MeshTextures {
            base_color: map("b.png"),
            metallic_roughness: map("m.png"),
            normal: map("n.png"),
            occlusion: map("o.png"),
            emissive: map("e.png"),
        };
        let found: Vec<(bool, &str)> = roles(&textures, AlphaMode::Opaque)
            .into_iter()
            .map(|(space, path, cutoff)| {
                assert_eq!(cutoff, None);
                (space == ColorSpace::Srgb, path)
            })
            .collect();
        assert_eq!(
            found,
            [
                (true, "b.png"),
                (false, "m.png"),
                (false, "n.png"),
                (false, "o.png"),
                (true, "e.png")
            ]
        );
        assert!(roles(&MeshTextures::default(), AlphaMode::Opaque).is_empty());
    }

    #[test]
    fn only_the_base_colour_carries_the_mask_cutoff() {
        use ludion_scene::TextureRef;
        let map = |path: &str| Some(TextureRef::new(path));
        let textures = MeshTextures {
            base_color: map("b.png"),
            emissive: map("e.png"),
            ..MeshTextures::default()
        };
        let found: Vec<(&str, Option<u32>)> = roles(&textures, AlphaMode::Mask { cutoff: 0.5 })
            .into_iter()
            .map(|(_, path, cutoff)| (path, cutoff))
            .collect();
        assert_eq!(found, [("b.png", Some(0.5f32.to_bits())), ("e.png", None)]);
    }
}
