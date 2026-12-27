//! The engine's host for cover: [`Cover`] and the [`cover_update`] system, which keeps the places
//! of the static physics colliders and of the movable bodies that rest
//! ([`ludion_cover::places`]), working again only what is near a change
//! ([`ludion_cover::LocalPlaces`]).
//!
//! A game opts in with `Engine::builder().cover(config)` and schedules
//! `.system("cover_update", cover_update)` before the systems that read cover. The engine installs
//! a [`Cover`] resource at every world build, empty until the first `cover_update` that finds
//! physics. The places are derived state: not hashed, not snapshotted; the rest of a movable body
//! ([`CoverRest`](ludion_components::CoverRest)) is both. A checkpoint restore keeps the [`Cover`]
//! while the statics (shapes included), the rest states and their bodies, the layer table and the
//! config are unchanged; every other rebuild of the world gets a fresh one.

use crate::unwind::{fail_point, reset_on_unwind};
use std::collections::BTreeMap;

use ludion_components::CoverHoldReason;
pub use ludion_components::CoverSpot;
use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::ids::EntityId;
use ludion_core::math::sqrt;
use ludion_cover::{CoverWorld, Delta, LocalPlaces, Place};
use ludion_ecs::{SystemCtx, World};
use ludion_physics::{PhysicsWorld, QueryFilter, Solid, SolidPick, SweepFilter};

use crate::cover_hold;
use crate::cover_rest::{self, Movers};
use crate::cover_source::{CoverConfig, CoverSolids};
use crate::diagnostics::report_full;

/// Edge of one cell of the place index, seen from above.
const BUCKET: f32 = 16.0;
/// How much farther than asked [`Cover::spot_at`] looks, so rounding at a cell's edge drops nothing.
const SEARCH_PAD: f32 = 1.0;

/// Why one entity's solid changed what cover derives from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Why {
    Added,
    Removed,
    /// A static, or a swapped shape.
    Changed,
    /// A mover came to rest.
    Settled,
    Moving,
    Layers,
}

impl Why {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Why::Added => "added",
            Why::Removed => "removed",
            Why::Changed => "changed",
            Why::Settled => "settled",
            Why::Moving => "moving",
            Why::Layers => "layers",
        }
    }
}

/// What the last update that changed a solid did.
#[derive(Default)]
pub(crate) struct Change {
    pub(crate) delta: Delta,
    /// By ascending entity; empty when `all`.
    pub(crate) causes: Vec<(EntityId, Why)>,
    /// A first build or a new config: everything was worked.
    pub(crate) all: bool,
}

/// One [`Change`] as the `cover` trace prints it.
pub(crate) struct CoverLog {
    pub(crate) tick: u64,
    pub(crate) places: usize,
    pub(crate) removed: usize,
    pub(crate) added: usize,
    pub(crate) causes: Vec<(EntityId, Why)>,
    pub(crate) all: bool,
}

/// The opt-in `cover` trace sink: a plain resource, never hashed or snapshotted, present only while
/// traced.
#[derive(Default)]
pub(crate) struct CoverTrace {
    pub(crate) updates: Vec<CoverLog>,
}

impl CoverTrace {
    pub(crate) fn take(&mut self) -> Vec<CoverLog> {
        std::mem::take(&mut self.updates)
    }
}

/// A hold that [`cover_update`] took away this tick.
///
/// # Example
/// ```
/// use ludion_components::CoverHoldReason;
/// use ludion_engine::{CoverLost, CoverSpot};
/// use ludion_ecs::World;
///
/// let lost = CoverLost {
///     entity: World::new().spawn(),
///     spot: CoverSpot { place: 1, along: 0.0 },
///     reason: CoverHoldReason::Moving,
/// };
/// assert_eq!(lost, lost.clone());
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CoverLost {
    /// The holder.
    pub entity: EntityId,
    /// The spot it held last.
    pub spot: CoverSpot,
    /// Why it is gone.
    pub reason: CoverHoldReason,
}

