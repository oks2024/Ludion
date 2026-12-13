//! The engine's host for cover: [`Cover`] and the [`cover_update`] system, which keeps the places
//! of the static physics colliders ([`ludion_cover::places`]).
//!
//! A game opts in with `Engine::builder().cover(config)` and schedules
//! `.system("cover_update", cover_update)` before the systems that read cover. The engine installs
//! a [`Cover`] resource at every world build, empty until the first `cover_update` that finds
//! physics. The places are derived state: not hashed, not snapshotted. A checkpoint restore keeps
//! the [`Cover`] while the statics (shapes included), layer table and config are unchanged; every
//! other rebuild of the world gets a fresh one.

use std::collections::BTreeMap;

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::ids::EntityId;
use ludion_core::math::sqrt;
use ludion_cover::{CoverWorld, Place};
use ludion_ecs::{SystemCtx, World};
use ludion_physics::{PhysicsWorld, QueryFilter, Solid, SweepFilter};

use crate::cover_source::{CoverConfig, StaticSolids};
use crate::diagnostics::report_full;

/// Edge of one cell of the place index, seen from above.
const BUCKET: f32 = 16.0;
/// How much farther than asked [`Cover::spot_at`] looks, so rounding at a cell's edge drops nothing.
const SEARCH_PAD: f32 = 1.0;

/// A point of one place.
///
/// # Example
/// ```
/// use ludion_engine::CoverSpot;
///
/// let spot = CoverSpot { place: 7, along: 0.5 };
/// let copy = spot;
/// assert_eq!(copy, spot);
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CoverSpot {
    /// The place's [`id`](Place::id).
    pub place: u64,
    /// Metres from the place's `a` toward its `b`.
    pub along: f32,
}

/// The places of the static geometry: config, the list and the index over it.
///
/// Installed by the engine when the builder is given `.cover(..)`, and empty until
/// [`cover_update`] has read a physics world.
///
/// # Example
/// ```
/// use ludion_engine::{Cover, CoverConfig};
///
/// let cover = Cover::new(CoverConfig::default()).unwrap();
/// assert!(cover.places().is_empty());
/// assert_eq!(cover.rebuilds(), 0);
/// ```
pub struct Cover {
    config: CoverConfig,
    /// What the places were last derived from: the static solids, and each configured layer's
    /// filter, `None` for a name the scene does not declare.
    solids: Vec<Solid>,
    layers: Vec<Option<SweepFilter>>,
    stale: bool,
    places: Vec<Place>,
    /// `(id, index into places)`, sorted.
    ids: Vec<(u64, u32)>,
    /// The indices of the places whose box meets each occupied `[x, z]` cell.
    cells: BTreeMap<[i32; 2], Vec<u32>>,
    rebuilds: u64,
}

impl Cover {
    /// A resource with no places yet.
    ///
    /// # Errors
    /// `L4150` if the config is invalid.
    ///
    /// # Example
    /// ```
    /// use ludion_engine::{Cover, CoverConfig};
    ///
    /// let thin = CoverConfig { min_width: 0.0, ..CoverConfig::default() };
    /// assert!(Cover::new(thin).is_err());
    /// ```
    pub fn new(config: CoverConfig) -> Result<Self, Diagnostic> {
        config.validate()?;
        Ok(Self {
            config,
            solids: Vec::new(),
            layers: Vec::new(),
            stale: true,
            places: Vec::new(),
            ids: Vec::new(),
            cells: BTreeMap::new(),
            rebuilds: 0,
        })
    }

    /// The config the places are derived with.
    ///
    /// # Example
    /// ```
    /// use ludion_engine::{Cover, CoverConfig};
    ///
    /// let cover = Cover::new(CoverConfig::default()).unwrap();
    /// assert_eq!(cover.config(), &CoverConfig::default());
    /// ```
    pub fn config(&self) -> &CoverConfig {
        &self.config
    }

    /// Replaces the config; the next [`cover_update`] rebuilds the places.
    ///
    /// # Errors
    /// `L4150` if the config is invalid; the old config stays.
    ///
    /// # Example
    /// ```
    /// use ludion_engine::{Cover, CoverConfig};
    ///
    /// let mut cover = Cover::new(CoverConfig::default()).unwrap();
    /// let small = CoverConfig { radius: 0.3, ..CoverConfig::default() };
    /// cover.set_config(small.clone()).unwrap();
    /// assert!(cover.set_config(CoverConfig { radius: 0.0, ..small.clone() }).is_err());
    /// assert_eq!(cover.config(), &small);
    /// ```
    pub fn set_config(&mut self, config: CoverConfig) -> Result<(), Diagnostic> {
        config.validate()?;
        self.config = config;
        self.stale = true;
        Ok(())
    }

