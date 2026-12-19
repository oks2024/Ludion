//! Trails: `sample_trails` records each [`Trail`]'s one or two sockets once per tick into the
//! [`TrailHistory`] resource, and [`trail_points`] hands that history to the renderer as a
//! [`TrailStrip`], which fades and clips it.
//!
//! **Sampling.** At the frame boundary, host phase, once per tick, in ascending entity order. Each
//! socket's point is the melee socket's pose (the clip-posed joint, rest on a miss), so the ribbon
//! runs exactly where a melee sweep on the same joint hits. Samples are stamped with gameplay time
//! in Q16, so slow motion packs them closer in time (the trail stretches) and a held clock pushes
//! nothing new (the trail freezes).
//!
//! **Cuts.** A presentation cut (`NoInterpolate`, an engine teleport) on the trail, either socket or
//! any of their `Parent` ancestors clears that trail's history before the tick's sample, so the
//! band restarts at the new position instead of sweeping across the jump.
//!
//! **Not sim state.** [`TrailHistory`] is a plain resource: no `WorldHash` term, never snapshotted.
//! A rebuilt world (`scene.load`, `engine.restore`) starts with an empty trail.

use std::collections::VecDeque;

use ludion_core::codes::code;
use ludion_core::collections::StableMap;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::ids::EntityId;
use ludion_core::math::glam::Vec3;
use ludion_core::time::{GameClock, GameTime, Q16_PER_TICK, SimTime, TickRate};
use ludion_ecs::{Registry, World};
use ludion_renderer::{TrailPoint, TrailRibbon, TrailStrip};

use crate::components::{ParticleBlend, TRAIL_MAX_SAMPLES, Trail, register_trail_components};
use crate::diagnostics::{is_latched, report};
use crate::entity_list::EntityList;

/// Registers the [`Trail`] component for [`EngineBuilder::components`]. Opt-in, so no other game's
/// registration order or world hash moves.
///
/// ```
/// let mut registry = ludion_ecs::Registry::new();
/// ludion_engine::trail::register(&mut registry).unwrap();
/// assert!(registry.get("Trail").is_some());
/// ```
///
/// [`EngineBuilder::components`]: crate::EngineBuilder::components
pub fn register(registry: &mut Registry) -> Result<(), Diagnostic> {
    register_trail_components(registry)
}

/// One sample of a trail: its socket points at gameplay instant `at_q16`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrailSample {
    /// Gameplay time in Q16 ticks.
    pub at_q16: u64,
    /// The tip socket's world point.
    pub tip: [f32; 3],
    /// The base socket's world point; equal to `tip` for a trail with no `base`.
    pub base: [f32; 3],
}

/// A trail's sample history, oldest first, at most [`TRAIL_MAX_SAMPLES`] long.
///
/// A full ring is thinned rather than truncated: its older half loses the samples where they are
/// densest, so it keeps its time span at an even, coarser resolution and a long `life` at a high
/// tick rate or in slow motion still reaches its tail.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TrailRing {
    samples: VecDeque<TrailSample>,
}

impl TrailRing {
    /// Appends `sample`. A full ring first drops a quarter of its samples from its older half, one
    /// at a time: the one whose neighbours are closest in time, the oldest of equals. It never
    /// drops the two oldest, so the gap to the one the renderer clips the tail against does not
    /// widen. A sample not newer than the newest is ignored, so a held clock freezes the trail.
    pub fn push(&mut self, sample: TrailSample) {
        if self
            .samples
            .back()
            .is_some_and(|newest| sample.at_q16 <= newest.at_q16)
        {
            return;
        }
        if self.samples.len() == TRAIL_MAX_SAMPLES {
            for _ in 0..TRAIL_MAX_SAMPLES / 4 {
                self.drop_densest();
            }
        }
        self.samples.push_back(sample);
    }

    fn drop_densest(&mut self) {
        let span = |i: &usize| self.samples[i + 1].at_q16 - self.samples[i - 1].at_q16;
        if let Some(index) = (2..self.samples.len() / 2).min_by_key(span) {
            self.samples.remove(index);
        }
    }

