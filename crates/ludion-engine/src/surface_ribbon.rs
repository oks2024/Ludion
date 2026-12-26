//! Surface ribbons: `sample_surface_ribbons` lays each [`SurfaceRibbon`]'s path once per tick into
//! the [`SurfaceRibbonHistory`] resource, and the extract hands its chunks to the renderer.
//!
//! **One tick behind.** The pose, normal and strength of this tick are held as pending and the
//! previous tick's are laid, so a mark never runs ahead of the body drawn between two ticks.
//!
//! **Points.** A point `min_distance` or more from the last kept one is kept; a nearer one is the
//! head, drawn but not kept. No movement lays nothing.
//!
//! **Stretches.** A strength above 0 opens one, whose first point is stored at strength 0; strength
//! 0 ends it at strength 0, so both ends fade over one step.
//!
//! **Cuts and holds.** A presentation cut (`NoInterpolate`, an engine teleport) on the entity or an
//! ancestor, or a move while gameplay time is held, ends the stretch where it was: no line crosses
//! the jump.
//!
//! **Chunks.** A stretch is cut into chunks of at most [`RIBBON_CHUNK_SEGMENTS`] segments, none
//! turning 90° or more from its first. A finished chunk never changes and its id is never reused in
//! the process: the renderer caches it on the GPU by that id.
//!
//! **Not sim state.** A plain resource: no `WorldHash` term, never snapshotted, empty after a scene
//! load or `engine.restore`. To seek a recording: [`clear_ribbon`], [`append`], and a
//! `NoInterpolate` on the moved entity.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use ludion_core::collections::StableMap;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::ids::EntityId;
use ludion_core::math::glam::Vec3;
use ludion_core::time::{GameClock, GameTime, SimTime};
use ludion_ecs::{Registry, World};
use ludion_renderer::{RIBBON_CHUNK_SEGMENTS, RibbonChunk, RibbonSample, SurfaceRibbonInstance};

use crate::components::{SurfaceRibbon, register_surface_ribbon_components};
use crate::entity_list::EntityList;

/// Registers the [`SurfaceRibbon`] component for [`EngineBuilder::components`]. Opt-in, so no other
/// game's registration order or world hash moves.
///
/// ```
/// let mut registry = ludion_ecs::Registry::new();
/// ludion_engine::surface_ribbon::register(&mut registry).unwrap();
/// assert!(registry.get("SurfaceRibbon").is_some());
/// ```
///
/// [`EngineBuilder::components`]: crate::EngineBuilder::components
pub fn register(registry: &mut Registry) -> Result<(), Diagnostic> {
    register_surface_ribbon_components(registry)
}

/// One point of a path handed to [`append`], in world space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RibbonPoint {
    /// A point on the surface; a non-finite one is skipped.
    pub position: [f32; 3],
    /// The surface's normal; a zero or non-finite one falls back to the last good one.
    pub normal: [f32; 3],
    /// The opacity, `0..=1`; `0` ends the stretch.
    pub strength: f32,
}

/// An id no other chunk of this process has had.
fn next_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// The samples of the chunk being filled, none of which will change.
#[derive(Clone, Debug, Default)]
struct Filling {
    samples: Vec<RibbonSample>,
    before: Option<RibbonSample>,
}

impl Filling {
    /// Adds `sample`; the finished chunk when it lies beyond this one.
    fn push(&mut self, sample: RibbonSample) -> Option<RibbonChunk> {
        let beyond = self.samples.len() > RIBBON_CHUNK_SEGMENTS || self.turns_back(sample.position);
        let finished = beyond.then(|| self.chunk(Some(sample))).flatten();
        if finished.is_some() {
            let n = self.samples.len();
            self.before = Some(self.samples[n - 2]);
            self.samples.drain(..n - 1);
        }
        self.samples.push(sample);
        finished
    }

    /// Whether the segment to `to` heads 90° or more away from the chunk's first.
    fn turns_back(&self, to: Vec3) -> bool {
        let Some(last) = self.samples.last() else {
            return false;
        };
        let segment = to - last.position;
        let first = self
            .samples
            .windows(2)
            .map(|w| w[1].position - w[0].position)
            .find(|d| *d != Vec3::ZERO);
        first.is_some_and(|first| segment != Vec3::ZERO && first.dot(segment) <= 0.0)
    }

    /// The chunk as filled, `None` when it has no segment.
    fn chunk(&self, after: Option<RibbonSample>) -> Option<RibbonChunk> {
        (self.samples.len() >= 2)
            .then(|| RibbonChunk::new(next_id(), self.samples.clone(), self.before, after))
    }

    fn length(&self) -> f32 {
        length(&self.samples)
    }
}

fn length(samples: &[RibbonSample]) -> f32 {
    samples
        .windows(2)
        .map(|w| w[0].position.distance(w[1].position))
        .sum()
}

/// What the sampler saw last tick.
#[derive(Clone, Copy, Debug)]
struct Pending {
    at_q16: u64,
    point: RibbonSample,
}