    /// Every place, in the order of [`ludion_cover::places`].
    ///
    /// # Example
    /// ```
    /// use ludion_engine::{Cover, CoverConfig};
    ///
    /// let cover = Cover::new(CoverConfig::default()).unwrap();
    /// assert!(cover.places().is_empty());
    /// ```
    pub fn places(&self) -> &[Place] {
        &self.places
    }

    /// The place with this id, `None` when there is none.
    ///
    /// # Example
    /// ```
    /// use ludion_engine::{Cover, CoverConfig};
    ///
    /// let cover = Cover::new(CoverConfig::default()).unwrap();
    /// assert!(cover.place(1).is_none());
    /// ```
    pub fn place(&self, id: u64) -> Option<&Place> {
        let at = self.ids.binary_search_by_key(&id, |entry| entry.0).ok()?;
        Some(&self.places[self.ids[at].1 as usize])
    }

    /// The places whose standing line, seen from above, meets the box `min..max` and whose floor
    /// heights overlap `min[1]..=max[1]`, bounds included, in the order of [`places`](Self::places).
    /// Infinite bounds are allowed; a NaN or a `min` above its `max` gives none.
    ///
    /// # Example
    /// ```
    /// use ludion_engine::{Cover, CoverConfig};
    ///
    /// let cover = Cover::new(CoverConfig::default()).unwrap();
    /// let all = [f32::INFINITY; 3];
    /// assert!(cover.places_in(all.map(|v| -v), all).is_empty());
    /// ```
    pub fn places_in(&self, min: [f32; 3], max: [f32; 3]) -> Vec<&Place> {
        // Written so that a NaN on either side fails.
        if !(0..3).all(|i| min[i] <= max[i]) {
            return Vec::new();
        }
        self.near([min[0], min[2]], [max[0], max[2]])
            .into_iter()
            .map(|i| &self.places[i as usize])
            .filter(|place| meets(place, min, max))
            .collect()
    }

    /// The point of a place nearest to `point`, when one is within `within` metres of it; of two
    /// as near, the earlier in [`places`](Self::places). Each place is asked at `point` projected
    /// onto it, seen from above. `None` for a non-finite point or a negative or NaN `within`.
    ///
    /// # Example
    /// ```
    /// use ludion_engine::{Cover, CoverConfig};
    ///
    /// let cover = Cover::new(CoverConfig::default()).unwrap();
    /// assert_eq!(cover.spot_at([0.0; 3], 5.0), None);
    /// ```
    pub fn spot_at(&self, point: [f32; 3], within: f32) -> Option<CoverSpot> {
        if !point.iter().all(|v| v.is_finite()) || within.is_nan() || within < 0.0 {
            return None;
        }
        let reach = within + SEARCH_PAD;
        let mut best: Option<(f32, CoverSpot)> = None;
        for i in self.near(
            [point[0] - reach, point[2] - reach],
            [point[0] + reach, point[2] + reach],
        ) {
            let place = &self.places[i as usize];
            let [dx, dz] = [place.b[0] - place.a[0], place.b[2] - place.a[2]];
            let long = sqrt(dx * dx + dz * dz);
            let along = if long > 0.0 {
                (((point[0] - place.a[0]) * dx + (point[2] - place.a[2]) * dz) / long)
                    .clamp(0.0, long)
            } else {
                0.0
            };
            let at = place.at(along);
            let d: [f32; 3] = std::array::from_fn(|k| point[k] - at[k]);
            let distance = sqrt(d[0] * d[0] + d[1] * d[1] + d[2] * d[2]);
            if distance <= within && best.is_none_or(|(nearest, _)| distance < nearest) {
                best = Some((
                    distance,
                    CoverSpot {
                        place: place.id,
                        along,
                    },
                ));
            }
        }
        best.map(|(_, spot)| spot)
    }

