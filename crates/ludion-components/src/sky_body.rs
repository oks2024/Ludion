//! The [`SkyBody`] component: a disc at infinity in the sky (a moon, a planet, a second sun), drawn
//! over the stars and nebula and under the clouds. Render-only.

use crate::{as_stored_f32, color_diagnostics};
use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_ecs::SemanticValidate;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// How a [`SkyBody`]'s disc is coloured.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum SkyBodyShading {
    /// It glows by itself: `colors` are the centre's and the limb's radiance.
    #[default]
    Emissive,
    /// A sphere lit by the `DirectionalLight`, so it shows a phase: `colors` are its albedo and the
    /// unlit side's radiance.
    Lit,
}

/// A soft glow outside a [`SkyBody`]'s edge.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SkyBodyRim {
    /// Linear HDR radiance at the edge (default white).
    #[serde(default = "rim_color_default")]
    pub color: [f32; 3],
    /// How far the glow reaches, in body radii, `(0, 4]` (default `0.1`).
    #[serde(default = "rim_width_default")]
    #[schemars(range(max = 4.0))]
    #[schemars(extend("exclusiveMinimum" = 0.0))]
    pub width: f32,
}

fn rim_color_default() -> [f32; 3] {
    [1.0, 1.0, 1.0]
}

fn rim_width_default() -> f32 {
    0.1
}

impl Default for SkyBodyRim {
    fn default() -> Self {
        SkyBodyRim {
            color: rim_color_default(),
            width: rim_width_default(),
        }
    }
}

/// A disc at infinity in the sky, on any entity: a moon, a planet, a second sun. It is drawn over
/// the stars and nebula and under the clouds; a larger body draws over a smaller one, except that the
/// `follows_light` body draws under all others. At most 8 are drawn, the lowest entity ids first
/// (`L1348`). Drawing only: it lights nothing and appears in no reflection probe. A scene without an
/// `Environment` has no sky, so its bodies draw nothing.
///
/// ```
/// use ludion_components::{SkyBody, SkyBodyShading};
///
/// let moon: SkyBody = serde_json::from_value(serde_json::json!({
///     "direction": [0.4, 0.5, -1.0],
///     "angular_size_deg": 6.0,
///     "shading": "lit",
/// }))
/// .unwrap();
/// assert_eq!(moon.shading, SkyBodyShading::Lit);
/// assert_eq!(moon.colors[0], [1.0, 1.0, 1.0]);
/// ```
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SkyBody {
    /// World-space direction toward the body, any non-zero length (default `[0, 0.3, -1]`).
    #[serde(default = "direction_default")]
    pub direction: [f32; 3],
    /// The full angle the disc covers, in degrees, `(0, 90]` (default `2.0`).
    #[serde(default = "angular_size_default")]
    #[schemars(range(max = 90.0))]
    #[schemars(extend("exclusiveMinimum" = 0.0))]
    pub angular_size_deg: f32,
    /// How the disc is coloured (default `emissive`).
    #[serde(default)]
    pub shading: SkyBodyShading,
    /// Two linear HDR colours (default `[[1, 1, 1], [0.25, 0.25, 0.25]]`). `emissive`: the centre's
    /// and the limb's radiance. `lit`: the albedo and the unlit side's radiance.
    #[serde(default = "colors_default")]
    pub colors: [[f32; 3]; 2],
    /// A glow outside the edge (default none). On a `lit` body it takes the light's colour, is
    /// brightest toward the light, and is absent without a light.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rim: Option<SkyBodyRim>,
    /// The body sits on the `DirectionalLight` and replaces the sky's authored sun disc; `direction`
    /// is then used only without a light. Under `Environment.sky: atmosphere` its colours are
    /// multiplied by the light's colour and intensity. One body per scene (`L1349`).
    #[serde(default)]
    pub follows_light: bool,
}

fn direction_default() -> [f32; 3] {
    [0.0, 0.3, -1.0]
}

fn angular_size_default() -> f32 {
    2.0
}

fn colors_default() -> [[f32; 3]; 2] {
    [[1.0, 1.0, 1.0], [0.25, 0.25, 0.25]]
}

impl Default for SkyBody {
    fn default() -> Self {
        SkyBody {
            direction: direction_default(),
            angular_size_deg: angular_size_default(),
            shading: SkyBodyShading::default(),
            colors: colors_default(),
            rim: None,
            follows_light: false,
        }
    }
}

