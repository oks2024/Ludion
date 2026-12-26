//! The [`SurfaceRibbon`] component and its opt-in [`register_surface_ribbon_components`].

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_ecs::{Registry, SemanticValidate};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A long-lived mark laid on the ground along its entity's path: a tyre track, a scorch line. Put
/// it on the moving entity itself, usually a child at the contact.
///
/// ```yaml
/// # Every field is optional; these are the defaults (`roughness` has none).
/// SurfaceRibbon:
///   width: 0.25       # metres
///   color:            # linear RGBA; alpha is the most the mark covers
///     - 0.02
///     - 0.02
///     - 0.02
///     - 0.8
///   roughness: 0.3    # absent keeps the receiver's
///   strength: 1.0     # [0, 1], stored with each point; 0 lifts the pen
///   normal:           # world space, stored with each point
///     - 0.0
///     - 1.0
///     - 0.0
///   min_distance: 0.3 # metres between kept points
///   max_length: 5000.0
/// ```
///
/// `width`, `color` and `roughness` style the whole ribbon and are read when it is drawn: writing
/// one restyles all its marks, so two looks need two ribbons. `strength` and `normal` are stored
/// point by point as the game writes them; the engine casts no ray, and a zero or non-finite
/// `normal` falls back to the last good one. Past `max_length` the oldest stretch of the mark is
/// dropped without a fade.
///
/// Drawn only: the history is no `WorldHash` term and is never snapshotted, so the marks are gone
/// after a scene load or `engine.restore`.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SurfaceRibbon {
    /// The mark's width in metres, above 0 (default `0.25`).
    #[serde(default = "default_width", skip_serializing_if = "is_default_width")]
    #[schemars(extend("exclusiveMinimum" = 0.0))]
    pub width: f32,
    /// Linear RGBA (default `[0.02, 0.02, 0.02, 0.8]`); alpha, at most 1, is the most the mark
    /// covers.
    #[serde(default = "default_color", skip_serializing_if = "is_default_color")]
    pub color: [f32; 4],
    /// The painted roughness in `[0, 1]`: lower is glossier, higher duller (default none, the
    /// receiver's).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 0.0, max = 1.0))]
    pub roughness: Option<f32>,
    /// The opacity of the point being laid, `[0, 1]` (default `1`); `0` ends the stretch.
    #[serde(
        default = "default_strength",
        skip_serializing_if = "is_default_strength"
    )]
    #[schemars(range(min = 0.0, max = 1.0))]
    pub strength: f32,
    /// The surface's world-space normal under the point being laid (default `+Y`).
    #[serde(default = "default_normal", skip_serializing_if = "is_default_normal")]
    pub normal: [f32; 3],
    /// The least distance in metres between kept points, above 0 (default `0.3`).
    #[serde(
        default = "default_min_distance",
        skip_serializing_if = "is_default_min_distance"
    )]
    #[schemars(extend("exclusiveMinimum" = 0.0))]
    pub min_distance: f32,
    /// The mark's length in metres of path, above 0 (default `5000`): at least `max_length` is
    /// kept, and up to 64 points more.
    #[serde(
        default = "default_max_length",
        skip_serializing_if = "is_default_max_length"
    )]
    #[schemars(extend("exclusiveMinimum" = 0.0))]
    pub max_length: f32,
}

impl Default for SurfaceRibbon {
    fn default() -> Self {
        SurfaceRibbon {
            width: DEFAULT_WIDTH,
            color: DEFAULT_COLOR,
            roughness: None,
            strength: 1.0,
            normal: DEFAULT_NORMAL,
            min_distance: DEFAULT_MIN_DISTANCE,
            max_length: DEFAULT_MAX_LENGTH,
        }
    }
}

const DEFAULT_WIDTH: f32 = 0.25;
const DEFAULT_COLOR: [f32; 4] = [0.02, 0.02, 0.02, 0.8];
const DEFAULT_NORMAL: [f32; 3] = [0.0, 1.0, 0.0];
const DEFAULT_MIN_DISTANCE: f32 = 0.3;
const DEFAULT_MAX_LENGTH: f32 = 5000.0;

fn default_width() -> f32 {
    DEFAULT_WIDTH
}
fn default_color() -> [f32; 4] {
    DEFAULT_COLOR
}
fn default_strength() -> f32 {
    1.0
}
fn default_normal() -> [f32; 3] {
    DEFAULT_NORMAL
}
fn default_min_distance() -> f32 {
    DEFAULT_MIN_DISTANCE
}
fn default_max_length() -> f32 {
    DEFAULT_MAX_LENGTH
}
fn same(a: &[f32], b: &[f32]) -> bool {
    a.iter().zip(b).all(|(a, b)| a.to_bits() == b.to_bits())
}
fn is_default_width(v: &f32) -> bool {
    v.to_bits() == DEFAULT_WIDTH.to_bits()
}
fn is_default_color(v: &[f32; 4]) -> bool {
    same(v, &DEFAULT_COLOR)
}
fn is_default_strength(v: &f32) -> bool {
    v.to_bits() == 1.0f32.to_bits()
}
fn is_default_normal(v: &[f32; 3]) -> bool {
    same(v, &DEFAULT_NORMAL)
}
fn is_default_min_distance(v: &f32) -> bool {
    v.to_bits() == DEFAULT_MIN_DISTANCE.to_bits()
}
fn is_default_max_length(v: &f32) -> bool {
    v.to_bits() == DEFAULT_MAX_LENGTH.to_bits()
}

