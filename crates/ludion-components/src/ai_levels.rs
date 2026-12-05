//! The [`AiFocus`] and [`AiLevels`] components, and their opt-in
//! [`register_ai_levels_components`].

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_ecs::{Registry, SemanticValidate};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Marks a hero: an entity whose distance sets the update level of every `AiRate` agent around
/// it. Authored `AiFocus: {}`; a field-less flag, so any extra field raises the ordinary `L1014`.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, Default, PartialEq, Eq)]
// A zero-field struct's derived schema omits `properties`, and the unknown-field check only fires
// when it is present; forcing the empty map keeps `AiFocus: { x: 1 }` an ordinary `L1014`.
#[schemars(extend("properties" = serde_json::json!({})))]
pub struct AiFocus {}

/// The distance bands of the AI level driver, on one director entity. Every field is optional;
/// the defaults are shown:
///
/// ```yaml
/// AiLevels:
///   near_m: 20                          # closer than this to a hero: full
///   mid_m: 60                           # closer than this: reduced at mid_period_ticks
///   hysteresis_m: 4                     # a band is left only this far past its edge
///   mid_period_ticks: 4
///   far_period_ticks: 8                 # beyond mid_m: group_only, or reduced at this period
///   perceiver_period_ticks: [1, 4, 8]   # optional, absent by default: near, mid, far
/// ```
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AiLevels {
    /// Metres from the nearest hero inside which an agent runs `full` (default `20`, at most
    /// [`MAX_DISTANCE_M`]).
    #[serde(default = "default_near", skip_serializing_if = "is_default_near")]
    pub near_m: f32,
    /// Metres from the nearest hero inside which an agent runs `reduced` at `mid_period_ticks`
    /// (default `60`, at least `near_m`, at most [`MAX_DISTANCE_M`]).
    #[serde(default = "default_mid", skip_serializing_if = "is_default_mid")]
    pub mid_m: f32,
    /// Metres past a band's edge an agent must go before it leaves that band (default `4`).
    #[serde(
        default = "default_hysteresis",
        skip_serializing_if = "is_default_hysteresis"
    )]
    pub hysteresis_m: f32,
    /// The `reduced` period of the mid band (default `4`, at least 1).
    #[serde(
        default = "default_mid_period",
        skip_serializing_if = "is_default_mid_period"
    )]
    pub mid_period_ticks: u32,
    /// The `reduced` period of the far band for an agent in no live group (default `8`, at least 1).
    #[serde(
        default = "default_far_period",
        skip_serializing_if = "is_default_far_period"
    )]
    pub far_period_ticks: u32,
    /// When set, the near, mid and far band also write `Perceiver.period_ticks` (each at least 1);
    /// `mid_period_ticks` and `far_period_ticks` must then differ.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub perceiver_period_ticks: Option<[u32; 3]>,
}

/// The largest `near_m` or `mid_m` accepted, so a squared band edge stays finite in `f32`.
pub const MAX_DISTANCE_M: f32 = 1e6;

const DEFAULT_NEAR: f32 = 20.0;
const DEFAULT_MID: f32 = 60.0;
const DEFAULT_HYSTERESIS: f32 = 4.0;
const DEFAULT_MID_PERIOD: u32 = 4;
const DEFAULT_FAR_PERIOD: u32 = 8;

fn default_near() -> f32 {
    DEFAULT_NEAR
}
fn default_mid() -> f32 {
    DEFAULT_MID
}
fn default_hysteresis() -> f32 {
    DEFAULT_HYSTERESIS
}
fn default_mid_period() -> u32 {
    DEFAULT_MID_PERIOD
}
fn default_far_period() -> u32 {
    DEFAULT_FAR_PERIOD
}
fn is_default_near(v: &f32) -> bool {
    v.to_bits() == DEFAULT_NEAR.to_bits()
}
fn is_default_mid(v: &f32) -> bool {
    v.to_bits() == DEFAULT_MID.to_bits()
}
fn is_default_hysteresis(v: &f32) -> bool {
    v.to_bits() == DEFAULT_HYSTERESIS.to_bits()
}
fn is_default_mid_period(v: &u32) -> bool {
    *v == DEFAULT_MID_PERIOD
}
fn is_default_far_period(v: &u32) -> bool {
    *v == DEFAULT_FAR_PERIOD
}