    /// Where a body stands at `spot` ([`Place::at`]), `None` once the place is gone.
    ///
    /// # Example
    /// ```
    /// use ludion_engine::{Cover, CoverConfig, CoverSpot};
    ///
    /// let cover = Cover::new(CoverConfig::default()).unwrap();
    /// assert_eq!(cover.position(CoverSpot { place: 1, along: 0.0 }), None);
    /// ```
    pub fn position(&self, spot: CoverSpot) -> Option<[f32; 3]> {
        Some(self.place(spot.place)?.at(spot.along))
    }

    /// How many times the places were built or rebuilt. A checkpoint restore that keeps the
    /// cover keeps the count.
    ///
    /// # Example
    /// ```
    /// use ludion_engine::{Cover, CoverConfig};
    ///
    /// assert_eq!(Cover::new(CoverConfig::default()).unwrap().rebuilds(), 0);
    /// ```
    pub fn rebuilds(&self) -> u64 {
        self.rebuilds
    }

    /// The indices, ascending and each once, of the places in the cells the `[x, z]` box meets.
    /// Only occupied cells are walked: the box may be far wider than the world.
    fn near(&self, min: [f32; 2], max: [f32; 2]) -> Vec<u32> {
        let [x0, z0] = min.map(cell);
        let [x1, z1] = max.map(cell);
        let mut found: Vec<u32> = self
            .cells
            .range([x0, i32::MIN]..=[x1, i32::MAX])
            .filter(|(key, _)| (z0..=z1).contains(&key[1]))
            .flat_map(|(_, indices)| indices.iter().copied())
            .collect();
        found.sort_unstable();
        found.dedup();
        found
    }

    fn index(&mut self) {
        self.ids = self
            .places
            .iter()
            .enumerate()
            .map(|(i, place)| (place.id, i as u32))
            .collect();
        self.ids.sort_unstable();
        self.cells.clear();
        for (i, place) in self.places.iter().enumerate() {
            let x = [place.a[0], place.b[0]];
            let z = [place.a[2], place.b[2]];
            for cx in cell(x[0].min(x[1]))..=cell(x[0].max(x[1])) {
                for cz in cell(z[0].min(z[1]))..=cell(z[0].max(z[1])) {
                    self.cells.entry([cx, cz]).or_default().push(i as u32);
                }
            }
        }
    }

    /// Rebuilds when the statics, a layer or the config differ from what the places came from, and
    /// returns what to report, keyed by layer name.
    fn update(&mut self, physics: &PhysicsWorld) -> Vec<(String, Diagnostic)> {
        let fixed = QueryFilter::new().only_fixed();
        let filter = physics
            .sweep_filter(&fixed)
            .expect("a filter that names no layer");
        let solids = physics.solids(&filter);
        let layers: Vec<Option<SweepFilter>> = self
            .config
            .layers
            .iter()
            .map(|name| {
                physics
                    .sweep_filter(&fixed.clone().include_layer(name))
                    .ok()
            })
            .collect();
        if !self.stale && solids == self.solids && layers == self.layers {
            return Vec::new();
        }
        // Per known layer the entities on it, ascending; a filter with no included layer would
        // keep everything, so an unknown name has none.
        let on_layer: Vec<Vec<EntityId>> = layers
            .iter()
            .map(|layer| match layer {
                Some(filter) => physics.solids(filter).iter().map(|s| s.entity).collect(),
                None => Vec::new(),
            })
            .collect();
        let source = StaticSolids::new(physics, &solids, |solid| {
            on_layer
                .iter()
                .any(|entities| entities.binary_search(&solid.entity).is_ok())
        });
        self.places = derive_places(&source, &self.config.rules());
        self.index();
        let reports = self.reports(physics, &layers, &on_layer, !solids.is_empty());
        self.solids = solids;
        self.layers = layers;
        self.stale = false;
        self.rebuilds += 1;
        reports
    }

