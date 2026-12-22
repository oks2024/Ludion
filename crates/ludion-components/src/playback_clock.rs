//! The clocks a component plays on: [`PlaybackClock`], which names one, and [`Playhead`], a clock
//! the game writes.

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::ids::EntityId;
use ludion_core::number::engine_number;
use ludion_ecs::SemanticValidate;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The clock a component plays on, in ticks. Each component states its own default.
///
/// ```
/// use ludion_components::playback_clock::PlaybackClock;
/// use ludion_core::ids::EntityId;
///
/// let clock: PlaybackClock = serde_json::from_value(serde_json::json!({
///     "playhead": { "index": 4, "generation": 0 }
/// })).unwrap();
/// assert_eq!(clock, PlaybackClock::Playhead(EntityId::new(4, 0)));
/// ```
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PlaybackClock {
    /// The sim tick: keeps running while a `GameClock` holds the game.
    Real,
    /// The gameplay instant, fractions of a tick included: stands still while a `GameClock` holds the
    /// game and runs smoothly under slow motion.
    Game,
    /// The `at` of the [`Playhead`] on this entity, which may be the playing entity itself.
    Playhead(#[schemars(with = "ludion_ecs::EntityRefSelfSchema")] EntityId),
}

/// A clock position the game writes, in ticks. A component on `clock: { playhead: ... }` draws the
/// state at `at`, so `at` may run at any rate, stand still, run backward or jump.
///
/// ```yaml
/// components:
///   Playhead: { at: 0.0 }
/// ```
///
/// ```
/// use ludion_components::playback_clock::Playhead;
///
/// let playhead: Playhead = serde_json::from_value(serde_json::json!({})).unwrap();
/// assert_eq!(playhead.at, 0.0);
/// ```
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Default)]
pub struct Playhead {
    /// The position, in ticks; fractions are meaningful (default `0`).
    #[serde(default)]
    pub at: f64,
}

impl Playhead {
    /// Moves the position by `rate` ticks per tick over `ticks` ticks. Any rate is allowed: a
    /// per-tick system passes its tempo and `1.0`.
    ///
    /// ```
    /// use ludion_components::playback_clock::Playhead;
    ///
    /// let mut playhead = Playhead { at: 10.0 };
    /// playhead.advance(2.0, 1.0);
    /// assert_eq!(playhead.at, 12.0);
    /// playhead.advance(0.0, 1.0);
    /// assert_eq!(playhead.at, 12.0);
    /// playhead.advance(-1.0, 4.0);
    /// assert_eq!(playhead.at, 8.0);
    /// ```
    pub fn advance(&mut self, rate: f64, ticks: f64) {
        self.at += rate * ticks;
    }
}

pub(crate) fn real_clock() -> PlaybackClock {
    PlaybackClock::Real
}

pub(crate) fn is_real_clock(value: &PlaybackClock) -> bool {
    *value == PlaybackClock::Real
}

pub(crate) fn game_clock() -> PlaybackClock {
    PlaybackClock::Game
}

pub(crate) fn is_game_clock(value: &PlaybackClock) -> bool {
    *value == PlaybackClock::Game
}

pub(crate) fn non_finite(value: &Value) -> bool {
    value
        .as_f64()
        .map(engine_number)
        .is_some_and(|n| !n.is_finite())
}

impl SemanticValidate for Playhead {
    /// Rejects a non-finite `at` (`L1641`, pointer `/at`).
    fn validate_semantics(value: &Value) -> Vec<Diagnostic> {
        value
            .get("at")
            .filter(|at| non_finite(at))
            .map(|_| {
                Diagnostic::new(code::PLAYHEAD_INVALID, "the `Playhead` `at` must be finite")
                    .with_path("/at")
                    .with_help("write a finite tick count; `ludion explain L1641`")
            })
            .into_iter()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_non_finite_playhead_is_l1641() {
        let diagnostics = Playhead::validate_semantics(&json!({ "at": 1e39 }));
        assert_eq!(
            diagnostics
                .iter()
                .map(|d| (d.code.as_str(), d.path.as_deref()))
                .collect::<Vec<_>>(),
            [("L1641", Some("/at"))]
        );
        assert!(Playhead::validate_semantics(&json!({ "at": -12.5 })).is_empty());
    }
}