impl Default for AiLevels {
    fn default() -> Self {
        Self {
            near_m: DEFAULT_NEAR,
            mid_m: DEFAULT_MID,
            hysteresis_m: DEFAULT_HYSTERESIS,
            mid_period_ticks: DEFAULT_MID_PERIOD,
            far_period_ticks: DEFAULT_FAR_PERIOD,
            perceiver_period_ticks: None,
        }
    }
}

impl SemanticValidate for AiFocus {
    fn validate_semantics(_value: &Value) -> Vec<Diagnostic> {
        Vec::new()
    }
}

impl SemanticValidate for AiLevels {
    /// `L4127` at each field's JSON Pointer for a non-positive `near_m`, a `mid_m` below `near_m`,
    /// a `near_m` or `mid_m` above [`MAX_DISTANCE_M`], a negative `hysteresis_m`, a period of 0, a
    /// non-finite number, or equal mid and far periods with `perceiver_period_ticks` set.
    fn validate_semantics(value: &Value) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        let number = |field: &str| value.get(field).and_then(crate::as_stored_f32);
        let max = f64::from(MAX_DISTANCE_M);
        let near = number("near_m");
        let near_ok = near.filter(|n| n.is_finite() && *n > 0.0 && *n <= max);
        if let Some(n) = near
            && near_ok.is_none()
        {
            out.push(invalid(
                "/near_m",
                n,
                &format!("a finite value above 0 and at most {max}"),
            ));
        }
        let floor = near_ok.unwrap_or(f64::from(DEFAULT_NEAR));
        if let Some(n) = number("mid_m") {
            if !(n.is_finite() && n >= floor && n <= max) {
                out.push(invalid(
                    "/mid_m",
                    n,
                    &format!("a finite value of at least `near_m` ({floor}) and at most {max}"),
                ));
            }
        } else if floor > f64::from(DEFAULT_MID) {
            out.push(invalid(
                "/mid_m",
                DEFAULT_MID,
                &format!("a finite value of at least `near_m` ({floor}) and at most {max}"),
            ));
        }
        if let Some(n) = number("hysteresis_m")
            && !(n.is_finite() && n >= 0.0)
        {
            out.push(invalid("/hysteresis_m", n, "a finite value of 0 or more"));
        }
        for field in ["mid_period_ticks", "far_period_ticks"] {
            if value.get(field).and_then(Value::as_u64) == Some(0) {
                out.push(invalid(&format!("/{field}"), 0, "a value of 1 or more"));
            }
        }
        let period = |field: &str, default: u32| {
            value
                .get(field)
                .and_then(Value::as_u64)
                .unwrap_or(u64::from(default))
        };
        let mid_period = period("mid_period_ticks", DEFAULT_MID_PERIOD);
        let far_period = period("far_period_ticks", DEFAULT_FAR_PERIOD);
        if let Some(periods) = value
            .get("perceiver_period_ticks")
            .and_then(Value::as_array)
        {
            if mid_period != 0 && mid_period == far_period {
                out.push(
                    Diagnostic::new(
                        code::AI_LEVELS_INVALID,
                        format!(
                            "AiLevels `far_period_ticks` equals `mid_period_ticks` ({far_period}) \
                             while `perceiver_period_ticks` is set"
                        ),
                    )
                    .with_path("/far_period_ticks".to_string())
                    .with_help(
                        "the driver reads a far agent at the mid period back as mid, so its \
                         `Perceiver` period would flip without hysteresis; make the two periods \
                         differ, or drop `perceiver_period_ticks`",
                    ),
                );
            }
            for (i, period) in periods.iter().enumerate() {
                if period.as_u64() == Some(0) {
                    out.push(invalid(
                        &format!("/perceiver_period_ticks/{i}"),
                        0,
                        "a value of 1 or more",
                    ));
                }
            }
        }
        out
    }
}

/// `L4127` — an `AiLevels` field is out of range.
fn invalid(path: &str, value: impl std::fmt::Display, want: &str) -> Diagnostic {
    let field = path.trim_start_matches('/');
    Diagnostic::new(
        code::AI_LEVELS_INVALID,
        format!("AiLevels `{field}` is {value}, out of range"),
    )
    .with_path(path.to_string())
    .with_help(format!(
        "give `{field}` {want}, or omit it to take its default"
    ))
}