/// The holds lost in the last tick of [`cover_update`]: a resource, rewritten by every ticked
/// run, neither hashed nor snapshotted. A held frame resolves nothing and leaves it empty, so
/// each loss is here for exactly one tick. The record is the
/// [`CoverHolder`](ludion_components::CoverHolder); this is that tick's convenience.
///
/// # Example
/// ```
/// use ludion_engine::{CoverConfig, CoverEvents, Engine, cover_update};
///
/// let mut engine = Engine::builder()
///     .cover(CoverConfig::default())
///     .system("cover_update", cover_update)
///     .build()
///     .unwrap();
/// engine.advance_live();
/// assert!(engine.world().resource::<CoverEvents>().unwrap().lost().is_empty());
/// ```
#[derive(Clone, Debug, Default)]
pub struct CoverEvents {
    lost: Vec<CoverLost>,
}

impl CoverEvents {
    /// The holds lost this tick, by ascending entity.
    ///
    /// # Example
    /// ```
    /// use ludion_engine::CoverEvents;
    ///
    /// assert!(CoverEvents::default().lost().is_empty());
    /// ```
    pub fn lost(&self) -> &[CoverLost] {
        &self.lost
    }
}

/// The places of the static and resting geometry: config, the list and the index over it.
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
    /// Whether each of `solids` offered.
    offers: Vec<bool>,
    layers: Vec<Option<SweepFilter>>,
    stale: bool,
    local: LocalPlaces,
    /// `(id, index into places)`, sorted.
    ids: Vec<(u64, u32)>,
    /// The indices of the places whose box meets each occupied `[x, z]` cell.
    cells: BTreeMap<[i32; 2], Vec<u32>>,
    /// The entities on any configured layer at the last rebuild, ascending.
    on_layer: Vec<EntityId>,
    rebuilds: u64,
    last: Change,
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
        let local = LocalPlaces::new(config.rules());
        Ok(Self {
            config,
            solids: Vec::new(),
            offers: Vec::new(),
            layers: Vec::new(),
            stale: true,
            local,
            ids: Vec::new(),
            cells: BTreeMap::new(),
            on_layer: Vec::new(),
            rebuilds: 0,
            last: Change::default(),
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
        self.local.places()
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
        Some(&self.places()[self.ids[at].1 as usize])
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
            .map(|i| &self.places()[i as usize])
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
            let place = &self.places()[i as usize];
            let along = nearest_along(place, point);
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
            .local
            .places()
            .iter()
            .enumerate()
            .map(|(i, place)| (place.id, i as u32))
            .collect();
        self.ids.sort_unstable();
        self.cells.clear();
        for (i, place) in self.local.places().iter().enumerate() {
            let x = [place.a[0], place.b[0]];
            let z = [place.a[2], place.b[2]];
            for cx in cell(x[0].min(x[1]))..=cell(x[0].max(x[1])) {
                for cz in cell(z[0].min(z[1]))..=cell(z[0].max(z[1])) {
                    self.cells.entry([cx, cz]).or_default().push(i as u32);
                }
            }
        }
    }

    /// Rebuilds when the statics, a resting mover, a layer or the config differ from what the
    /// places came from, and returns what to report, keyed by layer name, and whether
    /// [`last`](Self::last) is new: a solid changed, or everything was worked.
    fn update(
        &mut self,
        physics: &PhysicsWorld,
        movers: &Movers,
    ) -> (Vec<(String, Diagnostic)>, bool) {
        let fixed = QueryFilter::new().only_fixed();
        let filter = physics
            .sweep_filter(&fixed)
            .expect("a filter that names no layer");
        let mut solids = physics.solids(&filter);
        let statics: Vec<EntityId> = solids.iter().map(|s| s.entity).collect();
        solids.extend(movers.settled.iter().filter_map(|&(entity, pose)| {
            let pose = Some(pose);
            physics.solid_at(SolidPick { entity, pose }).ok()
        }));
        solids.sort_by_key(|solid| solid.entity);
        let layers: Vec<Option<SweepFilter>> = self
            .config
            .layers
            .iter()
            .map(|name| {
                physics
                    .sweep_filter(&QueryFilter::new().include_layer(name))
                    .ok()
            })
            .collect();
        if !self.stale && solids == self.solids && layers == self.layers {
            return (Vec::new(), false);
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
        let source = CoverSolids::new(physics, &solids, &movers.settled, |solid| {
            on_layer
                .iter()
                .any(|entities| entities.binary_search(&solid.entity).is_ok())
        });
        let offers: Vec<bool> = source.solids().iter().map(|s| s.offers).collect();
        // A new config, or the first update: everything is worked, whatever changed.
        let all = self.stale;
        if all {
            self.local = LocalPlaces::new(self.config.rules());
        }
        let changed = changed((&self.solids, &self.offers), (&solids, &offers));
        let causes = if all {
            Vec::new()
        } else {
            changed
                .iter()
                .map(|&entity| (entity, self.why(physics, movers, &solids, entity)))
                .collect()
        };
        let delta = self.local.update(&source, &changed);
        fail_point("cover_update");
        let new = all || !changed.is_empty();
        if new {
            self.last = Change { delta, causes, all };
        }
        self.index();
        let reports = self.reports(physics, &layers, &on_layer, &movers.all, &statics);
        let mut on_any: Vec<EntityId> = on_layer.into_iter().flatten().collect();
        on_any.sort_unstable();
        on_any.dedup();
        self.on_layer = on_any;
        self.solids = solids;
        self.offers = offers;
        self.layers = layers;
        self.stale = false;
        self.rebuilds += 1;
        (reports, new)
    }

    /// Drops everything built from the world, so the next update builds it whole: for a panic
    /// that left part of it written.
    fn reset_derived(&mut self) {
        self.local = LocalPlaces::new(self.config.rules());
        self.solids.clear();
        self.offers.clear();
        self.layers.clear();
        self.ids.clear();
        self.cells.clear();
        self.on_layer.clear();
        self.last = Change::default();
        self.stale = true;
    }

    /// Whether `entity` was on a configured layer when the places were last derived.
    pub(crate) fn on_a_layer(&self, entity: EntityId) -> bool {
        self.on_layer.binary_search(&entity).is_ok()
    }

    /// Why `entity`, whose entry differs between the last solids and `solids`, does.
    fn why(
        &self,
        physics: &PhysicsWorld,
        movers: &Movers,
        solids: &[Solid],
        entity: EntityId,
    ) -> Why {
        let find = |list: &[Solid]| {
            let at = list.binary_search_by_key(&entity, |s| s.entity).ok()?;
            Some(list[at])
        };
        let mover = movers.all.binary_search(&entity).is_ok();
        match (find(&self.solids), find(solids)) {
            (None, _) if mover => Why::Settled,
            (None, _) => Why::Added,
            (Some(_), None) if mover => Why::Moving,
            (Some(old), None) => {
                let now = physics.solid_at(SolidPick { entity, pose: None });
                match now {
                    Ok(now) if now.layers != old.layers => Why::Layers,
                    _ => Why::Removed,
                }
            }
            // The same solid under another layer table or config offers differently.
            (Some(old), Some(new)) if old.layers != new.layers || old == new => Why::Layers,
            (Some(_), Some(_)) => Why::Changed,
        }
    }

    fn reports(
        &self,
        physics: &PhysicsWorld,
        layers: &[Option<SweepFilter>],
        on_layer: &[Vec<EntityId>],
        movers: &[EntityId],
        statics: &[EntityId],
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
            // A mover on the layer may give places later, so the layer is not warned about.
            if on_layer[i].iter().any(|e| movers.binary_search(e).is_ok()) {
                continue;
            }
            let entities: Vec<EntityId> = on_layer[i]
                .iter()
                .copied()
                .filter(|entity| statics.binary_search(entity).is_ok())
                .collect();
            let gives_a_place = self.places().iter().any(|place| {
                place
                    .sources
                    .iter()
                    .any(|source| entities.binary_search(source).is_ok())
            });
            if statics.is_empty() || gives_a_place {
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

/// The entities whose solid was added, removed or changed, or that offer differently, ascending:
/// one walk over two lists in ascending entity order, each solid with whether it offers.
fn changed(before: (&[Solid], &[bool]), after: (&[Solid], &[bool])) -> Vec<EntityId> {
    let mut changed = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < before.0.len() || j < after.0.len() {
        match (before.0.get(i), after.0.get(j)) {
            (Some(old), Some(new)) if old.entity == new.entity => {
                if old != new || before.1[i] != after.1[j] {
                    changed.push(new.entity);
                }
                (i, j) = (i + 1, j + 1);
            }
            (Some(old), new) if new.is_none_or(|new| old.entity < new.entity) => {
                changed.push(old.entity);
                i += 1;
            }
            (_, new) => {
                changed.extend(new.map(|new| new.entity));
                j += 1;
            }
        }
    }
    changed
}

/// The length of the place's standing line seen from above, as [`Place::at`] measures it.
pub(crate) fn length(place: &Place) -> f32 {
    let [dx, dz] = [place.b[0] - place.a[0], place.b[2] - place.a[2]];
    sqrt(dx * dx + dz * dz)
}

/// `point` projected onto the place's line, seen from above, in metres from `a`.
pub(crate) fn nearest_along(place: &Place, point: [f32; 3]) -> f32 {
    let [dx, dz] = [place.b[0] - place.a[0], place.b[2] - place.a[2]];
    let long = length(place);
    if long > 0.0 {
        (((point[0] - place.a[0]) * dx + (point[2] - place.a[2]) * dz) / long).clamp(0.0, long)
    } else {
        0.0
    }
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

/// Keeps the [`Cover`] current: whenever a static collider was added, removed, moved, edited or
/// re-layered, or a movable body came to rest or left it, the places near it are worked again, and
/// after a replaced config all of them. A tick with no such change only reads the statics and the
/// movers. A no-op in a game that configured no cover.
///
/// **Schedule it before the systems that read cover.** It reads the physics state of the last
/// completed step (the physics systems run after the game's), so a static spawned at tick N is
/// followed at tick N + 1.
///
/// A kinematic or rigid body counts while it rests, when it is not a sensor, is on a configured
/// layer and has no `CharacterMotor` or `ThrustMotor`: after
/// [`rest_ticks`](CoverConfig::rest_ticks) below [`rest_speed`](CoverConfig::rest_speed). This
/// system writes its [`CoverRest`](ludion_components::CoverRest). A moving body neither offers,
/// protects nor blocks.
///
/// Then, on a tick the gameplay clock advances, it resolves every
/// [`CoverHolder`](ludion_components::CoverHolder) and rewrites [`CoverEvents`]. A layer name the scene does not declare reports `L4151` once and offers
/// nothing.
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
pub fn cover_update(world: &mut World, ctx: &SystemCtx) {
    run(world, Some(ctx));
}

/// `cover_update`'s body for the built-in hosts, which extract over a world no schedule ticks:
/// before the first tick the places come from the physics the scene's load primed.
/// It writes nothing and shows the statics only.
pub(crate) fn refresh(world: &mut World) {
    run(world, None);
}

fn run(world: &mut World, ticked: Option<&SystemCtx>) {
    let reports = world.resource_scope(|world, cover: &mut Option<Cover>| {
        cover
            .as_mut()
            .map(|cover| update_places(world, ticked, cover))
    });
    for (layer, diagnostic) in reports.into_iter().flatten() {
        report_full(world, layer, diagnostic);
    }
}

fn update_places(
    world: &mut World,
    ticked: Option<&SystemCtx>,
    cover: &mut Cover,
) -> Vec<(String, Diagnostic)> {
    let movers = match ticked {
        Some(ctx) => cover_rest::update(world, ctx, &cover.config),
        None => Movers::default(),
    };
    let physics = if ticked.is_some() {
        world.resource::<PhysicsWorld>()
    } else {
        crate::ground_marker_clip::physics_of(world)
    };
    let (reports, changed) = reset_on_unwind(cover, Cover::reset_derived, |cover| {
        physics
            .map(|physics| cover.update(physics, &movers))
            .unwrap_or_default()
    });
    if let Some(ctx) = ticked
        && changed
        && let Some(sink) = world.resource_mut::<CoverTrace>()
    {
        sink.updates.push(CoverLog {
            tick: ctx.frame.as_u64(),
            places: cover.places().len(),
            removed: cover.last.delta.removed.len(),
            added: cover.last.delta.added.len(),
            causes: cover.last.causes.clone(),
            all: cover.last.all,
        });
    }
    if let Some(ctx) = ticked {
        let lost = if ctx.game_advanced() {
            cover_hold::resolve(world, ctx, cover, &movers)
        } else {
            Vec::new()
        };
        world.insert_resource(CoverEvents { lost });
    }
    reports
}
