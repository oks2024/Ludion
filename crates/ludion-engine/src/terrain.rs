//! The engine's seam behind the `Terrain` component: one memoized [`LoadedTerrain`] per document,
//! read from the content root and baked through the cache [`terrain_cache_dir`] names, with the
//! [`TerrainGrids`] physics reads derived from it.
//!
//! Installed beside the collider-mesh library at every world (re)build, never snapshotted or hashed,
//! and loaded then for the scene's terrain, so the bake is readable before the first physics write.
//! A body remembers the cache key it was built from, so a restore beside an edited document, or an
//! edited file it reads, rebuilds it.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use ludion_assets::AssetRoot;
use ludion_components::Transform;
use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::ids::EntityId;
use ludion_ecs::World;
use ludion_physics::{CellSurfaces, Terrain, TerrainGrid, TerrainGrids};
use ludion_terrain::{FarGrid, HeightGrid, LayerWeights, TerrainDocument};

use crate::ground_marker_clip::physics_of;

/// One terrain document and everything baked from it.
pub(crate) struct LoadedTerrain {
    /// The parsed recipe.
    pub(crate) document: TerrainDocument,
    /// The walkable heights, shared with the physics grid.
    pub(crate) grid: HeightGrid,
    /// The layer weights at the grid's points.
    pub(crate) weights: LayerWeights,
    /// The far grid, when the document has a `far:` block.
    pub(crate) far: Option<FarGrid>,
    /// The bake's cache key.
    pub(crate) key: u64,
    /// The resolved document file.
    pub(crate) path: PathBuf,
}

type Loaded = Result<Arc<LoadedTerrain>, Diagnostic>;

/// The terrains of one content root, each loaded once; a failure is memoized too.
struct TerrainLibrary {
    content_root: PathBuf,
    loaded: Mutex<BTreeMap<String, Loaded>>,
}

impl TerrainLibrary {
    fn new(content_root: PathBuf) -> Self {
        Self {
            content_root,
            loaded: Mutex::default(),
        }
    }

    fn memo(&self) -> MutexGuard<'_, BTreeMap<String, Loaded>> {
        self.loaded.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The terrain at `source`, loaded on first use. The bake runs outside the lock.
    fn get(&self, source: &str) -> Loaded {
        if let Some(found) = self.memo().get(source) {
            return found.clone();
        }
        let loaded = load(&self.content_root, source)
            .map(Arc::new)
            .map_err(|fault| unavailable(source, fault));
        self.memo()
            .entry(source.to_string())
            .or_insert(loaded)
            .clone()
    }
}

/// The world's handle on its [`TerrainLibrary`].
struct TerrainLoads(Arc<TerrainLibrary>);

/// What this world's library holds for `source`: `None` while not loaded, else the bake or the
/// diagnostic physics reports for it. Never loads.
pub(crate) fn loaded(world: &World, source: &str) -> Option<Loaded> {
    world
        .resource::<TerrainLoads>()?
        .0
        .memo()
        .get(source)
        .cloned()
}

/// Installs the terrain libraries over `content_root` and loads the scene's terrain.
pub(crate) fn install(world: &mut World, content_root: &Path) {
    install_library(
        world,
        Arc::new(TerrainLibrary::new(content_root.to_path_buf())),
    );
    preload(world);
}

/// Makes `library` the world's terrain loads and the grids physics derives from them.
fn install_library(world: &mut World, library: Arc<TerrainLibrary>) {
    world.insert_resource(grids(Arc::clone(&library)));
    world.insert_resource(TerrainLoads(library));
}

/// The one terrain physics builds, the lowest entity id's, with its source.
fn scene_terrain(world: &World) -> Option<(EntityId, String)> {
    world
        .entities()
        .filter_map(|entity| {
            let terrain = world.get::<Terrain>(entity).ok()??;
            Some((entity, terrain.source.clone()))
        })
        .min_by_key(|(entity, _)| *entity)
}