/// Registers [`AiFocus`] and [`AiLevels`], in that order, both sim-only.
///
/// Opt-in: never part of [`builtin_registry`](crate::builtin_registry), so a game that does not
/// call it keeps its registration order and world hash.
pub fn register_ai_levels_components(registry: &mut Registry) -> Result<(), Diagnostic> {
    registry.register_validated::<AiFocus>("AiFocus")?;
    registry.register_validated::<AiLevels>("AiLevels")?;
    for name in ["AiFocus", "AiLevels"] {
        registry.mark_sim_only(name)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn paths(value: &Value) -> Vec<String> {
        let mut found: Vec<String> = AiLevels::validate_semantics(value)
            .into_iter()
            .inspect(|d| assert_eq!(d.code, code::AI_LEVELS_INVALID))
            .map(|d| d.path.clone().unwrap_or_default())
            .collect();
        found.sort();
        found
    }

    #[test]
    fn the_default_is_valid_takes_every_default_and_serializes_empty() {
        let levels: AiLevels = serde_json::from_value(json!({})).unwrap();
        assert_eq!(levels, AiLevels::default());
        assert_eq!(levels.near_m, 20.0);
        assert_eq!(levels.mid_m, 60.0);
        assert_eq!(levels.hysteresis_m, 4.0);
        assert_eq!(levels.mid_period_ticks, 4);
        assert_eq!(levels.far_period_ticks, 8);
        assert_eq!(levels.perceiver_period_ticks, None);
        let value = serde_json::to_value(&levels).unwrap();
        assert_eq!(value, json!({}));
        assert!(paths(&value).is_empty());
    }

    #[test]
    fn only_authored_non_defaults_serialize() {
        let levels = AiLevels {
            mid_m: 80.0,
            perceiver_period_ticks: Some([1, 4, 8]),
            ..AiLevels::default()
        };
        assert_eq!(
            serde_json::to_value(&levels).unwrap(),
            json!({ "mid_m": 80.0, "perceiver_period_ticks": [1, 4, 8] })
        );
    }

    #[test]
    fn each_invalid_field_reports_l4127_at_its_pointer() {
        for (field, bad, path) in [
            ("near_m", json!(0.0), "/near_m"),
            ("near_m", json!(-1.0), "/near_m"),
            ("near_m", json!(1e300), "/near_m"),
            ("mid_m", json!(10.0), "/mid_m"),
            ("mid_m", json!(1e300), "/mid_m"),
            ("near_m", json!(2e6), "/near_m"),
            ("mid_m", json!(2e6), "/mid_m"),
            ("hysteresis_m", json!(-0.5), "/hysteresis_m"),
            ("hysteresis_m", json!(1e300), "/hysteresis_m"),
            ("mid_period_ticks", json!(0), "/mid_period_ticks"),
            ("far_period_ticks", json!(0), "/far_period_ticks"),
            (
                "perceiver_period_ticks",
                json!([1, 0, 8]),
                "/perceiver_period_ticks/1",
            ),
        ] {
            let mut value = json!({});
            value[field] = bad.clone();
            assert_eq!(paths(&value), vec![path.to_string()], "{field}: {bad}");
        }
    }

    #[test]
    fn a_near_beyond_the_default_mid_needs_a_mid() {
        assert_eq!(
            paths(&json!({ "near_m": 70.0 })),
            vec!["/mid_m".to_string()]
        );
        assert!(paths(&json!({ "near_m": 70.0, "mid_m": 70.0 })).is_empty());
    }

    #[test]
    fn equal_mid_and_far_periods_are_refused_only_with_perceiver_periods() {
        let far = vec!["/far_period_ticks".to_string()];
        let perceiver = json!([1, 4, 8]);
        assert_eq!(
            paths(&json!({ "far_period_ticks": 4, "perceiver_period_ticks": perceiver })),
            far
        );
        assert_eq!(
            paths(&json!({ "mid_period_ticks": 8, "perceiver_period_ticks": perceiver })),
            far
        );
        assert_eq!(
            paths(&json!({
                "mid_period_ticks": 6, "far_period_ticks": 6, "perceiver_period_ticks": perceiver
            })),
            far
        );
        assert!(paths(&json!({ "far_period_ticks": 4 })).is_empty());
        assert!(paths(&json!({ "perceiver_period_ticks": perceiver })).is_empty());
    }

    #[test]
    fn distances_up_to_the_cap_are_valid() {
        assert!(paths(&json!({ "near_m": 1e6, "mid_m": 1e6 })).is_empty());
    }

    #[test]
    fn registration_is_opt_in_and_sim_only() {
        let mut registry = Registry::new();
        register_ai_levels_components(&mut registry).unwrap();
        assert!(registry.get("AiFocus").is_some());
        assert!(registry.get("AiLevels").is_some());
        assert!(crate::builtin_registry().get("AiLevels").is_none());
    }
}