impl SemanticValidate for SkyBody {
    /// `L1347` for a zero or non-finite `direction`, `L1263` for a colour; a wrong shape or an
    /// out-of-range scalar is the schema's job (`L1014`).
    fn validate_semantics(value: &Value) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        if let Some(direction) = value.get("direction").and_then(Value::as_array) {
            let components: Vec<f64> = direction.iter().filter_map(as_stored_f32).collect();
            if components.len() == 3 {
                let finite = components.iter().all(|c| c.is_finite());
                let length_squared: f64 = components.iter().map(|c| c * c).sum();
                if !finite || length_squared == 0.0 {
                    out.push(
                        Diagnostic::new(
                            code::SKY_BODY_INVALID,
                            "the `SkyBody` direction is zero-length or non-finite; it must be a \
                             non-zero, finite vector toward the body",
                        )
                        .with_path("/direction")
                        .with_help(
                            "give the direction a non-zero `[x, y, z]`, e.g. `[0, 0.3, -1]`",
                        ),
                    );
                }
            }
        }
        let mut colour = |pointer: &str, color: Option<&Value>| {
            if let Some(color) = color.and_then(Value::as_array) {
                let elements: Vec<f64> = color.iter().filter_map(Value::as_f64).collect();
                out.extend(color_diagnostics("SkyBody", pointer, &elements));
            }
        };
        if let Some(colors) = value.get("colors").and_then(Value::as_array) {
            for (index, color) in colors.iter().enumerate() {
                colour(&format!("/colors/{index}"), Some(color));
            }
        }
        colour("/rim/color", value.get("rim").and_then(|r| r.get("color")));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The findings of a scene whose one `SkyBody` holds `fields`, one per line in block YAML.
    fn check(fields: &[&str]) -> Vec<(String, String)> {
        let mut scene = "format: 1\nentities:\n  - components:\n      SkyBody:\n".to_string();
        for line in fields {
            scene.push_str("        ");
            scene.push_str(line);
            scene.push('\n');
        }
        match ludion_scene::check(&scene, &crate::builtin_registry()) {
            Ok(_) => Vec::new(),
            Err(diagnostics) => diagnostics
                .into_iter()
                .map(|d| (d.code.as_str().to_string(), d.path.unwrap_or_default()))
                .collect(),
        }
    }

    fn at(code: &str, field: &str) -> Vec<(String, String)> {
        vec![(
            code.into(),
            format!("/entities/0/components/SkyBody{field}"),
        )]
    }

    #[test]
    fn a_zero_direction_is_l1347() {
        assert_eq!(
            check(&["direction:", "  - 0", "  - 0", "  - 0"]),
            at("L1347", "/direction")
        );
    }

    #[test]
    fn a_negative_colour_is_l1263_at_its_element() {
        let colors = [
            "colors:",
            "  - - 1",
            "    - -0.5",
            "    - 1",
            "  - - 0",
            "    - 0",
            "    - 0",
        ];
        assert_eq!(check(&colors), at("L1263", "/colors/0/1"));
        let rim = ["rim:", "  color:", "    - 1", "    - 1", "    - -1"];
        assert_eq!(check(&rim), at("L1263", "/rim/color/2"));
    }

    #[test]
    fn a_size_or_width_out_of_range_is_l1014() {
        assert_eq!(
            check(&["angular_size_deg: 0"]),
            at("L1014", "/angular_size_deg")
        );
        // `rim` is optional, so the schema names the whole `anyOf`.
        assert_eq!(check(&["rim:", "  width: 5"]), at("L1014", "/rim"));
    }

    #[test]
    fn an_empty_object_is_the_default() {
        let body: SkyBody = serde_json::from_value(json!({})).unwrap();
        assert_eq!(body, SkyBody::default());
        assert!(SkyBody::validate_semantics(&json!({})).is_empty());
    }

    #[test]
    fn a_full_body_round_trips() {
        let value = json!({
            "direction": [1.0, 0.5, 0.0],
            "angular_size_deg": 9.0,
            "shading": "lit",
            "colors": [[0.5, 0.25, 0.0], [0.0, 0.0, 0.125]],
            "rim": { "color": [1.0, 0.5, 0.25], "width": 0.5 },
            "follows_light": true,
        });
        let body: SkyBody = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(body).unwrap(), value);
    }
}