    /// Drops every sample at least `keep_q16` old at `now_q16` except the newest of them, which
    /// the renderer clips the tail against.
    pub fn prune(&mut self, now_q16: u64, keep_q16: u64) {
        let expired = |s: &TrailSample| now_q16.saturating_sub(s.at_q16) >= keep_q16;
        while self.samples.len() >= 2 && expired(&self.samples[1]) {
            self.samples.pop_front();
        }
    }

    /// The samples, oldest first.
    pub fn samples(&self) -> impl DoubleEndedIterator<Item = &TrailSample> + ExactSizeIterator {
        self.samples.iter()
    }

    /// How many samples the ring holds.
    pub fn len(&self) -> usize {
        self.samples.len()
    }

    /// Whether the ring holds no sample.
    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }
}

/// How long [`TrailRing::prune`] keeps a sample: `life` seconds in Q16 ticks at `rate`, rounded up,
/// plus one tick, so a present instant up to a tick before the newest still reaches its tail.
pub fn keep_q16(life_s: f32, rate: TickRate) -> u64 {
    (f64::from(life_s) / rate.seconds_per_tick() * Q16_PER_TICK as f64) as u64 + 1 + Q16_PER_TICK
}

/// Every trail's history, keyed by the entity carrying the [`Trail`]. A plain resource: excluded
/// from the `WorldHash` and from snapshots; inserted by the first `sample_trails` that finds a
/// trail.
#[derive(Clone, Debug, Default)]
pub struct TrailHistory {
    rings: StableMap<EntityId, TrailRing>,
}

impl TrailHistory {
    /// `trail`'s history, if it has been sampled.
    pub fn ring(&self, trail: EntityId) -> Option<&TrailRing> {
        self.rings.get(&trail)
    }
}

/// `samples` newest first, each aged in gameplay seconds at `now`.
pub fn trail_points(samples: &TrailRing, now: GameTime) -> Vec<TrailPoint> {
    let seconds_per_q16 = now.rate().seconds_per_tick() as f32 / Q16_PER_TICK as f32;
    samples
        .samples()
        .rev()
        .map(|s| TrailPoint {
            tip: s.tip,
            base: s.base,
            age: now.as_q16().saturating_sub(s.at_q16) as f32 * seconds_per_q16,
        })
        .collect()
}

/// One [`TrailStrip`] per visible [`Trail`] in `ids` order with at least two samples, aged at
/// gameplay instant `now`, with the entity carrying each. Points are relative to `origin`; the
/// history they are copied from stays in world space.
pub(crate) fn extract_trails(
    world: &World,
    ids: &EntityList,
    visibility: &crate::hierarchy::FrameVisibility,
    now: GameTime,
    origin: Vec3,
) -> (Vec<TrailStrip>, Vec<EntityId>) {
    let Some(history) = world.resource::<TrailHistory>() else {
        return (Vec::new(), Vec::new());
    };
    let mut strips = Vec::new();
    let mut keys = Vec::new();
    for (_, id) in ids.with::<Trail>(world) {
        let Some(trail) = world.get::<Trail>(id).ok().flatten() else {
            continue;
        };
        let Some(ring) = history.ring(id) else {
            continue;
        };
        if visibility.hidden(id) {
            continue;
        }
        if ring.len() < 2 {
            continue;
        }
        let mut points = trail_points(ring, now);
        for point in &mut points {
            point.tip = (Vec3::from(point.tip) - origin).to_array();
            point.base = (Vec3::from(point.base) - origin).to_array();
        }
        strips.push(TrailStrip {
            points,
            time: now.seconds(),
            life: trail.life,
            color: trail.color,
            additive: trail.blend == ParticleBlend::Additive,
            medium: trail.medium.unwrap_or(1.0),
            end_color: trail.end_color,
            ribbon: trail.width.map(|width| TrailRibbon {
                width,
                end_width: trail.end_width.unwrap_or(width),
            }),
        });
        keys.push(id);
    }
    (strips, keys)
}

