//! [`AiRate`]: how often an agent's `update` callbacks run.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// How often an agent with an [`AiRate`] runs its `update` callbacks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AiLevel {
    /// Every gameplay tick, as without an `AiRate`.
    #[default]
    Full,
    /// Once every `period_ticks`, on the tick `now % period == entity index % period`.
    Reduced,
    /// Never: the agent's squad thinks for it (the `Group` entity's own mind runs as usual).
    /// Without a live `Group` it runs as `Reduced` and raises `L4126` (or only `L4122` when its
    /// `GroupMember` names a dead group).
    GroupOnly,
}

impl AiLevel {
    /// The serde name, for traces.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            AiLevel::Full => "full",
            AiLevel::Reduced => "reduced",
            AiLevel::GroupOnly => "group_only",
        }
    }
}

const DEFAULT_PERIOD: u32 = 4;

fn default_period() -> u32 {
    DEFAULT_PERIOD
}

fn is_default_period(p: &u32) -> bool {
    *p == DEFAULT_PERIOD
}

fn is_full(level: &AiLevel) -> bool {
    *level == AiLevel::Full
}

/// An agent's AI update level: gates the `update` callbacks of every `Mind` on the entity. Start,
/// `enter`/`exit` and inbox events are never gated: an event is handled the tick it arrives.
///
/// An agent without `AiRate` updates every tick. Registered as `"AiRate"` by
/// [`register_machine`](crate::register_machine); `period_ticks: 0` loads and runs as 1, with the
/// `L4125` warning on the agent's first dispatch.
///
/// # Example
///
/// ```
/// use ludion_ai::{AiLevel, AiRate, Cx, Machine, Mind, Step, ai_tick};
/// use ludion_core::time::{FrameIndex, TickRate};
/// use ludion_ecs::{SystemCtx, World};
/// use schemars::JsonSchema;
/// use serde::{Deserialize, Serialize};
///
/// #[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
/// struct Seen(Vec<u64>);
///
/// #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
/// enum Idle { Root }
///
/// impl Machine for Idle {
///     type Blackboard = Seen;
///     type Event = ();
///     const NAME: &'static str = "Idle";
///     const ROOT: Self = Idle::Root;
///     const ALL: &'static [Self] = &[Idle::Root];
///     fn parent(_: Self) -> Option<Self> { None }
///     fn update(cx: &mut Cx<'_, Self>, _: Self) -> Step<Self> {
///         cx.bb.0.push(cx.ctx.game_time.ticks());
///         Step::Stay
///     }
/// }
///
/// let mut world = World::new();
/// let agent = world.spawn(); // entity index 0: phase 0
/// world.insert(agent, Mind::<Idle>::default()).unwrap();
/// world.insert(agent, AiRate { level: AiLevel::Reduced, period_ticks: 4 }).unwrap();
/// for frame in 0..10 {
///     ai_tick::<Idle>(&mut world, &SystemCtx::new(FrameIndex::new(frame), TickRate::DEFAULT));
/// }
/// assert_eq!(world.component::<Seen>(agent).unwrap().0, [0, 4, 8]);
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AiRate {
    /// The update level (default `full`).
    #[serde(default, skip_serializing_if = "is_full")]
    pub level: AiLevel,
    /// Gameplay ticks between two `reduced` updates (default 4, at least 1).
    #[serde(default = "default_period", skip_serializing_if = "is_default_period")]
    pub period_ticks: u32,
}

impl Default for AiRate {
    fn default() -> Self {
        AiRate {
            level: AiLevel::Full,
            period_ticks: DEFAULT_PERIOD,
        }
    }
}

/// Whether a rated agent of entity `index` updates at `now`, given the tick of its last update:
/// once per tick at most, on its phase tick, or as soon as `period` ticks have passed since the
/// last one (a level change or a scaled clock can skip the phase tick). `period` 0 runs as 1.
///
/// The one cadence rule: `ai_tick` gates `update` callbacks with it and the engine's `nav_steer`
/// gates a rated agent's steering with it, so a mind and its legs share the phase tick.
pub fn due(period: u32, index: u32, now: u64, updated: Option<u64>) -> bool {
    let p = u64::from(period.max(1));
    updated != Some(now)
        && (now % p == u64::from(index) % p || updated.is_some_and(|u| now.saturating_sub(u) >= p))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase_ticks_are_staggered_by_index() {
        let ticks = |index| {
            let mut updated = None;
            (0..12)
                .filter(|&now| {
                    let run = due(4, index, now, updated);
                    if run {
                        updated = Some(now);
                    }
                    run
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(ticks(0), [0, 4, 8]);
        assert_eq!(ticks(1), [1, 5, 9]);
        assert_eq!(ticks(6), [2, 6, 10]);
    }

    #[test]
    fn once_per_tick_and_catch_up() {
        assert!(!due(4, 0, 8, Some(8)));
        assert!(due(4, 1, 9, Some(5)));
        assert!(!due(4, 1, 8, Some(5)));
        // The phase tick was skipped: the catch-up runs it the first tick past the period.
        assert!(due(4, 1, 10, Some(5)));
        assert!(due(1, 7, 3, Some(2)));
        assert!(due(0, 7, 3, Some(2)));
    }
}
