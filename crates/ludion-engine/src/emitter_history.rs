//! The release history of `space: world` emitters: `sample_emitters` records, once per tick at
//! the frame boundary, one self-contained record per tick that released particles, into the
//! [`EmitterHistory`] resource. Drawing is then a closed form of (record, index, now) in
//! [`particles`](crate::particles), and needs no cut, hold or rate logic. Memory is bounded by the
//! per-emitter particle cap.
//!
//! **Settings.** The whole component is captured at release; only `texture` and `flipbook` are read
//! live, one texture being resolved per emitter per frame.
//!
//! **Clock.** The instant is that of the emitter's own clock: `game` freezes under a hold and slows
//! with a slowed clock, `real` keeps releasing and ageing through a hold. If `clock` changes, or the
//! instant goes backward, the history restarts empty. A `playhead` clock is not sampled (`L2119`).
//!
//! **Held tick** (the instant of the last sample): nothing is released, but the pose is taken, so a
//! move or a cut during a hold leaves no line on resume.
//!
//! **Cut** (`NoInterpolate` or an engine teleport on the emitter or an ancestor): nothing continuous
//! is released that tick; earlier particles stay. **First sample** (after a load, a restore or a
//! spawn): only the pose is taken, so a world emitter starts empty.
//!
//! **Burst.** Released at the sample instant and pose once per `started` value, when `started` is at
//! or before the instant and no more than a tick before the previous one: a stamp of the current
//! frame fires that tick, and an old stamp does not fire again after a restore.
//!
//! **Duration.** Above zero and finite, only the part of a tick inside
//! `[started, started + duration]` releases.
//!
//! **Hidden** (`Visibility`) emitters keep recording. A despawned emitter, a removed component or
//! `space: local` drops the history. The newest
//! [`PARTICLE_MAX_LIVE_PER_EMITTER`] released particles win, continuous first and then bursts.
//!
//! **Not sim state.** A plain resource: no `WorldHash` term, never snapshotted.

use std::collections::VecDeque;
use std::sync::Arc;

use ludion_core::collections::StableMap;
use ludion_core::ids::EntityId;
use ludion_core::math::glam::{Quat, Vec3};
use ludion_core::math::sqrt;
use ludion_core::time::{FrameIndex, GameTime, Q16_PER_TICK, SimTime, TickRate};
use ludion_ecs::World;
use ludion_sim::SimDriver;

use crate::components::{
    PARTICLE_MAX_LIVE_PER_EMITTER, ParticleEmitter, ParticleSpace, PlaybackClock,
};
use crate::playback_clock::Clocks;

/// Where an emitter stood, in world space.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ReleasePose {
    pub(crate) translation: Vec3,
    pub(crate) rotation: Quat,
    /// The uniform scale: the x axis, as `space: local` reads `Transform.scale`.
    pub(crate) scale: f32,
}

impl ReleasePose {
    /// The pose `u` of the way from `self` to `to`.
    pub(crate) fn lerp(self, to: ReleasePose, u: f32) -> ReleasePose {
        ReleasePose {
            translation: self.translation + (to.translation - self.translation) * u,
            rotation: nlerp(self.rotation, to.rotation, u),
            scale: self.scale + (to.scale - self.scale) * u,
        }
    }

    fn is_finite(&self) -> bool {
        self.translation.is_finite() && self.rotation.is_finite() && self.scale.is_finite()
    }
}

/// The normalised lerp from `from` to `to` by the shorter way, component by component in a fixed
/// order: glam's own rounds differently per SIMD backend.
fn nlerp(from: Quat, to: Quat, u: f32) -> Quat {
    let (a, b) = (from.to_array(), to.to_array());
    let dot = a[0] * b[0] + a[1] * b[1] + a[2] * b[2] + a[3] * b[3];
    let sign = if dot < 0.0 { -1.0 } else { 1.0 };
    let q: [f32; 4] = std::array::from_fn(|i| a[i] + (sign * b[i] - a[i]) * u);
    let length = sqrt(q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]);
    Quat::from_array(q.map(|c| c / length))
}

