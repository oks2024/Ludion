//! The [`Trail`] component and its opt-in [`register_trail_components`].

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::ids::EntityId;
use ludion_ecs::{Registry, SemanticValidate};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::ParticleBlend;

/// A ribbon trailing behind moving entities, in one of two modes. A **band** sweeps between two
/// socket entities, `tip` and `base`. A **ribbon** follows `tip` alone: it is `width` metres wide,
/// centred on the point and turned to face the camera. Exactly one of `base` and `width` is set.
/// A socket is any entity with a `Transform`, often one parented with `Parent` + `ParentJoint`.
///
/// ```yaml
/// # A band. Optional fields show their defaults.
/// Trail:
///   tip:
///     index: 3
///     generation: 0
///   base:
///     index: 4
///     generation: 0
///   life: 0.15     # seconds of gameplay time a sample stays visible, (0, 8]
///   color:         # linear HDR RGBA at the head; alpha fades to 0 over `life`
///     - 1.0
///     - 1.0
///     - 1.0
///     - 1.0
///   blend: additive
///   medium: 1.0    # scale on the medium's optical depth to the ribbon, [0, 1]
/// ```
///
/// ```yaml
/// # A ribbon, narrowing and changing colour along its length.
/// Trail:
///   tip:
///     index: 3
///     generation: 0
///   width: 0.4     # metres at the head
///   end_width: 0.0 # metres at `life` (default: `width`)
///   life: 2.0
///   color:
///     - 4.0
///     - 2.0
///     - 0.5
///     - 1.0
///   end_color:     # linear HDR RGBA at `life` (default: `color` at alpha 0)
///     - 0.2
///     - 0.2
///     - 0.2
///     - 0.0
/// ```
///
/// Drawn only: the engine samples the sockets once per tick into a history that is no
/// `WorldHash` term and is never snapshotted, so the trail is empty after a scene load or
/// `engine.restore`. Samples are stamped with gameplay time, so slow motion stretches the trail
/// and a held clock freezes it. The socket pose is the melee socket's (the clip-posed joint): a
/// `hold` or a `SkinBone` follower is not applied.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Trail {
    /// The leading socket: one edge of a band, or the centre line of a ribbon.
    #[schemars(with = "ludion_ecs::EntityRefSchema")]
    pub tip: EntityId,
    /// The socket at a band's other edge; absent for a ribbon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<ludion_ecs::EntityRefSchema>")]
    pub base: Option<EntityId>,
    /// A ribbon's full width in metres at the head, above 0; absent for a band.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend("exclusiveMinimum" = 0.0))]
    pub width: Option<f32>,
    /// A ribbon's width in metres at `age == life`, 0 or more (default `width`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 0.0))]
    pub end_width: Option<f32>,
    /// Seconds of gameplay time a sample stays visible (default `0.15`, above 0, at most
    /// [`TRAIL_MAX_LIFE`]).
    #[serde(default = "default_life", skip_serializing_if = "is_default_life")]
    pub life: f32,
    /// Linear HDR RGBA at the head (default opaque white); channels may exceed 1 for bloom, alpha
    /// is at most 1.
    #[serde(default = "default_color", skip_serializing_if = "is_default_color")]
    pub color: [f32; 4],
    /// Linear HDR RGBA at `age == life`, with the rules of `color` (default: the head colour with
    /// alpha 0, a fade out).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_color: Option<[f32; 4]>,
    /// How the ribbon reaches the frame buffer (default `additive`).
    #[serde(default = "default_blend", skip_serializing_if = "is_default_blend")]
    pub blend: ParticleBlend,
    /// Scale in `[0, 1]` on the medium's optical depth along the view ray to this ribbon (default
    /// none, meaning `1.0`, today's look): `0` shows no air between the eye and the ribbon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 0.0, max = 1.0))]
    pub medium: Option<f32>,
}

/// The longest `life` accepted, in seconds.
pub const TRAIL_MAX_LIFE: f32 = 8.0;

/// The most samples one trail's history holds; a full history thins its older half, keeping its
/// time span.
pub const TRAIL_MAX_SAMPLES: usize = 256;

const DEFAULT_LIFE: f32 = 0.15;
const DEFAULT_COLOR: [f32; 4] = [1.0; 4];

fn default_life() -> f32 {
    DEFAULT_LIFE
}
fn default_color() -> [f32; 4] {
    DEFAULT_COLOR
}
fn default_blend() -> ParticleBlend {
    ParticleBlend::Additive
}
fn is_default_life(v: &f32) -> bool {
    v.to_bits() == DEFAULT_LIFE.to_bits()
}
fn is_default_color(v: &[f32; 4]) -> bool {
    v.iter()
        .zip(DEFAULT_COLOR)
        .all(|(a, b)| a.to_bits() == b.to_bits())
}
fn is_default_blend(v: &ParticleBlend) -> bool {
    *v == ParticleBlend::Additive
}