/// The inputs named by the last edit that failed to load, folded as [`same_file`] compares them:
/// the held terrain does not name a file only that edit added. Never snapshotted or hashed.
struct FailedTerrainInputs(Vec<PathBuf>);

/// The document of `source` and, when it parses, every file it names.
fn named_inputs(content_root: &Path, source: &str) -> Vec<PathBuf> {
    let root = AssetRoot::content(content_root);
    let Ok(path) = ludion_assets::resolve(root, source) else {
        return Vec::new();
    };
    let mut inputs = vec![fold_path(&path)];
    if let Ok(asset) = ludion_assets::load_bytes(root, source)
        && let Ok(text) = std::str::from_utf8(&asset.bytes)
        && let Ok(document) = ludion_terrain::parse(text)
    {
        let dir = dir_of(&path);
        inputs.extend(
            document
                .files()
                .iter()
                .map(|file| fold_path(&dir.join(ludion_core::paths::normalize(file.path)))),
        );
    }
    inputs
}

/// Windows canonicalizes to a verbatim `\\?\D:\` path, which a path that does not exist lacks.
fn plain_drive(path: PathBuf) -> PathBuf {
    let drive = path
        .to_str()
        .and_then(|text| text.strip_prefix(r"\\?\"))
        .filter(|rest| {
            matches!(rest.as_bytes(), [letter, b':', b'\\', ..] if letter.is_ascii_alphabetic())
        });
    match drive {
        Some(rest) => PathBuf::from(rest),
        None => path,
    }
}

/// `path` canonicalized when it exists, else as spelled, with `/` separators and `..` folded.
fn fold_path(path: &Path) -> PathBuf {
    let path = plain_drive(path.canonicalize().unwrap_or_else(|_| path.to_path_buf()));
    PathBuf::from(ludion_core::paths::normalize(
        &path.to_string_lossy().replace('\\', "/"),
    ))
}

/// Whether two paths name the same file; either may be gone.
fn same_file(a: &Path, b: &Path) -> bool {
    fold_path(a)
        .as_os_str()
        .eq_ignore_ascii_case(fold_path(b).as_os_str())
}

/// Rebuilds the scene's terrain after `path` (relative to `content_root`, or absolute) changed:
/// `Ok(Some(key))` with the bake key now in force, `Ok(None)` when the path cannot be an input of
/// the scene's terrain. The new bake is made on a fresh library before anything is swapped, so a bad
/// edit returns its diagnostic and leaves the last good terrain; physics, nav and the draw asset
/// follow the new bake key at their next pass.
///
/// # Errors
/// The terrain's `L1781` when it no longer loads; `L1784` when the key would change while
/// `recording`.
pub(crate) fn reload(
    world: &mut World,
    content_root: &Path,
    path: &str,
    recording: bool,
) -> Result<Option<u64>, Diagnostic> {
    let Some((_, source)) = scene_terrain(world) else {
        return Ok(None);
    };
    let incoming = Path::new(path);
    let incoming = if incoming.is_absolute() {
        incoming.to_path_buf()
    } else {
        content_root.join(ludion_core::paths::normalize(path))
    };
    if incoming
        .components()
        .any(|part| part.as_os_str() == ".ludion")
    {
        return Ok(None);
    }
    let held = loaded(world, &source);
    let relevant = match &held {
        Some(Ok(terrain)) => {
            let dir = dir_of(&terrain.path);
            same_file(&incoming, &terrain.path)
                || terrain.document.files().iter().any(|file| {
                    same_file(
                        &incoming,
                        &dir.join(ludion_core::paths::normalize(file.path)),
                    )
                })
        }
        _ => {
            let name = incoming.to_string_lossy();
            same_file(
                &incoming,
                &content_root.join(ludion_core::paths::normalize(&source)),
            ) || name.ends_with(".terrain.yaml")
                || name.ends_with(".png")
        }
    };
    let failed_input = world
        .resource::<FailedTerrainInputs>()
        .is_some_and(|inputs| inputs.0.iter().any(|input| same_file(&incoming, input)));
    if !relevant && !failed_input {
        return Ok(None);
    }
    let library = Arc::new(TerrainLibrary::new(content_root.to_path_buf()));
    let fresh = match library.get(&source) {
        Ok(fresh) => fresh,
        Err(fault) => {
            world.insert_resource(FailedTerrainInputs(named_inputs(content_root, &source)));
            return Err(fault);
        }
    };
    if let Some(Ok(old)) = &held
        && old.key == fresh.key
    {
        world.remove_resource::<FailedTerrainInputs>();
        return Ok(Some(fresh.key));
    }
    if recording {
        return Err(Diagnostic::new(
            code::TERRAIN_RELOAD_RECORDING,
            format!(
                "reloading the terrain `{source}` while recording would desynchronize the replay"
            ),
        )
        .with_path(source)
        .with_help("stop recording first; a committed replay re-reads the terrain at load"));
    }
    world.remove_resource::<FailedTerrainInputs>();
    install_library(world, library);
    // Water and sample reads see the new grid before the next physics write, as after a load.
    preload(world);
    Ok(Some(fresh.key))
}

/// The physics grids, each derived from the library's load.
fn grids(library: Arc<TerrainLibrary>) -> TerrainGrids {
    TerrainGrids::new(Box::new(move |source| {
        library.get(source).map(|terrain| physics_grid(&terrain))
    }))
}

/// Loads the one terrain physics builds, the lowest entity id's; a later one is refused unbaked.
fn preload(world: &mut World) {
    if let Some((_, source)) = scene_terrain(world)
        && let Some(grids) = world.resource_mut::<TerrainGrids>()
    {
        // A failure is memoized: physics reports it on its first write.
        let _ = grids.get(&source);
    }
}

/// Where the bakes of a terrain document in the directory `dir` are cached: `.ludion/terrain` in the
/// project root of `dir`, or in `dir` itself when no `ludion.toml` is found. `ludion terrain check`
/// and the engine both pass the document's directory.
///
/// # Example
/// ```
/// use std::path::Path;
///
/// let store = ludion_engine::terrain_cache_dir(Path::new("."));
/// assert!(store.ends_with(".ludion/terrain"));
/// ```
pub fn terrain_cache_dir(dir: &Path) -> PathBuf {
    ludion_assets::project_root(dir)
        .map_or_else(|| dir.to_path_buf(), |(root, _)| root)
        .join(ludion_terrain::cache::DIR)
}

/// The document at `source`, parsed, with every file it names present, and its resolved file. A
/// document with several faults returns the first as the diagnostic, the rest as its `related`.
pub(crate) fn recipe(
    content_root: &Path,
    source: &str,
) -> Result<(TerrainDocument, PathBuf), Diagnostic> {
    let root = AssetRoot::content(content_root);
    let unreadable = |why: &str| {
        Diagnostic::new(
            code::TERRAIN_UNAVAILABLE,
            format!("could not read the terrain document `{source}`: {why}"),
        )
        .with_help("name a `kind: terrain` file relative to the content root")
    };
    let bytes = ludion_assets::load_bytes(root, source)
        .map_err(|cause| unreadable(&cause.message).with_related(cause))?
        .bytes;
    let text = std::str::from_utf8(&bytes).map_err(|_| unreadable("it is not UTF-8 text"))?;
    let doc = ludion_terrain::parse(text).map_err(|faults| fold(source, faults))?;
    let path = ludion_assets::resolve(root, source)?;
    let dir = dir_of(&path);
    let faults = terrain_file_faults(content_root, dir, &doc);
    if !faults.is_empty() {
        return Err(fold(source, faults));
    }
    Ok((doc, path))
}

/// Every `L1778` of the files a terrain recipe in `dir` names: a path badly spelled or climbing too
/// far, a missing file, and a link out of the project found from `project`
/// ([`ludion_assets::check_links`]).
///
/// # Example
/// ```
/// use std::path::Path;
///
/// let doc = ludion_terrain::parse(
///     "format: 1\nkind: terrain\nsize: [65, 65]\nspacing: 1.0\nheights:\n  png: h.png\n  range: [0.0, 1.0]\n",
/// );
/// if let Ok(doc) = doc {
///     let dir = Path::new("no-such-folder");
///     assert!(!ludion_engine::terrain_file_faults(dir, dir, &doc).is_empty());
/// }
/// ```
pub fn terrain_file_faults(project: &Path, dir: &Path, doc: &TerrainDocument) -> Vec<Diagnostic> {
    let linked = RefCell::new(Vec::new());
    let climb = ludion_assets::project_climb(dir);
    let mut faults = ludion_terrain::check_files(doc, climb, &|file| {
        let path = dir.join(file);
        let there = path.is_file();
        if there && let Err(error) = ludion_assets::check_links(project, &path) {
            linked.borrow_mut().push(
                Diagnostic::new(
                    code::TERRAIN_FILE,
                    format!("the file `{file}` is not read: {error}"),
                )
                .with_help(ludion_assets::link_help(&error, "check the file")),
            );
        }
        there
    });
    faults.extend(linked.into_inner());
    faults
}

fn dir_of(file: &Path) -> &Path {
    file.parent().unwrap_or_else(|| Path::new(""))
}

/// The folder whose project keeps the bake of a recipe in `recipe`: the recipe's own, unless links
/// put it outside the content root's project.
fn store_folder<'a>(content_root: &'a Path, recipe: &'a Path) -> &'a Path {
    let project = ludion_assets::project_root(content_root)
        .map_or_else(|| content_root.to_path_buf(), |(root, _)| root);
    match (recipe.canonicalize(), project.canonicalize()) {
        (Ok(recipe_really), Ok(project)) if !recipe_really.starts_with(&project) => content_root,
        _ => recipe,
    }
}

fn load(content_root: &Path, source: &str) -> Result<LoadedTerrain, Diagnostic> {
    let (document, path) = recipe(content_root, source)?;
    let read = |file: &str| {
        ludion_assets::load_bytes(AssetRoot::content(dir_of(&path)).within(content_root), file)
            .map(|asset| asset.bytes)
            .map_err(|cause| cause.message)
    };
    let store = terrain_cache_dir(store_folder(content_root, dir_of(&path)));
    let baked = if ludion_assets::check_store(&store) {
        ludion_terrain::cache::bake_cached(&document, &read, &store)
    } else {
        ludion_terrain::cache::bake_unstored(&document, &read)
    }
    .map_err(|faults| fold(source, faults))?;
    Ok(LoadedTerrain {
        document,
        grid: baked.grid,
        weights: baked.weights,
        far: baked.far,
        key: baked.key,
        path,
    })
}

fn physics_grid(terrain: &LoadedTerrain) -> TerrainGrid {
    let cells = ludion_terrain::surface_cells(&terrain.document, &terrain.weights);
    let cells = (!cells.names().is_empty()).then(|| {
        Arc::new(CellSurfaces {
            surfaces: cells.names().to_vec(),
            runs: cells.runs(),
        })
    });
    TerrainGrid {
        size: terrain.grid.size(),
        spacing: terrain.grid.spacing(),
        heights: terrain.grid.shared_heights(),
        hash: terrain.key,
        cells,
        water: ludion_terrain::water_depths(&terrain.document, &terrain.grid),
    }
}

/// The water of a world's built terrain, as a view that answers in world coordinates.
pub(crate) struct TerrainWater {
    /// The terrain's entity.
    pub(crate) entity: EntityId,
    grid: Arc<TerrainGrid>,
    /// The terrain's translation, x and z.
    origin: [f32; 2],
}

impl TerrainWater {
    /// `None` without a built terrain body, a loaded grid, or any water.
    pub(crate) fn of(world: &World) -> Option<Self> {
        let (entity, source) = physics_of(world)?.terrain_source()?;
        let grid = world.resource::<TerrainGrids>()?.loaded(source)?;
        grid.water.as_ref()?;
        let [x, _, z] = world.get::<Transform>(entity).ok()??.translation;
        Some(Self {
            entity,
            grid: Arc::clone(grid),
            origin: [x, z],
        })
    }

    /// The water depth at world `(x, z)`.
    pub(crate) fn depth_at(&self, x: f32, z: f32) -> f32 {
        self.grid
            .water_depth(x - self.origin[0], z - self.origin[1])
    }
}

/// The terrain entity and its ground at world `(x, z)`, with the height in world y.
/// `L1783` without a loaded terrain, `L1782` outside its extent, `L1781` when its load failed.
pub(crate) fn sample_at(
    world: &World,
    x: f32,
    z: f32,
) -> Result<(EntityId, ludion_terrain::PointSample), Diagnostic> {
    let absent = |help: &str| {
        Diagnostic::new(
            code::TERRAIN_ABSENT,
            "the world has no loaded terrain to sample",
        )
        .with_help(help.to_string())
    };
    let (entity, source) =
        scene_terrain(world).ok_or_else(|| absent("load a scene with a `Terrain` entity"))?;
    let terrain = match loaded(world, &source) {
        // A scene's terrain loads with its world; only a later add or new `source` waits.
        None => {
            return Err(absent(
                "this `Terrain` was added or re-sourced after the scene loaded; it loads at the \
                 next tick of a scene with a `physics:` block",
            ));
        }
        Some(Err(fault)) => return Err(fault),
        Some(Ok(terrain)) => terrain,
    };
    let water = world
        .resource::<TerrainGrids>()
        .and_then(|grids| grids.loaded(&source))
        .and_then(|grid| grid.water.as_deref());
    let [tx, ty, tz] = world
        .get::<Transform>(entity)
        .ok()
        .flatten()
        .map_or([0.0; 3], |t| t.translation);
    let sample = ludion_terrain::sample_point(
        &terrain.document,
        &terrain.grid,
        &terrain.weights,
        water,
        x - tx,
        z - tz,
    )
    .ok_or_else(|| {
        let [ex, ez] = terrain.grid.extent();
        Diagnostic::new(
            code::TERRAIN_PROBE_OUTSIDE,
            format!("the point ({x}, {z}) is outside the terrain"),
        )
        .with_help(format!(
            "the terrain covers x in [{}, {}] and z in [{}, {}] in world space",
            tx - ex / 2.0,
            tx + ex / 2.0,
            tz - ez / 2.0,
            tz + ez / 2.0,
        ))
    })?;
    Ok((
        entity,
        ludion_terrain::PointSample {
            height: sample.height + ty,
            ..sample
        },
    ))
}

/// The depth of the terrain's water at world `(x, z)` in metres: `level - ground` within
/// `width / 2 + bank` of a path with `water`, over the deepest such path. 0 on dry ground, off the
/// terrain and in a world without a built terrain. Each call looks the terrain up once.
///
/// # Example
/// ```
/// let world = ludion_ecs::World::new();
/// assert_eq!(ludion_engine::water_depth_at(&world, 3.0, -2.0), 0.0);
/// ```
pub fn water_depth_at(world: &World, x: f32, z: f32) -> f32 {
    TerrainWater::of(world).map_or(0.0, |water| water.depth_at(x, z))
}

/// `fault` as the load reports it: always `L1781`, the shape physics passes through unchanged.
fn unavailable(source: &str, fault: Diagnostic) -> Diagnostic {
    if fault.code == code::TERRAIN_UNAVAILABLE {
        return fault;
    }
    Diagnostic::new(
        code::TERRAIN_UNAVAILABLE,
        format!("the terrain `{source}` failed to load"),
    )
    .with_related(fault)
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

#[cfg(test)]
mod tests {
    use ludion_core::time::{FrameIndex, TickRate};
    use ludion_ecs::{Schedule, SystemCtx};
    use ludion_physics::{PhysicsSpace, PhysicsWorld, ShapeRejection};

    use super::*;
    use crate::{Engine, Transform, TransformHierarchy, builtin_registry};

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
";

    #[test]
    fn same_file_folds_spelling_and_tells_a_missing_sibling_apart() {
        let dir = scratch("same-file");
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("map.png"), "x").unwrap();
        let respelled = dir.join("sub").join("..").join("MAP.png");
        assert!(same_file(&dir.join("map.png"), &respelled));
        assert!(!same_file(&dir.join("map.png"), &dir.join("gone.png")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ludion-seam-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A directory link `link` -> `target`; a junction on Windows, which needs no privilege.
    fn link_folder(link: &Path, target: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        {
            // `cmd` reads a `/` as the start of a switch.
            let native = |path: &Path| path.components().collect::<PathBuf>();
            let made = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .args([native(link), native(target)])
                .output()
                .unwrap();
            assert!(made.status.success(), "{made:?}");
        }
    }

    fn scratch_with(name: &str, document: &str) -> PathBuf {
        let dir = scratch(name);
        std::fs::write(dir.join(SOURCE), document).unwrap();
        dir
    }

    fn scene(sources: &[&str]) -> String {
        let mut text = "format: 1\nphysics:\n  space: free\nentities:\n".to_string();
        for (i, source) in sources.iter().enumerate() {
            text += &format!(
                "  - name: ground{i}\n    components:\n      Transform: {{}}\n      Terrain:\n        source: {source}\n"
            );
        }
        text
    }

    fn engine(content_root: &Path, scene: String) -> Engine {
        let mut engine = Engine::builder()
            .project_root(content_root.to_path_buf())
            .build()
            .expect("boots");
        engine.load_scene_document(scene, "").expect("loads");
        engine
    }

    fn assert_shared(world: &World) {
        let terrain = loaded(world, SOURCE).expect("loaded").expect("bakes");
        let grids = world.resource::<TerrainGrids>().unwrap();
        let grid = grids.loaded(SOURCE).expect("physics holds it");
        assert_eq!(terrain.key, grid.hash);
        assert!(Arc::ptr_eq(&terrain.grid.shared_heights(), &grid.heights));
        assert!(terrain.path.ends_with(SOURCE));
        assert!(terrain.far.is_none());
    }

    #[test]
    fn an_engine_load_holds_the_bake_before_any_tick() {
        let dir = scratch_with("engine", DOCUMENT);
        let engine = engine(&dir, scene(&[SOURCE, "second.terrain.yaml"]));
        assert_shared(engine.world());
        assert!(loaded(engine.world(), "second.terrain.yaml").is_none());
    }

    #[test]
    fn a_bare_driver_holds_the_bake_before_any_tick() {
        let dir = scratch_with("bare", DOCUMENT);
        let registry = builtin_registry();
        let parsed = ludion_scene::check(&scene(&[SOURCE]), &registry).expect("scene checks");
        let world = ludion_scene::instantiate(&parsed, &registry).expect("instantiates");
        let driver = crate::scene_physics::bare_driver(world, &parsed, &dir, false);
        assert_shared(driver.world());
    }

    #[test]
    fn a_scene_without_a_terrain_loads_none() {
        let dir = scratch_with("none", DOCUMENT);
        let engine = engine(&dir, scene(&[]) + "  - name: empty\n    components: {}\n");
        assert!(loaded(engine.world(), SOURCE).is_none());
    }

    /// What `loaded` holds for `source` after an install, and what physics then refuses it with.
    fn refusal(content_root: &Path, source: &str) -> (Diagnostic, ShapeRejection) {
        let mut world = World::new();
        let entity = world.spawn();
        world.insert(entity, Transform::default()).unwrap();
        let terrain = Terrain {
            source: source.to_string(),
            edge_walls: false,
        };
        world.insert(entity, terrain).unwrap();
        install(&mut world, content_root);
        let held = loaded(&world, source).expect("loaded at install");
        let held = held.err().expect("a failed load");
        let mut schedule = Schedule::new();
        ludion_physics::install::<Transform, TransformHierarchy>(&mut schedule, PhysicsSpace::Free);
        let ctx = SystemCtx::new(FrameIndex::new(0), TickRate::DEFAULT);
        schedule.run(&mut world, &ctx);
        let mut rejections = world
            .resource_mut::<PhysicsWorld>()
            .unwrap()
            .take_rejections();
        assert_eq!(rejections.len(), 1);
        (held, rejections.remove(0))
    }

    #[test]
    fn a_failed_load_holds_the_diagnostic_physics_reports() {
        let dir = scratch_with("broken", "format: 1\nkind: terrain\n");
        for source in [SOURCE, "gone.terrain.yaml"] {
            let (held, rejection) = refusal(&dir, source);
            assert_eq!(held.code, code::TERRAIN_UNAVAILABLE);
            assert_eq!(rejection.code, held.code);
            assert_eq!(rejection.reason, held.message);
            assert_eq!(rejection.related, held.related);
        }
    }

    #[test]
    fn the_bake_is_cached_under_the_project_root() {
        let top = scratch("project");
        std::fs::write(top.join("ludion.toml"), "").unwrap();
        let scenes = top.join("scenes");
        std::fs::create_dir_all(&scenes).unwrap();
        std::fs::write(scenes.join(SOURCE), DOCUMENT).unwrap();
        let engine = engine(&scenes, scene(&[SOURCE]));
        assert_shared(engine.world());
        assert!(top.join(".ludion/terrain").is_dir());
        assert!(!scenes.join(".ludion").exists());
    }

    #[test]
    fn a_load_bakes_without_a_store_that_is_a_link_out() {
        let top = scratch("linked-store");
        let (project, elsewhere) = (top.join("project"), top.join("elsewhere"));
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::fs::write(project.join("ludion.toml"), "").unwrap();
        std::fs::write(project.join(SOURCE), DOCUMENT).unwrap();
        let link = project.join(".ludion");
        link_folder(&link, &elsewhere);
        let engine = engine(&project, scene(&[SOURCE]));
        std::fs::remove_dir(&link)
            .or_else(|_| std::fs::remove_file(&link))
            .unwrap();
        assert_shared(engine.world());
        assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);
    }

    #[test]
    fn a_recipe_in_the_linked_engine_checkout_keeps_its_bake_in_the_project() {
        let top = scratch("engine-recipe");
        let (project, checkout) = (top.join("project"), top.join("checkout"));
        for dir in [&project.join(".ludion"), &checkout.join("crates/ludion")] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(project.join("ludion.toml"), "").unwrap();
        for file in ["Cargo.toml", "crates/ludion/Cargo.toml"] {
            std::fs::write(checkout.join(file), "").unwrap();
        }
        std::fs::write(checkout.join(SOURCE), DOCUMENT).unwrap();
        let link = project.join(".ludion/engine");
        link_folder(&link, &checkout);
        let source = format!(".ludion/engine/{SOURCE}");
        let engine = engine(&project, scene(&[&source]));
        let found = loaded(engine.world(), &source).expect("loaded");
        std::fs::remove_dir(&link)
            .or_else(|_| std::fs::remove_file(&link))
            .unwrap();
        assert!(found.is_ok());
        assert!(!checkout.join(".ludion").exists(), "nothing written there");
        assert!(project.join(".ludion/terrain").is_dir());
    }

    #[test]
    fn without_a_manifest_the_bake_is_cached_beside_the_document() {
        let top = scratch("loose");
        let ground = top.join("ground");
        std::fs::create_dir_all(&ground).unwrap();
        std::fs::write(ground.join(SOURCE), DOCUMENT).unwrap();
        let source = format!("ground/{SOURCE}");
        let engine = engine(&top, scene(&[&source]));
        assert!(loaded(engine.world(), &source).expect("loaded").is_ok());
        assert!(ground.join(".ludion/terrain").is_dir());
        assert!(terrain_cache_dir(&ground).is_dir());
        assert!(!top.join(".ludion").exists());
    }
}
