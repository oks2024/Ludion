//! Where a [`PlaybackClock`] stands: the instant a closed form is evaluated at.

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::ids::EntityId;
use ludion_core::time::{FrameIndex, GameClock, GameTime, SimTime, TickRate};
use ludion_ecs::World;

use crate::components::{Animation, PlaybackClock, Playhead};
use crate::entity_list::EntityList;

/// An instant on a [`PlaybackClock`]: a gameplay or sim [`GameTime`], or a playhead position.
///
/// A [`GameTime`] stays its exact Q16 count; a playhead position is a signed `f64` of ticks, so it
/// may stand before zero.
///
/// ```
/// use ludion_core::time::{FrameIndex, GameTime, TickRate};
/// use ludion_engine::ClockInstant;
///
/// let game = ClockInstant::from(GameTime::from_ticks(90, TickRate::DEFAULT));
/// let playhead = ClockInstant::at(90.0, TickRate::DEFAULT);
/// assert_eq!(game.ticks(), playhead.ticks());
/// assert_eq!(ClockInstant::at(-4.0, TickRate::DEFAULT).ticks_since(FrameIndex::new(6)), -10.0);
/// ```
#[derive(Clone, Copy, Debug)]
pub struct ClockInstant(Repr);

#[derive(Clone, Copy, Debug)]
enum Repr {
    Exact(GameTime),
    Position { ticks: f64, rate: TickRate },
}

impl ClockInstant {
    /// The position `ticks` on a playhead, read at `rate`.
    ///
    /// ```
    /// use ludion_core::time::TickRate;
    /// use ludion_engine::ClockInstant;
    /// assert_eq!(ClockInstant::at(-0.5, TickRate::DEFAULT).ticks(), -0.5);
    /// ```
    pub fn at(ticks: f64, rate: TickRate) -> Self {
        ClockInstant(Repr::Position { ticks, rate })
    }

    /// The instant in ticks, fractions included.
    ///
    /// ```
    /// use ludion_core::time::{GameTime, TickRate};
    /// use ludion_engine::ClockInstant;
    /// let half = ClockInstant::from(GameTime::from_q16(32768, TickRate::DEFAULT));
    /// assert_eq!(half.ticks(), 0.5);
    /// ```
    pub fn ticks(self) -> f64 {
        match self.0 {
            Repr::Exact(time) => time.as_q16() as f64 / 65536.0,
            Repr::Position { ticks, .. } => ticks,
        }
    }

    /// Ticks from `started` to this instant, negative before it.
    ///
    /// ```
    /// use ludion_core::time::{FrameIndex, SimTime, TickRate};
    /// use ludion_engine::ClockInstant;
    /// let now = ClockInstant::from(SimTime::from_ticks(10, TickRate::DEFAULT));
    /// assert_eq!(now.ticks_since(FrameIndex::new(4)), 6.0);
    /// ```
    pub fn ticks_since(self, started: FrameIndex) -> f64 {
        match self.0 {
            Repr::Exact(time) => time.ticks_since(started),
            Repr::Position { ticks, .. } => ticks - started.as_u64() as f64,
        }
    }

    /// The tick rate the instant counts in.
    ///
    /// ```
    /// use ludion_core::time::TickRate;
    /// use ludion_engine::ClockInstant;
    /// assert_eq!(ClockInstant::at(0.0, TickRate::DEFAULT).rate(), TickRate::DEFAULT);
    /// ```
    pub fn rate(self) -> TickRate {
        match self.0 {
            Repr::Exact(time) => time.rate(),
            Repr::Position { rate, .. } => rate,
        }
    }
}

impl ClockInstant {
    /// The instant as a [`GameTime`], for closed forms whose stamps are all `>= 0`: a position
    /// before zero reads as zero, then truncates to Q16.
    pub(crate) fn to_game_time(self) -> GameTime {
        match self.0 {
            Repr::Exact(time) => time,
            Repr::Position { ticks, rate } => {
                GameTime::from_q16((ticks.max(0.0) * 65536.0) as u64, rate)
            }
        }
    }
}

impl From<GameTime> for ClockInstant {
    fn from(time: GameTime) -> Self {
        ClockInstant(Repr::Exact(time))
    }
}

impl From<SimTime> for ClockInstant {
    fn from(time: SimTime) -> Self {
        ClockInstant(Repr::Exact(GameTime::from(time)))
    }
}

/// The instants a frame's clocks stand at.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Clocks {
    /// The sim tick.
    pub(crate) real: GameTime,
    /// The gameplay instant, fractions included.
    pub(crate) game: GameTime,
}

impl Clocks {
    /// The clocks of the world at sim time `now`; with no `GameClock`, gameplay time is sim time.
    pub(crate) fn at(world: &World, now: SimTime) -> Self {
        Clocks {
            real: GameTime::from(now),
            game: world
                .resource::<GameClock>()
                .map_or_else(|| GameTime::from(now), |clock| clock.game_instant(now)),
        }
    }

    /// Where `clock` stands; `None` when its playhead does not resolve.
    pub(crate) fn instant(&self, world: &World, clock: PlaybackClock) -> Option<ClockInstant> {
        match clock {
            PlaybackClock::Real => Some(self.real.into()),
            PlaybackClock::Game => Some(self.game.into()),
            PlaybackClock::Playhead(id) => {
                playhead_at(world, id).map(|at| ClockInstant::at(at, self.game.rate()))
            }
        }
    }
}

/// The clock of `id`'s `Animation`, which its layers and IK follow; `game` without one. Leaves
/// the read unrecorded, so a sim system needs no query declaration for it.
pub(crate) fn clip_clock(world: &World, id: EntityId) -> PlaybackClock {
    world
        .get_unrecorded::<Animation>(id)
        .ok()
        .flatten()
        .map_or(PlaybackClock::Game, |animation| animation.clock)
}

fn playhead_at(world: &World, id: EntityId) -> Option<f64> {
    let playhead = world.get::<Playhead>(id).ok().flatten()?;
    Some(playhead.at).filter(|at| at.is_finite())
}

/// Latches `L2310` for `id`'s `component` when `clock` names a playhead with no position, with
/// `outcome` saying what is drawn instead.
pub(crate) fn report_unresolved(
    world: &World,
    id: EntityId,
    clock: PlaybackClock,
    component: &str,
    key_suffix: &str,
    outcome: &str,
    degraded: &mut Vec<(String, Diagnostic)>,
) {
    let PlaybackClock::Playhead(playhead) = clock else {
        return;
    };
    if playhead_at(world, playhead).is_some() {
        return;
    }
    let key = crate::diagnostics::offender_key(world, id);
    degraded.push((
        format!("{key}/{key_suffix}"),
        Diagnostic::new(
            code::PLAYHEAD_UNRESOLVED,
            format!(
                "{id}'s `{component}` clock names {playhead}, which has no finite `Playhead`; \
                 {outcome}"
            ),
        )
        .with_help("point the clock at a live entity with a `Playhead`; `ludion explain L2310`"),
    ));
}

/// Latches `L2310` for every `Animation` whose playhead does not resolve.
pub(crate) fn report_clips(
    world: &World,
    ids: &EntityList,
    degraded: &mut Vec<(String, Diagnostic)>,
) {
    if world.component_count::<Animation>() == 0 {
        return;
    }
    for (_, id) in ids.with::<Animation>(world) {
        let Ok(Some(animation)) = world.get::<Animation>(id) else {
            continue;
        };
        report_unresolved(
            world,
            id,
            animation.clock,
            "Animation",
            "animation-playhead",
            "its rest pose or authored frame is drawn",
            degraded,
        );
    }
}