impl SemanticValidate for Trail {
    /// `L2114` at each field's JSON Pointer for a `life` non-finite, not above 0 or above
    /// [`TRAIL_MAX_LIFE`]; a `color` or `end_color` channel non-finite or negative or an alpha
    /// above 1; neither or both of `base` and `width` (pointer `/width`); a `width` non-finite or
    /// not above 0; an `end_width` non-finite, negative or set beside `base`; and `tip` equal to
    /// `base` (pointer `/base`). A pointer gets one diagnostic: a value out of range wins over a
    /// field that does not go with another.
    fn validate_semantics(value: &Value) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        if let Some(life) = value.get("life").and_then(crate::as_stored_f32)
            && !(life.is_finite() && life > 0.0 && life <= f64::from(TRAIL_MAX_LIFE))
        {
            out.push(invalid(
                "/life",
                life,
                &format!("a finite value above 0 and at most {TRAIL_MAX_LIFE}"),
            ));
        }
        check_color(value, "color", &mut out);
        check_color(value, "end_color", &mut out);
        let set = |field: &str| value.get(field).is_some_and(|v| !v.is_null());
        let width = value.get("width").and_then(crate::as_stored_f32);
        if let Some(width) = width.filter(|w| !(w.is_finite() && *w > 0.0)) {
            out.push(invalid("/width", width, "a finite value above 0"));
        } else {
            match (set("base"), set("width")) {
                (false, false) => out.push(mode_invalid(
                    "/width",
                    "Trail sets neither `base` nor `width`",
                    "give `base` (a two-point band) or `width` (a one-point ribbon)",
                )),
                (true, true) => out.push(mode_invalid(
                    "/width",
                    "Trail sets both `base` and `width`",
                    "set one of the two: `base` for a two-point band, `width` for a one-point \
                     ribbon",
                )),
                _ => {}
            }
        }
        let end_width = value.get("end_width").and_then(crate::as_stored_f32);
        if let Some(end) = end_width.filter(|w| !(w.is_finite() && *w >= 0.0)) {
            out.push(invalid("/end_width", end, "a finite value of 0 or more"));
        } else if set("end_width") && set("base") {
            out.push(mode_invalid(
                "/end_width",
                "Trail sets `end_width` beside `base`",
                "`end_width` needs `width`: drop it, or replace `base` with `width`",
            ));
        }
        if let (Some(tip), Some(base)) = (value.get("tip"), value.get("base"))
            && tip.get("index") == base.get("index")
            && tip.get("generation") == base.get("generation")
        {
            out.push(mode_invalid(
                "/base",
                "Trail `tip` and `base` name the same entity",
                "point `tip` and `base` at two different sockets; one point sweeps no band",
            ));
        }
        out
    }
}

/// The colour rules on the RGBA array at `field`.
fn check_color(value: &Value, field: &str, out: &mut Vec<Diagnostic>) {
    let Some(color) = value.get(field).and_then(Value::as_array) else {
        return;
    };
    for (i, channel) in color.iter().enumerate() {
        let Some(c) = crate::as_stored_f32(channel) else {
            continue;
        };
        let alpha = i == 3;
        if !(c.is_finite() && c >= 0.0 && (!alpha || c <= 1.0)) {
            let want = if alpha {
                "a finite alpha in [0, 1]"
            } else {
                "a finite channel of 0 or more (linear HDR)"
            };
            out.push(invalid(&format!("/{field}/{i}"), c, want));
        }
    }
}

/// `L2114` — a `Trail` field is out of range.
fn invalid(path: &str, value: impl std::fmt::Display, want: &str) -> Diagnostic {
    let field = path.trim_start_matches('/');
    Diagnostic::new(
        code::TRAIL_INVALID,
        format!("Trail `{field}` is {value}, out of range"),
    )
    .with_path(path.to_string())
    .with_help(format!("give `{field}` {want}"))
}

/// `L2114` — `Trail` fields that do not go together.
fn mode_invalid(path: &str, message: &str, help: &str) -> Diagnostic {
    Diagnostic::new(code::TRAIL_INVALID, message.to_string())
        .with_path(path.to_string())
        .with_help(help.to_string())
}

