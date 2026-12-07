//! The engine's seam behind the `Terrain` component: one memoized [`LoadedTerrain`] per document,
//! read from the content root and baked through the cache [`terrain_cache_dir`] names, with the
//! [`TerrainGrids`] physics reads derived from it.
//!
//! Installed beside the collider-mesh library at every world (re)build, never snapshotted or hashed,
//! and loaded then for the scene's terrain, so the bake is readable before the first physics write.
//! A body remembers the cache key it was built from, so a restore beside an edited document, or an
//! edited file it reads, rebuilds it.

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
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) far: Option<FarGrid>,
    /// The bake's cache key.
    pub(crate) key: u64,
    /// The resolved document file.
    #[cfg_attr(not(test), allow(dead_code))]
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
#[cfg_attr(not(test), allow(dead_code))]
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
    let library = Arc::new(TerrainLibrary::new(content_root.to_path_buf()));
    world.insert_resource(grids(Arc::clone(&library)));
    world.insert_resource(TerrainLoads(library));
    preload(world);
}

/// The physics grids, each derived from the library's load.
fn grids(library: Arc<TerrainLibrary>) -> TerrainGrids {
    TerrainGrids::new(Box::new(move |source| {
        library.get(source).map(|terrain| physics_grid(&terrain))
    }))
}

/// Loads the one terrain physics builds, the lowest entity id's; a later one is refused unbaked.
fn preload(world: &mut World) {
    let first = world
        .query_ids::<(&Terrain,)>()
        .map(|(entity, (terrain,))| (entity, terrain.source.clone()))
        .min_by_key(|(entity, _)| *entity);
    if let Some((_, source)) = first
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
    let climb = ludion_assets::project_climb(dir);
    let missing = ludion_terrain::check_files(&doc, climb, &|file| dir.join(file).is_file());
    if !missing.is_empty() {
        return Err(fold(source, missing));
    }
    Ok((doc, path))
}

fn dir_of(file: &Path) -> &Path {
    file.parent().unwrap_or_else(|| Path::new(""))
}

fn load(content_root: &Path, source: &str) -> Result<LoadedTerrain, Diagnostic> {
    let (document, path) = recipe(content_root, source)?;
    let read = |file: &str| {
        ludion_assets::load_bytes(AssetRoot::content(dir_of(&path)), file)
            .map(|asset| asset.bytes)
            .map_err(|cause| cause.message)
    };
    let store = terrain_cache_dir(dir_of(&path));
    let baked = ludion_terrain::cache::bake_cached(&document, &read, &store)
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

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ludion-seam-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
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
        engine.load_scene_document(scene).expect("loads");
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
