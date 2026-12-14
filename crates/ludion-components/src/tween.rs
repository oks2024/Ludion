//! The world motion components: [`Tween`], closed-form tracks over a `Transform`, a `Sprite` and a
//! `Mesh`, and [`Playhead`], a clock the game writes.

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::ids::EntityId;
use ludion_core::number::engine_number;
use ludion_ecs::SemanticValidate;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::ui::{
    UiEase, UiTweenRepeat, is_default_ease, is_default_repeat, is_one_f32, is_zero_u64, one_f32,
};

/// What a [`TweenTrack`] animates. Each field **replaces** the stored value it names.
///
/// ```
/// use ludion_components::tween::TweenField;
///
/// assert_eq!(TweenField::Translation.arity(), 3);
/// assert_eq!(TweenField::Color.arity(), 4);
/// assert_eq!(TweenField::Flash.arity(), 1);
/// assert_eq!(TweenField::Emissive.arity(), 1);
/// ```
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TweenField {
    /// `Transform.translation` (3).
    Translation,
    /// `Transform.rotation`, Euler XYZ degrees (3).
    Rotation,
    /// `Transform.scale` (3).
    Scale,
    /// `Sprite.color`, or the entity's `Mesh.color` without a `Sprite`, linear RGBA (4).
    Color,
    /// `Sprite.flash`, or the entity's `Mesh.flash` without a `Sprite` (1).
    Flash,
    /// `Mesh.emissive` (1), validated `>= 0`.
    Emissive,
}

impl TweenField {
    /// How many numbers `from` and `to` hold for this field.
    ///
    /// ```
    /// assert_eq!(ludion_components::tween::TweenField::Scale.arity(), 3);
    /// ```
    pub fn arity(self) -> usize {
        match self {
            TweenField::Translation | TweenField::Rotation | TweenField::Scale => 3,
            TweenField::Color => 4,
            TweenField::Flash | TweenField::Emissive => 1,
        }
    }
}