/// One ribbon's marks.
#[derive(Clone, Debug, Default)]
struct Ribbon {
    /// The finished chunks, oldest first, each with its length.
    finished: VecDeque<(Arc<RibbonChunk>, f32)>,
    finished_length: f64,
    filling: Filling,
    /// The newest kept point, which ending its stretch may still fade; `Some` while one is open.
    last: Option<RibbonSample>,
    head: Option<RibbonSample>,
    /// The chunks still growing, as drawn: rebuilt when a point changes.
    open: Vec<Arc<RibbonChunk>>,
    changed: bool,
    pending: Option<Pending>,
    /// The last good normal.
    normal: Option<Vec3>,
}

impl Ribbon {
    fn normal(&mut self, normal: [f32; 3]) -> Vec3 {
        let unit = Vec3::from(normal).try_normalize();
        self.normal = unit.or(self.normal);
        self.normal.unwrap_or(Vec3::Y)
    }

    fn sample(&mut self, position: [f32; 3], normal: [f32; 3], strength: f32) -> RibbonSample {
        RibbonSample {
            position: Vec3::from(position),
            normal: self.normal(normal),
            strength: if strength.is_nan() {
                0.0
            } else {
                strength.clamp(0.0, 1.0)
            },
        }
    }

    fn finish(&mut self, chunk: RibbonChunk) {
        let length = length(&chunk.samples);
        self.finished_length += f64::from(length);
        self.finished.push_back((Arc::new(chunk), length));
    }

    fn fill(&mut self, sample: RibbonSample) {
        if let Some(chunk) = self.filling.push(sample) {
            self.finish(chunk);
        }
    }

    /// Keeps `point`, opening a stretch at strength 0 when none is open.
    fn keep(&mut self, mut point: RibbonSample) {
        match self.last {
            Some(last) => self.fill(last),
            None => point.strength = 0.0,
        }
        self.last = Some(point);
        self.head = None;
        self.changed = true;
    }

    /// Ends the open stretch at `end`, or else at the newest point drawn, at strength 0.
    fn close(&mut self, end: Option<RibbonSample>) {
        let Some(mut last) = self.last else {
            return;
        };
        if let Some(mut end) = end.or(self.head)
            && end.position != last.position
        {
            end.strength = 0.0;
            self.keep(end);
            last = end;
        }
        last.strength = 0.0;
        self.fill(last);
        if let Some(chunk) = self.filling.chunk(None) {
            self.finish(chunk);
        }
        self.filling = Filling::default();
        self.last = None;
        self.head = None;
        self.changed = true;
    }

    /// Lays one sampled point.
    fn lay(&mut self, point: RibbonSample, min_distance: f32) {
        if point.strength <= 0.0 {
            self.close(Some(point));
            return;
        }
        match self.last {
            Some(last) if last.position.distance(point.position) < min_distance => {
                let head = (point.position != last.position).then_some(point);
                self.changed |= head != self.head;
                self.head = head;
            }
            Some(last) if last.position == point.position => {}
            _ => self.keep(point),
        }
    }

    /// Drops the oldest chunks that `max_length` does without and rebuilds the growing ones.
    fn settle(&mut self, max_length: f32) {
        let tail = self.filling.samples.last().zip(self.last);
        let tail = tail.map_or(0.0, |(a, b)| a.position.distance(b.position));
        let open = f64::from(self.filling.length() + tail);
        while let Some(&(_, oldest)) = self.finished.front()
            && self.finished_length - f64::from(oldest) + open >= f64::from(max_length)
        {
            self.finished.pop_front();
            self.finished_length -= f64::from(oldest);
        }
        if !std::mem::take(&mut self.changed) {
            return;
        }
        self.open.clear();
        let mut filling = self.filling.clone();
        for sample in self.last.into_iter().chain(self.head) {
            self.open.extend(filling.push(sample).map(Arc::new));
        }
        self.open.extend(filling.chunk(None).map(Arc::new));
    }

    /// One tick: the entity stands at `point` at gameplay instant `at_q16`.
    fn tick(&mut self, at_q16: u64, point: RibbonSample, cut: bool, min_distance: f32) {
        let previous = self.pending.replace(Pending { at_q16, point });
        let Some(previous) = previous else {
            return;
        };
        let held = at_q16 == previous.at_q16;
        if cut || at_q16 < previous.at_q16 || (held && point.position != previous.point.position) {
            self.close(None);
        } else if !held {
            self.lay(previous.point, min_distance);
        }
    }
}

/// Every ribbon's marks, keyed by the entity carrying the [`SurfaceRibbon`]. A plain resource:
/// excluded from the `WorldHash` and from snapshots.
#[derive(Clone, Debug, Default)]
pub struct SurfaceRibbonHistory {
    ribbons: StableMap<EntityId, Ribbon>,
}