/// Registers [`Trail`]. Not sim-only: a viewmodel weapon on a presentation entity is a valid host.
///
/// Opt-in: never part of [`builtin_registry`](crate::builtin_registry), so a game that does not
/// call it keeps its registration order and world hash.
pub fn register_trail_components(registry: &mut Registry) -> Result<(), Diagnostic> {
    registry.register_validated::<Trail>("Trail")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn paths(value: &Value) -> Vec<String> {
        let mut found: Vec<String> = Trail::validate_semantics(value)
            .into_iter()
            .inspect(|d| assert_eq!(d.code, code::TRAIL_INVALID))
            .map(|d| d.path.clone().unwrap_or_default())
            .collect();
        found.sort();
        found
    }

    fn refs() -> Value {
        json!({"tip": {"index": 3, "generation": 0}, "base": {"index": 4, "generation": 0}})
    }

    fn with(field: &str, v: Value) -> Value {
        let mut value = refs();
        value[field] = v;
        value
    }

    #[test]
    fn defaults_round_trip_to_tip_and_base_only() {
        let trail: Trail = serde_json::from_value(refs()).unwrap();
        assert_eq!(trail.life, 0.15);
        assert_eq!(trail.color, [1.0; 4]);
        assert_eq!(trail.blend, ParticleBlend::Additive);
        assert_eq!(serde_json::to_value(&trail).unwrap(), refs());
        assert!(paths(&refs()).is_empty());
    }

    #[test]
    fn authored_fields_round_trip() {
        let value = json!({
            "tip": {"index": 3, "generation": 0},
            "base": {"index": 4, "generation": 0},
            "life": 0.25,
            "color": [4.0, 2.0, 0.5, 0.75],
            "blend": "alpha",
            "medium": 0.25,
        });
        let trail: Trail = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(&trail).unwrap(), value);
        assert!(paths(&value).is_empty());
    }

    fn one_point() -> Value {
        json!({"tip": {"index": 3, "generation": 0}, "width": 0.5})
    }

    fn one_point_with(field: &str, v: Value) -> Value {
        let mut value = one_point();
        value[field] = v;
        value
    }

    #[test]
    fn a_one_point_trail_round_trips() {
        for value in [
            one_point(),
            json!({
                "tip": {"index": 3, "generation": 0},
                "width": 0.5,
                "end_width": 0.0,
                "life": 4.0,
                "color": [4.0, 2.0, 0.5, 0.75],
                "end_color": [0.25, 0.25, 0.25, 0.0],
                "blend": "alpha",
                "medium": 0.25,
            }),
        ] {
            let trail: Trail = serde_json::from_value(value.clone()).unwrap();
            assert_eq!(trail.base, None);
            assert_eq!(serde_json::to_value(&trail).unwrap(), value);
            assert!(paths(&value).is_empty(), "{value}");
        }
    }

    #[test]
    fn neither_base_nor_width_is_refused() {
        let value = json!({"tip": {"index": 3, "generation": 0}});
        assert_eq!(paths(&value), ["/width"]);
    }

    #[test]
    fn both_base_and_width_are_refused() {
        assert_eq!(paths(&with("width", json!(0.5))), ["/width"]);
    }

    #[test]
    fn a_width_not_above_zero_is_refused() {
        for width in [0.0, -1.0, 1e39] {
            assert_eq!(paths(&one_point_with("width", json!(width))), ["/width"]);
        }
    }

    #[test]
    fn a_negative_end_width_is_refused_and_zero_tapers() {
        for end in [-0.5, 1e39] {
            assert_eq!(
                paths(&one_point_with("end_width", json!(end))),
                ["/end_width"]
            );
        }
        assert!(paths(&one_point_with("end_width", json!(0.0))).is_empty());
    }

    #[test]
    fn end_width_beside_base_is_refused() {
        assert_eq!(paths(&with("end_width", json!(0.5))), ["/end_width"]);
    }

    #[test]
    fn a_bad_value_beside_base_raises_one_diagnostic() {
        assert_eq!(paths(&with("width", json!(-1.0))), ["/width"]);
        assert_eq!(paths(&with("end_width", json!(-1.0))), ["/end_width"]);
    }

    #[test]
    fn end_color_follows_the_color_rules() {
        assert_eq!(
            paths(&with("end_color", json!([1.0, -0.1, 1.0, 1.0]))),
            ["/end_color/1"]
        );
        assert_eq!(
            paths(&with("end_color", json!([1.0, 1.0, 1.0, 1.5]))),
            ["/end_color/3"]
        );
        assert!(paths(&with("end_color", json!([8.0, 1.0, 1.0, 0.0]))).is_empty());
    }

    #[test]
    fn each_invalid_field_raises_one_diagnostic_at_its_pointer() {
        for life in [0.0, -1.0, 8.5] {
            assert_eq!(paths(&with("life", json!(life))), ["/life"]);
        }
        assert_eq!(paths(&with("life", json!(8.0))), Vec::<String>::new());
        assert_eq!(
            paths(&with("color", json!([-0.1, 1.0, 1.0, 1.0]))),
            ["/color/0"]
        );
        assert_eq!(
            paths(&with("color", json!([1.0, 1.0, 1.0, 1.5]))),
            ["/color/3"]
        );
        assert!(paths(&with("color", json!([8.0, 1.0, 1.0, 1.0]))).is_empty());
        assert_eq!(
            paths(&with("base", json!({"index": 3, "generation": 0}))),
            ["/base"]
        );
        assert!(paths(&with("base", json!({"index": 3, "generation": 1}))).is_empty());
    }

    #[test]
    fn an_unknown_field_is_rejected() {
        assert!(serde_json::from_value::<Trail>(with("girth", json!(1.0))).is_err());
    }

    #[test]
    fn registers_opt_in() {
        let mut registry = Registry::new();
        register_trail_components(&mut registry).unwrap();
        let fields = registry.get("Trail").unwrap().entity_refs();
        let suffixes: Vec<&str> = fields.iter().map(|f| f.suffix.as_str()).collect();
        assert_eq!(suffixes, ["/base", "/tip"]);
    }
}