/// Samples every [`Trail`]'s sockets at sim time `sim_now`, ascending entity order, into
/// [`TrailHistory`], then prunes each ring to its trail's `life`. A socket that is dead or has no
/// `Transform` raises `L2115` once per trail and socket and skips the sample. Rings of entities
/// that lost their `Trail` are dropped, and a trail cut this tick starts a new ring. Free in a world
/// with no trail.
pub(crate) fn sample_trails(world: &mut World, sim_now: SimTime) {
    let ids: Vec<EntityId> = world.query_ids::<(&Trail,)>().map(|(id, _)| id).collect();
    if ids.is_empty() && world.resource::<TrailHistory>().is_none() {
        return;
    }
    let instant = world.resource::<GameClock>().map_or_else(
        || GameTime::from(sim_now),
        |clock| clock.game_instant(sim_now),
    );
    let mut pushes = Vec::with_capacity(ids.len());
    let mut cut = Vec::new();
    let mut misses = Vec::new();
    for id in &ids {
        let Some(trail) = world.get::<Trail>(*id).ok().flatten() else {
            continue;
        };
        let sockets = [*id, trail.tip].into_iter().chain(trail.base);
        if !crate::interpolation::snap_set(world, sockets).is_empty() {
            cut.push(*id);
        }
        let point = |socket| crate::parent_joint::posed_point(world, socket, instant);
        let base = trail.base.map(|socket| (socket, point(socket)));
        match (point(trail.tip), base) {
            (Some(tip), None | Some((_, Some(_)))) => pushes.push((
                *id,
                TrailSample {
                    at_q16: instant.as_q16(),
                    tip,
                    base: base.and_then(|(_, at)| at).unwrap_or(tip),
                },
                keep_q16(trail.life, instant.rate()),
            )),
            (tip, base) => {
                if tip.is_none() {
                    misses.push((*id, "tip", trail.tip));
                }
                if let Some((socket, None)) = base {
                    misses.push((*id, "base", socket));
                }
            }
        }
    }
    for (trail, name, socket) in misses {
        report_missing(world, trail, name, socket);
    }
    let history = match world.resource_mut::<TrailHistory>() {
        Some(history) => history,
        None => {
            world.insert_resource(TrailHistory::default());
            world.resource_mut::<TrailHistory>().expect("just inserted")
        }
    };
    let stale: Vec<EntityId> = history
        .rings
        .keys()
        .filter(|id| ids.binary_search(id).is_err())
        .copied()
        .collect();
    for id in stale {
        history.rings.remove(&id);
    }
    for id in cut {
        history.rings.remove(&id);
    }
    for (id, sample, life) in pushes {
        let ring = history.rings.entry(id).or_default();
        ring.push(sample);
        ring.prune(instant.as_q16(), life);
    }
}