/// The continuous particles one tick released.
#[derive(Clone, Debug)]
pub(crate) struct StreamRecord {
    /// The part of the tick that released, on the emitter's clock in Q16 ticks.
    pub(crate) from_q16: u64,
    pub(crate) to_q16: u64,
    /// The emission phase at `from_q16` and `to_q16`, in particles since the history began.
    pub(crate) phase: [f64; 2],
    /// The emitter's pose at `from_q16` and `to_q16`.
    pub(crate) pose: [ReleasePose; 2],
    /// The emitter's velocity over the tick, in units per second of its clock.
    pub(crate) velocity: Vec3,
    pub(crate) settings: Arc<ParticleEmitter>,
}

impl StreamRecord {
    /// The first and last particle index this record released.
    pub(crate) fn indices(&self) -> std::ops::RangeInclusive<i64> {
        self.phase[0].floor() as i64 + 1..=self.phase[1].floor() as i64
    }

    fn count(&self) -> i64 {
        self.phase[1].floor() as i64 - self.phase[0].floor() as i64
    }
}

/// One burst.
#[derive(Clone, Debug)]
pub(crate) struct BurstRecord {
    pub(crate) at_q16: u64,
    /// The index of its first particle; bursts number on from one another.
    pub(crate) base: i64,
    pub(crate) count: u32,
    pub(crate) pose: ReleasePose,
    pub(crate) velocity: Vec3,
    pub(crate) settings: Arc<ParticleEmitter>,
}

/// One emitter's history, oldest first.
#[derive(Clone, Debug)]
pub(crate) struct EmitterRing {
    clock: PlaybackClock,
    last: Option<(u64, ReleasePose)>,
    /// The component as last captured, shared by the records taken while it did not change.
    settings: Option<Arc<ParticleEmitter>>,
    phase: f64,
    burst_base: i64,
    burst_done: Option<FrameIndex>,
    pub(crate) stream: VecDeque<StreamRecord>,
    pub(crate) bursts: VecDeque<BurstRecord>,
}

impl EmitterRing {
    fn new(clock: PlaybackClock) -> Self {
        EmitterRing {
            clock,
            last: None,
            settings: None,
            phase: 0.0,
            burst_base: 0,
            burst_done: None,
            stream: VecDeque::new(),
            bursts: VecDeque::new(),
        }
    }

    /// The clock the records were taken on.
    pub(crate) fn clock(&self) -> PlaybackClock {
        self.clock
    }

    fn stream_count(&self) -> i64 {
        self.stream.iter().map(StreamRecord::count).sum()
    }

    fn burst_count(&self) -> i64 {
        self.bursts.iter().map(|b| i64::from(b.count)).sum()
    }

    /// How many of the oldest continuous and burst particles the per-emitter cap leaves out.
    pub(crate) fn excess(&self) -> (i64, i64) {
        let cap = i64::from(PARTICLE_MAX_LIVE_PER_EMITTER);
        let (stream, bursts) = (self.stream_count(), self.burst_count());
        let room = cap - stream.min(cap);
        ((stream - cap).max(0), (bursts - room).max(0))
    }

    /// How many particles the ring holds, within the cap.
    pub(crate) fn released(&self) -> usize {
        let (stream, bursts) = self.excess();
        (self.stream_count() - stream + self.burst_count() - bursts) as usize
    }

    /// Drops the records whose youngest particle has outlived its longest life, then the oldest
    /// ones wholly beyond the cap.
    fn prune(&mut self, now_q16: u64, rate: TickRate) {
        let alive = |settings: &ParticleEmitter, to_q16: u64| {
            let life = f64::from(settings.life[0].max(settings.life[1]).max(0.0));
            let age = now_q16.saturating_sub(to_q16) as f64;
            age < life * f64::from(rate.hz()) * Q16_PER_TICK as f64
        };
        self.stream.retain(|r| alive(&r.settings, r.to_q16));
        self.bursts.retain(|b| alive(&b.settings, b.at_q16));

        let cap = i64::from(PARTICLE_MAX_LIVE_PER_EMITTER);
        let mut stream = self.stream_count();
        while let Some(oldest) = self.stream.front()
            && stream - oldest.count() >= cap
        {
            stream -= oldest.count();
            self.stream.pop_front();
        }
        let room = cap - stream.min(cap);
        let mut bursts = self.burst_count();
        while let Some(oldest) = self.bursts.front()
            && bursts - i64::from(oldest.count) >= room
        {
            bursts -= i64::from(oldest.count);
            self.bursts.pop_front();
        }
    }