    fn reports(
        &self,
        physics: &PhysicsWorld,
        layers: &[Option<SweepFilter>],
        on_layer: &[Vec<EntityId>],
        any_static: bool,
    ) -> Vec<(String, Diagnostic)> {
        let mut reports = Vec::new();
        for (i, name) in self.config.layers.iter().enumerate() {
            let path = format!("/layers/{i}");
            if layers[i].is_none() {
                let filter = QueryFilter::new().include_layer(name);
                let why = physics
                    .sweep_filter(&filter)
                    .err()
                    .map_or_else(String::new, |error| error.to_string());
                let diagnostic = Diagnostic::new(
                    code::COVER_LAYER_UNKNOWN,
                    format!("the cover layer `{name}` offers nothing: the scene has no such layer"),
                )
                .with_path(path)
                .with_help(format!("{why}; `ludion explain L4151`"));
                reports.push((name.to_owned(), diagnostic));
                continue;
            }
            let entities = &on_layer[i];
            let gives_a_place = self.places.iter().any(|place| {
                place
                    .sources
                    .iter()
                    .any(|source| entities.binary_search(source).is_ok())
            });
            if !any_static || gives_a_place {
                continue;
            }
            let message = match entities.len() {
                0 => format!("no static body is on the cover layer `{name}`, so it gives no place"),
                1 => format!(
                    "1 static body is on the cover layer `{name}` and has no side a body can \
                     stand at"
                ),
                count => format!(
                    "{count} static bodies are on the cover layer `{name}` and none has a side a \
                     body can stand at"
                ),
            };
            let heights: Vec<String> = self
                .config
                .levels
                .iter()
                .map(|level| format!("{} {} m", level.name, level.height))
                .collect();
            let diagnostic = Diagnostic::new(code::COVER_LAYER_WITHOUT_SIDE, message)
                .with_path(path)
                .with_help(format!(
                    "put a static body on layer `{name}` with a side at least `min_width` {} m \
                     wide that reaches a level ({}), with floor beside it",
                    self.config.min_width,
                    heights.join(", "),
                ));
            reports.push((name.to_owned(), diagnostic));
        }
        reports
    }
}

/// From the solids and the rules to the places; nothing else may depend on how they were made.
fn derive_places(source: &impl CoverWorld, rules: &ludion_cover::CoverConfig) -> Vec<Place> {
    ludion_cover::places(source, rules)
}

fn cell(v: f32) -> i32 {
    (v / BUCKET).floor() as i32
}

/// Whether the place's standing line meets the box seen from above, and its floor the heights.
fn meets(place: &Place, min: [f32; 3], max: [f32; 3]) -> bool {
    let (low, high) = place.floor.iter().map(|point| point[1]).fold(
        (place.a[1].min(place.b[1]), place.a[1].max(place.b[1])),
        |(low, high), y| (low.min(y), high.max(y)),
    );
    if high < min[1] || low > max[1] {
        return false;
    }
    let (mut from, mut to) = (0.0f32, 1.0f32);
    for axis in [0, 2] {
        let start = place.a[axis];
        let delta = place.b[axis] - start;
        if delta == 0.0 {
            if start < min[axis] || start > max[axis] {
                return false;
            }
            continue;
        }
        let enter = (min[axis] - start) / delta;
        let leave = (max[axis] - start) / delta;
        from = from.max(enter.min(leave));
        to = to.min(enter.max(leave));
    }
    from <= to
}

/// Keeps the [`Cover`] current: the places are rebuilt whenever a static collider was added,
/// removed, moved, edited or re-layered, or the config was replaced. A tick with no such change
/// only reads the statics. A no-op in a game that configured no cover.
///
/// **Schedule it before the systems that read cover.** It reads the physics state of the last
/// completed step (the physics systems run after the game's), so a static spawned at tick N is
/// followed at tick N + 1. Only static colliders count: kinematic and rigid bodies, character
/// motors and sensors neither offer, protect nor block. A layer name the scene does not declare
/// reports `L4151` once and offers nothing.
///
/// # Example
/// ```
/// use ludion_engine::{CoverConfig, Engine, cover_update};
///
/// let engine = Engine::builder()
///     .cover(CoverConfig::default())
///     .system("cover_update", cover_update)
///     .build()
///     .unwrap();
/// # let _ = engine;
/// ```
pub fn cover_update(world: &mut World, _ctx: &SystemCtx) {
    run(world, false);
}

/// `cover_update`'s body for the built-in hosts, which extract over a world no schedule ticks:
/// before the first tick the places come from the physics the scene's load primed.
pub(crate) fn refresh(world: &mut World) {
    run(world, true);
}

fn run(world: &mut World, primed: bool) {
    let Some(mut cover) = world.remove_resource::<Cover>() else {
        return;
    };
    let physics = if primed {
        crate::ground_marker_clip::physics_of(world)
    } else {
        world.resource::<PhysicsWorld>()
    };
    let reports = physics
        .map(|physics| cover.update(physics))
        .unwrap_or_default();
    world.insert_resource(cover);
    for (layer, diagnostic) in reports {
        report_full(world, layer, diagnostic);
    }
}