/// `L2115`, once per trail and socket.
fn report_missing(world: &mut World, trail: EntityId, name: &str, socket: EntityId) {
    let key = format!("{trail}/{name}");
    if is_latched(world, code::TRAIL_SOCKET_MISSING, &key) {
        return;
    }
    let label = crate::scene_physics::entity_label(world, trail);
    report(
        world,
        code::TRAIL_SOCKET_MISSING,
        key,
        format!(
            "{label}'s Trail `{name}` socket {socket} is dead or has no `Transform`; the trail \
             skips its samples until it resolves"
        ),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: TickRate = TickRate::DEFAULT;

    fn sample(tick_q16: u64, x: f32) -> TrailSample {
        TrailSample {
            at_q16: tick_q16,
            tip: [x, 1.0, 0.0],
            base: [x, 0.0, 0.0],
        }
    }

    /// A ring with one sample per tick at `step_q16`, ticks `0..n`, the tip at `x = tick`.
    fn ring(n: u64, step_q16: u64) -> TrailRing {
        let mut ring = TrailRing::default();
        for tick in 0..n {
            ring.push(sample(tick * step_q16, tick as f32));
        }
        ring
    }

    #[test]
    fn a_held_clock_pushes_one_sample() {
        let mut ring = TrailRing::default();
        ring.push(sample(5, 0.0));
        ring.push(sample(5, 1.0));
        ring.push(sample(4, 2.0));
        assert_eq!(ring.len(), 1);
        assert_eq!(ring.samples().next().unwrap().tip[0], 0.0);
    }

    #[test]
    fn a_full_ring_decimates_its_older_half() {
        let ring = ring(TRAIL_MAX_SAMPLES as u64 + 10, Q16_PER_TICK);
        assert!(ring.len() <= TRAIL_MAX_SAMPLES);
        let xs: Vec<f32> = ring.samples().map(|s| s.tip[0]).collect();
        assert_eq!(xs[0], 0.0);
        assert_eq!(*xs.last().unwrap(), (TRAIL_MAX_SAMPLES + 9) as f32);
        assert!(xs.windows(2).all(|w| w[0] < w[1]), "{xs:?}");
    }

    #[test]
    fn decimation_is_deterministic() {
        let a = ring(3 * TRAIL_MAX_SAMPLES as u64, Q16_PER_TICK / 3);
        let b = ring(3 * TRAIL_MAX_SAMPLES as u64, Q16_PER_TICK / 3);
        assert_eq!(a, b);
    }

    /// Runs a trail for `ticks` ticks at `rate` with `step_q16` gameplay Q16 per tick, pushing and
    /// pruning as the sampler does, and returns the ring and the last instant.
    fn run(ticks: u64, step_q16: u64, life: f32, rate: TickRate) -> (TrailRing, GameTime) {
        let mut ring = TrailRing::default();
        let keep = keep_q16(life, rate);
        for tick in 0..ticks {
            ring.push(sample(tick * step_q16, tick as f32));
            ring.prune(tick * step_q16, keep);
        }
        (ring, GameTime::from_q16((ticks - 1) * step_q16, rate))
    }

    /// The oldest point is past `life` by a tick, so the renderer clips the tail at exactly
    /// `life` even a tick before `now`.
    fn assert_reaches_life(ring: &TrailRing, now: GameTime, life: f32) {
        let points = trail_points(ring, now);
        let tick = now.rate().seconds_per_tick() as f32;
        let oldest = points.last().unwrap().age;
        assert!(oldest >= life + tick - 1e-4, "{oldest} < {life} + {tick}");
        assert!(points.windows(2).all(|w| w[0].age < w[1].age));
    }

    #[test]
    fn a_long_life_in_slow_motion_reaches_its_tail() {
        // life 2 s at scale 0.25 and 60 Hz spans 480 ticks, past the 256-sample cap.
        let life = 2.0;
        let (ring, now) = run(720, Q16_PER_TICK / 4, life, RATE);
        assert!(ring.len() <= TRAIL_MAX_SAMPLES);
        assert_reaches_life(&ring, now, life);
    }

    #[test]
    fn a_long_life_at_240_hz_reaches_its_tail() {
        let life = 2.0;
        let (ring, now) = run(720, Q16_PER_TICK, life, TickRate::hz_of(240));
        assert!(ring.len() <= TRAIL_MAX_SAMPLES);
        assert_reaches_life(&ring, now, life);
    }

    #[test]
    fn a_thinned_ring_leaves_no_ancient_sample_behind() {
        let (life, rate) = (8.0, TickRate::hz_of(120));
        let keep = keep_q16(life, rate);
        // The coarsest spacing 256 samples need over 961 ticks is 4; thinning stays near it.
        let spacing = 16 * Q16_PER_TICK;
        for ticks in [5_000, 10_000] {
            let (ring, _) = run(ticks, Q16_PER_TICK, life, rate);
            let now = (ticks - 1) * Q16_PER_TICK;
            let at: Vec<u64> = ring.samples().map(|s| s.at_q16).collect();
            assert!(now - at[1] < keep);
            assert!(now - at[0] < keep + (at[1] - at[0]));
            assert!(now - at[0] <= keep + spacing, "{}", now - at[0]);
            assert!(at.windows(2).all(|w| w[1] - w[0] <= spacing), "{at:?}");
        }
    }

    #[test]
    fn prune_keeps_the_newest_expired_sample() {
        let mut ring = ring(10, Q16_PER_TICK);
        ring.prune(9 * Q16_PER_TICK, 3 * Q16_PER_TICK);
        let xs: Vec<f32> = ring.samples().map(|s| s.tip[0]).collect();
        assert_eq!(xs, [6.0, 7.0, 8.0, 9.0]);
    }
}