    /// The emitter as sampled at instant `at` standing at `pose`.
    fn sample(&mut self, emitter: &ParticleEmitter, at: GameTime, pose: ReleasePose, cut: bool) {
        let (rate, at) = (at.rate(), at.as_q16());
        let last = self.last.replace((at, pose));
        if last.is_some_and(|(prev_at, _)| prev_at == at) {
            return;
        }
        let prev_at = last.map_or(at, |(prev_at, _)| prev_at);
        // The pose the release may start from; `None` on a first sample or a cut.
        let from_pose = last.filter(|_| !cut);
        let velocity = from_pose.map_or(Vec3::ZERO, |(_, from)| {
            let seconds = (at - prev_at) as f64 / Q16_PER_TICK as f64 * rate.seconds_per_tick();
            (pose.translation - from.translation) / seconds as f32
        });
        let settings = match &self.settings {
            Some(settings) if **settings == *emitter => Arc::clone(settings),
            _ => Arc::new(emitter.clone()),
        };
        self.settings = Some(Arc::clone(&settings));
        let started = emitter.started.as_u64().saturating_mul(Q16_PER_TICK);

        if let Some((_, from_pose)) = from_pose {
            let (mut from, mut to) = (prev_at, at);
            if emitter.duration > 0.0 && emitter.duration.is_finite() {
                let span = f64::from(emitter.duration) * f64::from(rate.hz()) * Q16_PER_TICK as f64;
                from = from.max(started);
                to = to.min(started.saturating_add(span as u64));
            }
            if to > from && emitter.rate.is_finite() && emitter.rate > 0.0 {
                // The division comes last, so whole counts per window are exact.
                let released = (f64::from(emitter.rate) * (to - from) as f64
                    / (Q16_PER_TICK as f64 * f64::from(rate.hz())))
                .min(f64::from(PARTICLE_MAX_LIVE_PER_EMITTER));
                let phase = [self.phase, self.phase + released];
                self.phase = phase[1];
                if phase[1].floor() > phase[0].floor() {
                    let posed = |q16: u64| {
                        from_pose.lerp(
                            pose,
                            ((q16 - prev_at) as f64 / (at - prev_at) as f64) as f32,
                        )
                    };
                    self.stream.push_back(StreamRecord {
                        from_q16: from,
                        to_q16: to,
                        phase,
                        pose: [posed(from), posed(to)],
                        velocity,
                        settings: Arc::clone(&settings),
                    });
                }
            }
        }

        if emitter.burst > 0
            && started <= at
            && self.burst_done != Some(emitter.started)
            // `started` is a floored stamp: a slowed clock's fraction must not age it.
            && started.saturating_add(Q16_PER_TICK) >= prev_at / Q16_PER_TICK * Q16_PER_TICK
        {
            let count = emitter.burst.min(PARTICLE_MAX_LIVE_PER_EMITTER);
            self.bursts.push_back(BurstRecord {
                at_q16: at,
                base: self.burst_base,
                count,
                pose,
                velocity,
                settings,
            });
            self.burst_base += i64::from(count);
            self.burst_done = Some(emitter.started);
        }
    }
}

/// Every `space: world` emitter's release history, keyed by the entity carrying the
/// [`ParticleEmitter`]. A plain resource: excluded from the `WorldHash` and from snapshots; inserted
/// by the first tick that finds a world emitter.
#[derive(Clone, Debug, Default)]
pub struct EmitterHistory {
    rings: StableMap<EntityId, EmitterRing>,
}

impl EmitterHistory {
    /// How many particles `emitter`'s history holds, within the per-emitter cap.
    ///
    /// ```
    /// use ludion_engine::Engine;
    /// use ludion_engine::emitter_history::EmitterHistory;
    ///
    /// let mut engine = Engine::builder().build().unwrap();
    /// engine
    ///     .load_inline_scene(
    ///         "format: 1\nentities:\n  - components:\n      Transform: {}\n      \
    ///          ParticleEmitter:\n        space: world\n",
    ///     )
    ///     .unwrap();
    /// for _ in 0..4 {
    ///     engine.advance_live();
    /// }
    /// let id = engine.world().entities().next().unwrap();
    /// let history = engine.world().resource::<EmitterHistory>().unwrap();
    /// assert!(history.released(id) > 0);
    /// ```
    pub fn released(&self, emitter: EntityId) -> usize {
        self.rings.get(&emitter).map_or(0, EmitterRing::released)
    }