/// The clock a [`Tween`] measures its tracks on, in ticks.
///
/// ```
/// use ludion_components::tween::TweenClock;
/// use ludion_core::ids::EntityId;
///
/// let clock: TweenClock = serde_json::from_value(serde_json::json!({
///     "playhead": { "index": 4, "generation": 0 }
/// })).unwrap();
/// assert_eq!(clock, TweenClock::Playhead(EntityId::new(4, 0)));
/// assert_eq!(TweenClock::default(), TweenClock::Real);
/// ```
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum TweenClock {
    /// The sim tick: keeps running while a `GameClock` holds the game. The default.
    #[default]
    Real,
    /// The gameplay instant, fractions of a tick included: stands still while a `GameClock` holds the
    /// game and runs smoothly under slow motion.
    Game,
    /// The `at` of the [`Playhead`] on this entity, which may be the tweened entity itself.
    Playhead(#[schemars(with = "ludion_ecs::EntityRefSelfSchema")] EntityId),
}

/// One animated field of a [`Tween`].
///
/// ```
/// use ludion_components::tween::{TweenField, TweenTrack};
///
/// let track: TweenTrack = serde_json::from_value(serde_json::json!({
///     "field": "flash", "from": [1.0], "to": [0.0]
/// })).unwrap();
/// assert_eq!(track.field, TweenField::Flash);
/// assert_eq!((track.start, track.duration), (0, 1.0));
/// ```
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct TweenTrack {
    /// What the track animates.
    pub field: TweenField,
    /// The value at `start`: `field.arity()` numbers.
    pub from: Vec<f32>,
    /// The value at `start + duration`: `field.arity()` numbers.
    pub to: Vec<f32>,
    /// The tick the track starts at, on the tween's clock (default `0`).
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub start: u64,
    /// Length in seconds, `>= 0` (default `1`). `0` jumps to `to` at `start`.
    #[serde(default = "one_f32", skip_serializing_if = "is_one_f32")]
    #[schemars(range(min = 0.0))]
    pub duration: f32,
    /// The easing curve (default `linear`).
    #[serde(default, skip_serializing_if = "is_default_ease")]
    pub ease: UiEase,
    /// What happens after `duration` (default `once`).
    #[serde(default, skip_serializing_if = "is_default_repeat")]
    pub repeat: UiTweenRepeat,
}

/// Animates a world entity's `Transform`, `Sprite` and `Mesh` closed-form from a clock position.
/// Nothing is written back: `extract` samples the tracks when it draws, so the stored components,
/// and the world hash, are what they would be without it.
///
/// Among the tracks on one field, the one with the latest `start` not after the clock position plays;
/// before the first `start` the first track's `from` holds, and after a `once` track ends its `to`
/// holds until the next one starts. Two tracks on one field with the same `start`, a wrong arity, a
/// non-finite value, a negative `emissive` or a negative `duration` are `L1640`. `color`/`flash`
/// with neither a `Sprite` nor a `Mesh`, or `emissive` without a `Mesh` or on a mesh that authors
/// its own material, is skipped with `L2311`.
///
/// ```yaml
/// components:
///   Transform: { translation: [0.0, 1.0, 0.0] }
///   Sprite: { size: [1.0, 1.0] }
///   Tween:
///     clock: game
///     tracks:
///       - { field: translation, from: [0.0, 1.0, 0.0], to: [4.0, 1.0, 0.0], duration: 0.5, ease: out_quad }
///       - { field: flash, from: [1.0], to: [0.0], start: 30, duration: 0.25 }
/// ```
///
/// ```
/// use ludion_components::tween::{Tween, TweenClock};
///
/// let tween: Tween = serde_json::from_value(serde_json::json!({
///     "tracks": [{ "field": "scale", "from": [1.0, 1.0, 1.0], "to": [2.0, 2.0, 2.0] }]
/// })).unwrap();
/// assert_eq!(tween.clock, TweenClock::Real);
/// assert_eq!(tween.tracks.len(), 1);
/// ```
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
pub struct Tween {
    /// The clock every track is measured on (default `real`).
    #[serde(default, skip_serializing_if = "is_default_clock")]
    pub clock: TweenClock,
    /// The animated fields (default none).
    #[serde(default)]
    pub tracks: Vec<TweenTrack>,
}

/// A clock position the game writes, in ticks. A [`Tween`] on `clock: { playhead: ... }` draws the
/// value at `at`, so `at` may run at any rate, stand still, run backward or jump.
///
/// ```yaml
/// components:
///   Playhead: { at: 0.0 }
/// ```
///
/// ```
/// use ludion_components::tween::Playhead;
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
    /// use ludion_components::tween::Playhead;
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

fn is_default_clock(value: &TweenClock) -> bool {
    *value == TweenClock::default()
}

fn non_finite(value: &Value) -> bool {
    value
        .as_f64()
        .map(engine_number)
        .is_some_and(|n| !n.is_finite())
}

impl SemanticValidate for Tween {
    /// Rejects a track whose `from`/`to` length is not its field's arity, a non-finite number, a
    /// negative `emissive` or `duration`, or a `field` and `start` an earlier track already has
    /// (`L1640`, pointers `/tracks/{n}/from`, `/tracks/{n}/to/{i}`, `/tracks/{n}/duration`,
    /// `/tracks/{n}/start`). A wrong *shape* is the schema's job.
    fn validate_semantics(value: &Value) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        let mut reject = |pointer: String, what: String| {
            out.push(
                Diagnostic::new(code::TWEEN_INVALID, what)
                    .with_path(pointer)
                    .with_help("fix the track; `ludion explain L1640`"),
            );
        };
        let mut starts: Vec<(&str, u64)> = Vec::new();
        let tracks = value.get("tracks").and_then(Value::as_array);
        for (n, track) in tracks.into_iter().flatten().enumerate() {
            let name = track.get("field").and_then(Value::as_str);
            let field = track
                .get("field")
                .and_then(|v| TweenField::deserialize(v).ok());
            for key in ["from", "to"] {
                let Some(items) = track.get(key).and_then(Value::as_array) else {
                    continue;
                };
                if let Some(arity) = field.map(TweenField::arity)
                    && items.len() != arity
                {
                    reject(
                        format!("/tracks/{n}/{key}"),
                        format!(
                            "track {n} `{key}` has {} numbers but its field takes {arity}",
                            items.len()
                        ),
                    );
                }
                for (i, v) in items.iter().enumerate() {
                    let pointer = format!("/tracks/{n}/{key}/{i}");
                    let number = v.as_f64().map(engine_number);
                    if non_finite(v) {
                        reject(
                            pointer,
                            format!("track {n} `{key}` component {i} must be finite"),
                        );
                    } else if field == Some(TweenField::Emissive) && number.is_some_and(|x| x < 0.0)
                    {
                        reject(
                            pointer,
                            format!(
                                "track {n} `{key}` component {i} must be at least 0 for `emissive`"
                            ),
                        );
                    }
                }
            }
            if let Some(duration) = track.get("duration").and_then(Value::as_f64) {
                let duration = engine_number(duration);
                if !duration.is_finite() || duration < 0.0 {
                    reject(
                        format!("/tracks/{n}/duration"),
                        format!("track {n} `duration` must be finite and at least 0 seconds"),
                    );
                }
            }
            let start = match track.get("start") {
                Some(start) => start.as_u64(),
                None => Some(0),
            };
            if let (Some(name), Some(start)) = (name, start) {
                if starts.contains(&(name, start)) {
                    reject(
                        format!("/tracks/{n}/start"),
                        format!(
                            "track {n} animates `{name}` from tick {start}, as an earlier track does"
                        ),
                    );
                }
                starts.push((name, start));
            }
        }
        out
    }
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

    fn paths(diagnostics: &[Diagnostic], code: &str) -> Vec<String> {
        assert!(
            diagnostics.iter().all(|d| d.code.as_str() == code),
            "{diagnostics:?}"
        );
        diagnostics.iter().filter_map(|d| d.path.clone()).collect()
    }

    #[test]
    fn a_bad_track_is_l1640_at_its_pointer() {
        let value = json!({ "tracks": [
            { "field": "translation", "from": [0.0, 0.0], "to": [1.0, 1.0, 1e39] },
            { "field": "flash", "from": [0.0], "to": [1.0], "duration": -1.0 },
            { "field": "color", "from": [1.0, 1.0, 1.0, 1.0], "to": [1.0], "start": 3 },
        ]});
        assert_eq!(
            paths(&Tween::validate_semantics(&value), "L1640"),
            [
                "/tracks/0/from",
                "/tracks/0/to/2",
                "/tracks/1/duration",
                "/tracks/2/to",
            ]
        );
    }

    #[test]
    fn a_negative_emissive_is_l1640() {
        let track = |from: f32, to: f32| {
            json!({ "tracks": [
                { "field": "emissive", "from": [from], "to": [to] }
            ]})
        };
        assert_eq!(
            paths(&Tween::validate_semantics(&track(-0.5, 1.0)), "L1640"),
            ["/tracks/0/from/0"]
        );
        assert!(Tween::validate_semantics(&track(0.0, 4.0)).is_empty());
    }

    #[test]
    fn two_tracks_on_one_field_from_one_start_are_l1640() {
        let track = |field: &str, start: u64| json!({ "field": field, "from": [0.0], "to": [1.0], "start": start });
        let value = json!({ "tracks": [
            { "field": "flash", "from": [0.0], "to": [1.0] },
            track("flash", 5),
            track("flash", 0),
        ]});
        assert_eq!(
            paths(&Tween::validate_semantics(&value), "L1640"),
            ["/tracks/2/start"]
        );
    }

    #[test]
    fn a_non_finite_playhead_is_l1641() {
        let diagnostics = Playhead::validate_semantics(&json!({ "at": 1e39 }));
        assert_eq!(paths(&diagnostics, "L1641"), ["/at"]);
        assert!(Playhead::validate_semantics(&json!({ "at": -12.5 })).is_empty());
    }

    #[test]
    fn the_playhead_clock_is_a_marked_entity_reference() {
        let registry = crate::builtin_registry();
        let refs = registry.get("Tween").expect("registered").entity_refs();
        assert_eq!(
            refs.iter().map(|r| r.suffix.as_str()).collect::<Vec<_>>(),
            ["/clock/playhead"]
        );
    }
}