impl SurfaceRibbonHistory {
    /// `ribbon`'s chunks as drawn, oldest first, each with whether it is still growing.
    ///
    /// ```
    /// use ludion_engine::surface_ribbon::SurfaceRibbonHistory;
    /// # use ludion_core::ids::EntityId;
    /// let history = SurfaceRibbonHistory::default();
    /// assert_eq!(history.chunks(EntityId { index: 0, generation: 0 }).count(), 0);
    /// ```
    pub fn chunks(&self, ribbon: EntityId) -> impl Iterator<Item = (&Arc<RibbonChunk>, bool)> {
        self.ribbons.get(&ribbon).into_iter().flat_map(|r| {
            let finished = r.finished.iter().map(|(chunk, _)| (chunk, false));
            finished.chain(r.open.iter().map(|chunk| (chunk, true)))
        })
    }
}

fn history(world: &mut World) -> &mut SurfaceRibbonHistory {
    if world.resource::<SurfaceRibbonHistory>().is_none() {
        world.insert_resource(SurfaceRibbonHistory::default());
    }
    world
        .resource_mut::<SurfaceRibbonHistory>()
        .expect("just inserted")
}

/// Removes every mark of every ribbon.
pub fn clear(world: &mut World) {
    world.remove_resource::<SurfaceRibbonHistory>();
}

/// Removes every mark of the ribbon on `id`.
pub fn clear_ribbon(world: &mut World, id: EntityId) {
    if let Some(history) = world.resource_mut::<SurfaceRibbonHistory>() {
        history.ribbons.remove(&id);
    }
}

/// Lays `points` on the ribbon of `id` at once, as finished marks: every point that moves is kept
/// (`min_distance` does not apply), a strength of 0 splits stretches, and the call ends the last
/// stretch, so one call carries a whole recorded path. A stretch being drawn live is ended first and
/// starts afresh. Without a [`SurfaceRibbon`] on `id` nothing happens.
pub fn append(world: &mut World, id: EntityId, points: &[RibbonPoint]) {
    let Some(max_length) = world
        .get::<SurfaceRibbon>(id)
        .ok()
        .flatten()
        .map(|r| r.max_length)
    else {
        return;
    };
    let ribbon = history(world).ribbons.entry(id).or_default();
    ribbon.close(None);
    for point in points {
        if !Vec3::from(point.position).is_finite() {
            continue;
        }
        let sample = ribbon.sample(point.position, point.normal, point.strength);
        ribbon.lay(sample, 0.0);
    }
    ribbon.close(None);
    ribbon.settle(max_length);
}

/// Lays one tick of every [`SurfaceRibbon`] at sim time `sim_now`, ascending entity order, and drops
/// the marks of entities that lost theirs. One count in a world with no ribbon.
pub(crate) fn sample_surface_ribbons(world: &mut World, sim_now: SimTime) {
    if world.component_count::<SurfaceRibbon>() == 0
        && world.resource::<SurfaceRibbonHistory>().is_none()
    {
        return;
    }
    let ids: Vec<EntityId> = world
        .query_ids::<(&SurfaceRibbon,)>()
        .map(|(id, _)| id)
        .collect();
    let instant = world.resource::<GameClock>().map_or_else(
        || GameTime::from(sim_now),
        |clock| clock.game_instant(sim_now),
    );
    // Taken out so the ribbons can be written while the world is read.
    let mut history = world
        .remove_resource::<SurfaceRibbonHistory>()
        .unwrap_or_default();
    let stale: Vec<EntityId> = history
        .ribbons
        .keys()
        .filter(|id| ids.binary_search(id).is_err())
        .copied()
        .collect();
    for id in stale {
        history.ribbons.remove(&id);
    }
    for id in ids {
        let Some(component) = world.get::<SurfaceRibbon>(id).ok().flatten() else {
            continue;
        };
        let cut = !crate::interpolation::snap_set(world, std::iter::once(id)).is_empty();
        let position = crate::parent_joint::posed_point(world, id, instant)
            .filter(|p| Vec3::from(*p).is_finite());
        let ribbon = history.ribbons.entry(id).or_default();
        match position {
            Some(position) => {
                let point = ribbon.sample(position, component.normal, component.strength);
                ribbon.tick(instant.as_q16(), point, cut, component.min_distance);
            }
            None => {
                ribbon.close(None);
                ribbon.pending = None;
            }
        }
        ribbon.settle(component.max_length);
    }
    world.insert_resource(history);
}

/// The chunks of every visible ribbon in `ids` order, oldest first, in world space.
pub(crate) fn extract_surface_ribbons(
    world: &World,
    ids: &EntityList,
    visibility: &crate::hierarchy::FrameVisibility,
) -> Vec<SurfaceRibbonInstance> {
    let Some(history) = world.resource::<SurfaceRibbonHistory>() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (_, id) in ids.with::<SurfaceRibbon>(world) {
        let Some(ribbon) = world.get::<SurfaceRibbon>(id).ok().flatten() else {
            continue;
        };
        if visibility.hidden(id) {
            continue;
        }
        out.extend(
            history
                .chunks(id)
                .map(|(chunk, open)| SurfaceRibbonInstance {
                    chunk: Arc::clone(chunk),
                    open,
                    width: ribbon.width,
                    color: ribbon.color,
                    roughness: ribbon.roughness,
                }),
        );
    }
    out
}