    pub(crate) fn ring(&self, emitter: EntityId) -> Option<&EmitterRing> {
        self.rings.get(&emitter)
    }
}

/// `entity`'s world pose at gameplay instant `instant`; identity without a `Transform`, `None` when
/// it is not finite.
fn release_pose(world: &World, entity: EntityId, instant: GameTime) -> Option<ReleasePose> {
    let pose = match crate::parent_joint::posed_affine(world, entity, instant) {
        Some(affine) => {
            let trs = affine.to_trs_lossy();
            ReleasePose {
                translation: Vec3::from(trs.translation),
                rotation: Quat::from_array(trs.rotation),
                scale: trs.scale[0],
            }
        }
        None => ReleasePose {
            translation: Vec3::ZERO,
            rotation: Quat::IDENTITY,
            scale: 1.0,
        },
    };
    pose.is_finite().then_some(pose)
}

/// One tick of a bare host's driver, tracked as the engine tracks its own: cuts cleared and
/// [`tick_motion`](crate::tick_motion) around the tick, then [`sample_emitters`], as the engine's
/// frame boundary does; `false` when no tick was left to run. Every host that steps a [`SimDriver`]
/// and then extracts ticks through this, or its world emitters draw nothing and nothing blurs.
pub(crate) fn advance_sampled(driver: &mut SimDriver) -> bool {
    if crate::interpolation::will_tick(driver.run_state()) {
        crate::interpolation::clear_cuts(driver.world_mut());
        crate::tick_motion::before_tick(driver.world_mut());
    }
    let ran = driver.advance();
    if ran {
        let now = driver.time();
        crate::tick_motion::after_tick(driver.world_mut(), now.ticks());
        sample_emitters(driver.world_mut(), now);
    }
    ran
}

/// Samples every `space: world` [`ParticleEmitter`] at sim time `sim_now`, ascending entity order,
/// into [`EmitterHistory`], and drops the history of every other entity.
pub(crate) fn sample_emitters(world: &mut World, sim_now: SimTime) {
    if world.component_count::<ParticleEmitter>() == 0
        && world.resource::<EmitterHistory>().is_none()
    {
        return;
    }
    let ids: Vec<EntityId> = world
        .query_ids::<(&ParticleEmitter,)>()
        .filter(|(_, (emitter,))| {
            emitter.space == ParticleSpace::World
                && !matches!(emitter.clock, PlaybackClock::Playhead(_))
        })
        .map(|(id, _)| id)
        .collect();
    if ids.is_empty() && world.resource::<EmitterHistory>().is_none() {
        return;
    }
    // Taken out so the rings can be written while the world is read.
    let mut history = world
        .remove_resource::<EmitterHistory>()
        .unwrap_or_default();
    let stale: Vec<EntityId> = history
        .rings
        .keys()
        .filter(|id| ids.binary_search(id).is_err())
        .copied()
        .collect();
    for id in stale {
        history.rings.remove(&id);
    }
    let clocks = Clocks::at(world, sim_now);
    for id in ids {
        let Some(emitter) = world.get::<ParticleEmitter>(id).ok().flatten() else {
            continue;
        };
        let at = match emitter.clock {
            PlaybackClock::Real => clocks.real,
            _ => clocks.game,
        };
        let cut = !crate::interpolation::snap_set(world, std::iter::once(id)).is_empty();
        let ring = history
            .rings
            .entry(id)
            .or_insert_with(|| EmitterRing::new(emitter.clock));
        let backward = ring.last.is_some_and(|(last_at, _)| at.as_q16() < last_at);
        if ring.clock != emitter.clock || backward {
            *ring = EmitterRing::new(emitter.clock);
        }
        match release_pose(world, id, clocks.game) {
            Some(pose) => ring.sample(emitter, at, pose, cut),
            None => ring.last = None,
        }
        ring.prune(at.as_q16(), at.rate());
    }
    world.insert_resource(history);
}