impl SemanticValidate for SurfaceRibbon {
    /// `L2120` at each field's JSON Pointer for a `width`, `min_distance` or `max_length` non-finite
    /// or not above 0; a `roughness` or `strength` outside `[0, 1]`; a `color` channel non-finite or
    /// negative or an alpha above 1. `normal` is never refused.
    fn validate_semantics(value: &Value) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        let number = |field: &str| value.get(field).and_then(crate::as_stored_f32);
        for field in ["width", "min_distance", "max_length"] {
            if let Some(v) = number(field).filter(|v| !(v.is_finite() && *v > 0.0)) {
                out.push(invalid(&format!("/{field}"), v, "a finite value above 0"));
            }
        }
        for field in ["roughness", "strength"] {
            if let Some(v) = number(field).filter(|v| !(0.0..=1.0).contains(v)) {
                out.push(invalid(&format!("/{field}"), v, "a value in [0, 1]"));
            }
        }
        let color = value.get("color").and_then(Value::as_array);
        for (i, channel) in color.into_iter().flatten().enumerate() {
            let Some(c) = crate::as_stored_f32(channel) else {
                continue;
            };
            let alpha = i == 3;
            if !(c.is_finite() && c >= 0.0 && (!alpha || c <= 1.0)) {
                let want = if alpha {
                    "a finite alpha in [0, 1]"
                } else {
                    "a finite channel of 0 or more (linear)"
                };
                out.push(invalid(&format!("/color/{i}"), c, want));
            }
        }
        out
    }
}

/// `L2120` — a `SurfaceRibbon` field is out of range.
fn invalid(path: &str, value: impl std::fmt::Display, want: &str) -> Diagnostic {
    let field = path.trim_start_matches('/');
    Diagnostic::new(
        code::SURFACE_RIBBON_INVALID,
        format!("SurfaceRibbon `{field}` is {value}, out of range"),
    )
    .with_path(path.to_string())
    .with_help(format!("give `{field}` {want}"))
}

/// Registers [`SurfaceRibbon`]. Not sim-only: a presentation entity is a valid host.
///
/// Opt-in: never part of [`builtin_registry`](crate::builtin_registry), so a game that does not
/// call it keeps its registration order and world hash.
///
/// ```
/// let mut registry = ludion_ecs::Registry::new();
/// ludion_components::register_surface_ribbon_components(&mut registry).unwrap();
/// assert!(registry.get("SurfaceRibbon").is_some());
/// ```
pub fn register_surface_ribbon_components(registry: &mut Registry) -> Result<(), Diagnostic> {
    registry.register_validated::<SurfaceRibbon>("SurfaceRibbon")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn paths(value: &Value) -> Vec<String> {
        SurfaceRibbon::validate_semantics(value)
            .into_iter()
            .inspect(|d| assert_eq!(d.code, code::SURFACE_RIBBON_INVALID))
            .map(|d| d.path.clone().unwrap_or_default())
            .collect()
    }

    #[test]
    fn defaults_are_omitted_on_write() {
        let ribbon: SurfaceRibbon = serde_json::from_value(json!({})).unwrap();
        assert_eq!(ribbon, SurfaceRibbon::default());
        assert_eq!(serde_json::to_value(&ribbon).unwrap(), json!({}));
        assert!(paths(&json!({})).is_empty());
    }

    #[test]
    fn authored_fields_round_trip() {
        let value = json!({
            "width": 0.5,
            "color": [0.5, 0.25, 0.0, 1.0],
            "roughness": 0.25,
            "strength": 0.0,
            "normal": [1.0, 0.0, 0.0],
            "min_distance": 0.5,
            "max_length": 100.0,
        });
        let ribbon: SurfaceRibbon = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(&ribbon).unwrap(), value);
        assert!(paths(&value).is_empty());
    }

    #[test]
    fn each_invalid_field_raises_one_diagnostic_at_its_pointer() {
        for field in ["width", "min_distance", "max_length"] {
            for bad in [0.0, -1.0, 1e39] {
                assert_eq!(paths(&json!({ field: bad })), [format!("/{field}")]);
            }
        }
        for field in ["roughness", "strength"] {
            for bad in [-0.5, 1.5] {
                assert_eq!(paths(&json!({ field: bad })), [format!("/{field}")]);
            }
        }
        assert_eq!(
            paths(&json!({"color": [0.0, -0.1, 0.0, 1.0]})),
            ["/color/1"]
        );
        assert_eq!(paths(&json!({"color": [0.0, 0.0, 0.0, 1.5]})), ["/color/3"]);
        assert!(paths(&json!({"normal": [0.0, 0.0, 0.0]})).is_empty());
    }

    #[test]
    fn registers_opt_in() {
        let mut registry = Registry::new();
        register_surface_ribbon_components(&mut registry).unwrap();
        assert!(registry.get("SurfaceRibbon").is_some());
        assert!(crate::builtin_registry().get("SurfaceRibbon").is_none());
    }
}
