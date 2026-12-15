//! The [`UiShape`] component: an analytic screen-space shape (line, circle, ring, arc, wedge, rounded
//! rectangle) with a fill and a stroke. `ludion docs ui-shapes` is the guide.

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::ids::EntityId;
use ludion_core::number::engine_number;
use ludion_ecs::SemanticValidate;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::Anchor;

/// How a [`UiShapeType::Line`] ends.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UiLineCap {
    /// Flush with the end points (the default).
    #[default]
    Butt,
    /// A half disc past each end point, as wide as the stroke.
    Round,
}

impl UiLineCap {
    fn is_butt(&self) -> bool {
        *self == UiLineCap::Butt
    }
}

/// The geometry of a [`UiShape`]. Every length is in canvas units; angles are clock degrees (0 is
/// 12 o'clock, positive is clockwise). Everything is positioned on the shape's origin.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum UiShapeType {
    /// A segment from `from` to `to`, drawn as its stroke only.
    Line {
        /// The first end point, relative to the origin, +Y down.
        from: [f32; 2],
        /// The second end point, relative to the origin, +Y down.
        to: [f32; 2],
        /// How the ends are drawn (default butt).
        #[serde(default, skip_serializing_if = "UiLineCap::is_butt")]
        cap: UiLineCap,
    },
    /// A disc centred on the origin.
    Circle {
        /// The radius, above 0.
        radius: f32,
    },
    /// The band `[radius - thickness, radius]` over a sweep.
    Ring {
        /// The outer radius, above 0.
        radius: f32,
        /// The band width, in `(0, radius]`.
        thickness: f32,
        /// Clock degrees of the sweep's start (default `0`).
        #[serde(default, skip_serializing_if = "is_zero")]
        start_deg: f32,
        /// Degrees the sweep covers, in `[0, 360]` (default `360`).
        #[serde(default = "full_sweep", skip_serializing_if = "is_full_sweep")]
        sweep_deg: f32,
    },
    /// An arc of a circle drawn as its stroke only: the band `radius ± width / 2`.
    Arc {
        /// The radius of the arc's centre line, above 0.
        radius: f32,
        /// Clock degrees of the sweep's start (default `0`).
        #[serde(default, skip_serializing_if = "is_zero")]
        start_deg: f32,
        /// Degrees the sweep covers, in `[0, 360]` (default `360`).
        #[serde(default = "full_sweep", skip_serializing_if = "is_full_sweep")]
        sweep_deg: f32,
    },
    /// A pie slice, or a band slice with an `inner_radius`.
    Wedge {
        /// The outer radius, above 0.
        radius: f32,
        /// The hole radius, in `[0, radius)` (default `0`: a slice to the centre).
        #[serde(default, skip_serializing_if = "is_zero")]
        inner_radius: f32,
        /// Clock degrees of the sweep's start (default `0`).
        #[serde(default, skip_serializing_if = "is_zero")]
        start_deg: f32,
        /// Degrees the sweep covers, in `[0, 360]` (default `360`).
        #[serde(default = "full_sweep", skip_serializing_if = "is_full_sweep")]
        sweep_deg: f32,
    },
    /// A rectangle with rounded corners, centred on the origin.
    RoundedRect {
        /// Width and height, non-negative.
        size: [f32; 2],
        /// The corner radius, non-negative (default `0`; clamped to half the shorter side when drawn).
        #[serde(default, skip_serializing_if = "is_zero")]
        corner_radius: f32,
    },
    /// A simple polygon (concave allowed, either winding), filled with `fill` and/or outlined with
    /// `stroke` (drawn over the fill). A self-intersecting or degenerate polygon draws nothing and warns
    /// once (`L2305`).
    Polygon {
        /// 3 to 256 points relative to the origin, +Y down. Fewer than 3 draws nothing (`L2305`).
        points: Vec<[f32; 2]>,
        /// How the stroke turns at a corner (default miter).
        #[serde(default, skip_serializing_if = "UiLineJoin::is_miter")]
        join: UiLineJoin,
    },
    /// An open or closed path drawn as its stroke only. Self-crossing is allowed.
    Polyline {
        /// 2 to 256 points relative to the origin, +Y down. Fewer than 2 distinct points draws nothing
        /// (`L2305`).
        points: Vec<[f32; 2]>,
        /// Whether the last point joins back to the first (default `false`; a closed path has no caps).
        #[serde(default, skip_serializing_if = "is_false")]
        closed: bool,
        /// How the stroke turns at a corner (default miter).
        #[serde(default, skip_serializing_if = "UiLineJoin::is_miter")]
        join: UiLineJoin,
        /// How an open path's ends are drawn (default butt).
        #[serde(default, skip_serializing_if = "UiLineCap::is_butt")]
        cap: UiLineCap,
    },
}

/// How a stroke turns at a corner of a polygon or polyline.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UiLineJoin {
    /// A sharp corner; a corner sharper than the miter limit (4 half-widths) falls back to a bevel.
    #[default]
    Miter,
    /// A circular arc about the corner point.
    Round,
    /// A flat cut across the corner.
    Bevel,
}

impl UiLineJoin {
    fn is_miter(&self) -> bool {
        *self == UiLineJoin::Miter
    }
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl Default for UiShapeType {
    /// A circle of radius 16.
    fn default() -> Self {
        UiShapeType::Circle { radius: 16.0 }
    }
}

/// The most points a [`UiShapeType::Polygon`] may carry.
pub const MAX_POLYGON_POINTS: usize = 256;

fn full_sweep() -> f32 {
    360.0
}

fn is_full_sweep(value: &f32) -> bool {
    *value == 360.0
}

fn is_zero(value: &f32) -> bool {
    value.to_bits() == 0.0f32.to_bits()
}

/// How a [`UiGlow`] fades from the shape's edge to nothing.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UiGlowFalloff {
    /// A straight ramp.
    Linear,
    /// A smooth ease in-out, `1 - smoothstep` (the default).
    #[default]
    Smooth,
    /// A fast exponential tail.
    Exp,
}

impl UiGlowFalloff {
    fn is_smooth(&self) -> bool {
        *self == UiGlowFalloff::Smooth
    }
}

/// A halo drawn outside a [`UiShape`]'s edge, fading to transparent over `width`.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq)]
pub struct UiGlow {
    /// Linear RGBA at the edge.
    pub color: [f32; 4],
    /// How far the halo reaches past the edge, in canvas units, 0 or more.
    pub width: f32,
    /// The fade curve (default smooth).
    #[serde(default, skip_serializing_if = "UiGlowFalloff::is_smooth")]
    pub falloff: UiGlowFalloff,
}

/// A radial colour ramp from the shape's origin, replacing `fill`.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq)]
pub struct UiGradient {
    /// Linear RGBA at the origin.
    pub inner: [f32; 4],
    /// Linear RGBA at `radius` and beyond.
    pub outer: [f32; 4],
    /// Where `outer` is reached, in canvas units, above 0 (default the shape's outer extent).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub radius: Option<f32>,
}

/// An outline centred on a [`UiShape`]'s edge.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq)]
pub struct UiStroke {
    /// The width in canvas units, above 0.
    pub width: f32,
    /// Linear RGBA.
    pub color: [f32; 4],
}

/// A dash pattern along a stroke's centre line: `on` drawn, then `off` skipped, repeating.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq)]
pub struct UiDash {
    /// The drawn length in canvas units, above 0.
    pub on: f32,
    /// The gap length in canvas units, 0 or more; `0` draws the stroke solid.
    pub off: f32,
}

/// What is wrong with a stroke's JSON, as `(pointer, message)` pairs under `base` (`/stroke`), and whether
/// every number was finite: a non-finite `width` or `color` channel, and a `width` not above 0 (only
/// judged when all is finite). `owner` names the component in the messages. Shared by `UiShape` and
/// `UiRadial`, each filing the problems under its own code.
pub(crate) fn stroke_problems(stroke: &Value, owner: &str) -> (bool, Vec<(String, String)>) {
    let mut problems = Vec::new();
    let bad = |n: &Value| n.as_f64().is_some_and(|n| !engine_number(n).is_finite());
    for key in ["width", "color"] {
        let Some(v) = stroke.get(key) else { continue };
        let at = match v.as_array() {
            Some(array) => array
                .iter()
                .position(bad)
                .map(|i| format!("/stroke/{key}/{i}")),
            None => bad(v).then(|| format!("/stroke/{key}")),
        };
        if let Some(at) = at {
            problems.push((at, format!("the `{owner}` stroke {key} must be finite")));
        }
    }
    let finite = problems.is_empty();
    if finite
        && let Some(width) = stroke
            .get("width")
            .and_then(Value::as_f64)
            .map(engine_number)
        && width <= 0.0
    {
        problems.push((
            "/stroke/width".into(),
            format!("the stroke `width` ({width}) must be above 0"),
        ));
    }
    (finite, problems)
}

/// An analytic screen-space shape: one SDF-drawn primitive with a fill and a stroke. Screen space, like
/// [`UiRect`](crate::UiRect): the 1080-unit canvas, `anchor` + `offset`, `group`, `UiTween` and
/// `UiWorldAnchor`.
///
/// The shape's local `(0, 0)` sits at the anchor point plus `offset`; scale and `rotation` pivot there,
/// not on a bounds centre. `line` and `arc` draw only their `stroke`; the other kinds draw `fill`,
/// `stroke` or both. A shape with neither draws nothing. `gradient`, `feather` and `glow` only change how
/// it draws; they never change the hit area.
///
/// ```
/// use ludion_components::{UiShape, UiShapeType};
///
/// let shape: UiShape = serde_json::from_value(serde_json::json!({
///     "shape": { "type": "ring", "radius": 40, "thickness": 6, "sweep_deg": 270 },
///     "fill": [1, 1, 1, 1]
/// })).unwrap();
/// assert!(matches!(shape.shape, UiShapeType::Ring { sweep_deg, .. } if sweep_deg == 270.0));
/// ```
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct UiShape {
    /// Which canvas point the shape's origin is placed at (default [`Anchor::TopLeft`]).
    #[serde(default)]
    pub anchor: Anchor,
    /// Offset from the anchor point, in canvas units, **+Y down** (default `[0, 0]`).
    #[serde(default)]
    pub offset: [f32; 2],
    /// The [`UiGroup`](crate::UiGroup) the shape anchors inside, instead of the canvas (default none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<ludion_ecs::EntityRefSchema>")]
    pub group: Option<EntityId>,
    /// The geometry (required; the default is a circle of radius 16).
    #[serde(default)]
    pub shape: UiShapeType,
    /// Linear RGBA of the interior (default none). Not allowed on `line` or `arc`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill: Option<[f32; 4]>,
    /// The edge outline (default none). Required on `line` and `arc`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stroke: Option<UiStroke>,
    /// Cuts the `stroke` into dashes (default none: solid). Needs a `stroke`; a bad one is `L1621`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dash: Option<UiDash>,
    /// A radial colour ramp that replaces `fill` (default none). Not allowed on `line`, `arc` or `polyline`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gradient: Option<UiGradient>,
    /// Fades the shape's edge inward over this many canvas units, 0 or more (default `0`: hard edge).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub feather: f32,
    /// A halo outside the edge (default none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub glow: Option<UiGlow>,
    /// Degrees clockwise on screen about the origin (default `0`; non-finite is `L1620`).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub rotation: f32,
    /// Draw order: higher draws later (default `0`).
    #[serde(default)]
    pub order: i32,
    /// Whether the shape draws at all (default `true`).
    #[serde(default = "crate::yes")]
    pub visible: bool,
}

impl Default for UiShape {
    fn default() -> Self {
        UiShape {
            anchor: Anchor::TopLeft,
            offset: [0.0, 0.0],
            group: None,
            shape: UiShapeType::default(),
            fill: None,
            stroke: None,
            dash: None,
            gradient: None,
            feather: 0.0,
            glow: None,
            rotation: 0.0,
            order: 0,
            visible: true,
        }
    }
}

impl SemanticValidate for UiShape {
    /// Rejects (`L1621`) a non-finite number; a `radius` not above 0; a ring `thickness` outside
    /// `(0, radius]`; a wedge `inner_radius` outside `[0, radius)`; a `sweep_deg` outside `[0, 360]`; a
    /// negative `size` or `corner_radius`; a stroke `width` not above 0; and a `fill` on, or no `stroke`
    /// for, a `line`, `arc` or `polyline`. A `polygon` or `polyline` with a non-finite point or over 256
    /// points is rejected too (too few points is not an error). A negative `feather` or glow `width`, a
    /// gradient `radius` not above 0, a `gradient` on a `line`, `arc` or `polyline`, any soft field on a
    /// `polygon` or `polyline`, and a `glow` or non-zero `feather` with a `dash` are rejected as well. A non-finite `rotation` is `L1620`.
    fn validate_semantics(value: &Value) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        crate::ui::validate_rotation(value, &mut out);
        let mut reject = |pointer: String, what: String| {
            out.push(
                Diagnostic::new(code::UI_SHAPE_INVALID, what)
                    .with_path(pointer)
                    .with_help("fix the field; `ludion explain L1621`"),
            );
        };

        let mut finite = true;
        let mut check_finite =
            |pointer: &str, what: &str, v: &Value, reject: &mut dyn FnMut(String, String)| {
                let bad = |n: &Value| n.as_f64().is_some_and(|n| !engine_number(n).is_finite());
                let any_bad = match v.as_array() {
                    Some(array) => array
                        .iter()
                        .enumerate()
                        .find(|(_, n)| bad(n))
                        .map(|(i, _)| i),
                    None => bad(v).then_some(0),
                };
                if let Some(i) = any_bad {
                    finite = false;
                    let at = if v.is_array() {
                        format!("{pointer}/{i}")
                    } else {
                        pointer.to_string()
                    };
                    reject(at, format!("the `UiShape` {what} must be finite"));
                }
            };

        for key in ["offset", "fill"] {
            if let Some(v) = value.get(key) {
                check_finite(&format!("/{key}"), key, v, &mut reject);
            }
        }
        let shape = value.get("shape");
        let mut points_finite = true;
        if let Some(points) = shape
            .and_then(|s| s.get("points"))
            .and_then(Value::as_array)
        {
            if points.len() > MAX_POLYGON_POINTS {
                reject(
                    "/shape/points".into(),
                    format!(
                        "a `{}` takes at most {MAX_POLYGON_POINTS} points, got {}",
                        shape
                            .and_then(|s| s.get("type"))
                            .and_then(Value::as_str)
                            .unwrap_or("polygon"),
                        points.len()
                    ),
                );
            }
            for (i, point) in points.iter().enumerate() {
                if let Some(point) = point.as_array() {
                    for (j, n) in point.iter().enumerate() {
                        if n.as_f64().is_some_and(|n| !engine_number(n).is_finite()) {
                            points_finite = false;
                            reject(
                                format!("/shape/points/{i}/{j}"),
                                "the `UiShape` polygon point must be finite".into(),
                            );
                        }
                    }
                }
            }
        }
        if let Some(shape) = shape {
            for key in [
                "from",
                "to",
                "radius",
                "thickness",
                "inner_radius",
                "start_deg",
                "sweep_deg",
                "size",
                "corner_radius",
            ] {
                if let Some(v) = shape.get(key) {
                    check_finite(&format!("/shape/{key}"), key, v, &mut reject);
                }
            }
        }
        if let Some(dash) = value.get("dash").filter(|d| !d.is_null()) {
            for key in ["on", "off"] {
                if let Some(v) = dash.get(key) {
                    check_finite(
                        &format!("/dash/{key}"),
                        &format!("dash {key}"),
                        v,
                        &mut reject,
                    );
                }
            }
        }
        if let Some(v) = value.get("feather") {
            check_finite("/feather", "feather", v, &mut reject);
        }
        if let Some(glow) = value.get("glow").filter(|g| !g.is_null()) {
            for (key, what) in [("color", "glow color"), ("width", "glow width")] {
                if let Some(v) = glow.get(key) {
                    check_finite(&format!("/glow/{key}"), what, v, &mut reject);
                }
            }
        }
        if let Some(gradient) = value.get("gradient").filter(|g| !g.is_null()) {
            for (key, what) in [
                ("inner", "gradient inner"),
                ("outer", "gradient outer"),
                ("radius", "gradient radius"),
            ] {
                if let Some(v) = gradient.get(key) {
                    check_finite(&format!("/gradient/{key}"), what, v, &mut reject);
                }
            }
        }
        if let Some(stroke) = value.get("stroke") {
            let (stroke_finite, problems) = stroke_problems(stroke, "UiShape");
            finite &= stroke_finite;
            for (pointer, what) in problems {
                reject(pointer, what);
            }
        }
        if !finite || !points_finite {
            return out;
        }

        let number = |holder: Option<&Value>, key: &str, default: f64| -> f64 {
            holder
                .and_then(|h| h.get(key))
                .and_then(Value::as_f64)
                .map_or(default, engine_number)
        };
        let kind = shape
            .and_then(|s| s.get("type"))
            .and_then(Value::as_str)
            .unwrap_or("circle");
        let radius = number(shape, "radius", 16.0);
        if matches!(kind, "circle" | "ring" | "arc" | "wedge") && radius <= 0.0 {
            reject(
                "/shape/radius".into(),
                "the `UiShape` radius must be above 0".into(),
            );
        }
        if kind == "ring" {
            let thickness = number(shape, "thickness", 0.0);
            if thickness <= 0.0 || thickness > radius {
                reject(
                    "/shape/thickness".into(),
                    format!(
                        "the ring `thickness` ({thickness}) must be above 0 and at most its radius ({radius})"
                    ),
                );
            }
        }
        if kind == "wedge" {
            let inner = number(shape, "inner_radius", 0.0);
            if inner < 0.0 || inner >= radius {
                reject(
                    "/shape/inner_radius".into(),
                    format!(
                        "the wedge `inner_radius` ({inner}) must be in [0, radius) with radius {radius}"
                    ),
                );
            }
        }
        if matches!(kind, "ring" | "arc" | "wedge") {
            let sweep = number(shape, "sweep_deg", 360.0);
            if !(0.0..=360.0).contains(&sweep) {
                reject(
                    "/shape/sweep_deg".into(),
                    format!("`sweep_deg` ({sweep}) must be in [0, 360]"),
                );
            }
        }
        if kind == "rounded_rect" {
            if let Some(size) = shape.and_then(|s| s.get("size")).and_then(Value::as_array) {
                for (i, n) in size.iter().enumerate() {
                    if n.as_f64().is_some_and(|n| engine_number(n) < 0.0) {
                        reject(
                            format!("/shape/size/{i}"),
                            "the rounded_rect `size` must not be negative".into(),
                        );
                    }
                }
            }
            if number(shape, "corner_radius", 0.0) < 0.0 {
                reject(
                    "/shape/corner_radius".into(),
                    "the rounded_rect `corner_radius` must not be negative".into(),
                );
            }
        }
        let stroke = value.get("stroke").filter(|s| !s.is_null());
        if matches!(kind, "line" | "arc" | "polyline") {
            if value.get("fill").is_some_and(|f| !f.is_null()) {
                reject(
                    "/fill".into(),
                    format!("a `{kind}` draws only its stroke; remove `fill`"),
                );
            }
            if stroke.is_none() {
                reject(
                    "/stroke".into(),
                    format!("a `{kind}` draws only its stroke; give it a `stroke`"),
                );
            }
        }
        let present = |key: &str| value.get(key).is_some_and(|v| !v.is_null());
        if number(Some(value), "feather", 0.0) < 0.0 {
            reject(
                "/feather".into(),
                "the `UiShape` `feather` must not be negative".into(),
            );
        }
        if number(value.get("glow"), "width", 0.0) < 0.0 {
            reject(
                "/glow/width".into(),
                "the `UiShape` glow `width` must not be negative".into(),
            );
        }
        if value
            .get("gradient")
            .and_then(|g| g.get("radius"))
            .and_then(Value::as_f64)
            .is_some_and(|r| engine_number(r) <= 0.0)
        {
            reject(
                "/gradient/radius".into(),
                "the `UiShape` gradient `radius` must be above 0".into(),
            );
        }
        if present("gradient") && matches!(kind, "line" | "arc" | "polyline") {
            reject(
                "/gradient".into(),
                format!("a `{kind}` draws only its stroke; a `gradient` needs a fill-able shape"),
            );
        }
        if matches!(kind, "polygon" | "polyline") {
            for field in ["feather", "glow", "gradient"] {
                let set = if field == "feather" {
                    number(Some(value), field, 0.0) != 0.0
                } else {
                    present(field)
                };
                if set {
                    reject(
                        format!("/{field}"),
                        format!(
                            "`{field}` on a `{kind}` is not supported yet; use a circle, ring, arc, wedge, rounded_rect or line"
                        ),
                    );
                }
            }
        }
        if value.get("dash").is_some_and(|d| !d.is_null()) {
            for field in ["glow", "feather"] {
                let set = if field == "feather" {
                    number(Some(value), field, 0.0) != 0.0
                } else {
                    present(field)
                };
                if set {
                    reject(
                        format!("/{field}"),
                        format!(
                            "`{field}` with a `dash` is not supported yet; drop the `dash` or the `{field}`"
                        ),
                    );
                }
            }
        }
        if let Some(dash) = value.get("dash").filter(|d| !d.is_null()) {
            if stroke.is_none() {
                reject(
                    "/dash".into(),
                    "a `dash` cuts the stroke; give the shape a `stroke`".into(),
                );
            }
            if number(Some(dash), "on", 1.0) <= 0.0 {
                reject(
                    "/dash/on".into(),
                    "the `dash` `on` length must be above 0".into(),
                );
            }
            if number(Some(dash), "off", 0.0) < 0.0 {
                reject(
                    "/dash/off".into(),
                    "the `dash` `off` length must not be negative".into(),
                );
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn codes_at(value: Value) -> Vec<(String, String)> {
        UiShape::validate_semantics(&value)
            .into_iter()
            .map(|d| (d.code.as_str().to_string(), d.path.unwrap_or_default()))
            .collect()
    }

    fn soft() -> Value {
        json!({
            "shape": { "type": "circle", "radius": 20.0 },
            "fill": [1.0, 1.0, 1.0, 1.0],
            "gradient": { "inner": [1.0, 0.0, 0.0, 1.0], "outer": [0.0, 0.0, 1.0, 0.0], "radius": 30.0 },
            "feather": 4.0,
            "glow": { "color": [1.0, 1.0, 0.0, 0.5], "width": 12.0, "falloff": "exp" }
        })
    }

    #[test]
    fn the_soft_fields_round_trip_and_omit_their_defaults() {
        let shape: UiShape = serde_json::from_value(soft()).unwrap();
        assert_eq!(shape.glow.unwrap().falloff, UiGlowFalloff::Exp);
        let out = serde_json::to_value(&shape).unwrap();
        for key in ["gradient", "feather", "glow"] {
            assert_eq!(out[key], soft()[key], "{key}");
        }
        let mut plain = soft();
        plain["glow"]["falloff"] = json!("smooth");
        plain["gradient"].as_object_mut().unwrap().remove("radius");
        let shape: UiShape = serde_json::from_value(plain).unwrap();
        let out = serde_json::to_value(&shape).unwrap();
        assert!(out["glow"].get("falloff").is_none());
        assert!(out["gradient"].get("radius").is_none());
        assert_eq!(serde_json::from_value::<UiShape>(out).unwrap(), shape);
    }

    #[test]
    fn a_dash_rejects_glow_and_feather_but_takes_a_gradient() {
        let dashed = |extra: Value| {
            let mut v = json!({
                "shape": { "type": "circle", "radius": 20.0 },
                "stroke": { "width": 2.0, "color": [1.0, 1.0, 1.0, 1.0] },
                "dash": { "on": 4.0, "off": 2.0 }
            });
            v.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            codes_at(v)
        };
        let gradient =
            json!({ "gradient": { "inner": [1.0, 1.0, 1.0, 1.0], "outer": [0.0, 0.0, 0.0, 0.0] } });
        assert!(dashed(gradient).is_empty());
        let glow = json!({ "glow": { "color": [1.0, 1.0, 1.0, 1.0], "width": 4.0 } });
        assert_eq!(dashed(glow), [("L1621".to_string(), "/glow".to_string())]);
        assert_eq!(
            dashed(json!({ "feather": 2.0 })),
            [("L1621".to_string(), "/feather".to_string())]
        );
        assert!(dashed(json!({ "feather": 0.0 })).is_empty());
    }

    #[test]
    fn absent_soft_fields_write_no_keys() {
        let out = serde_json::to_value(UiShape::default()).unwrap();
        for key in ["feather", "glow", "gradient"] {
            assert!(out.get(key).is_none(), "{key}");
        }
        let zero: UiShape = serde_json::from_value(json!({ "feather": 0.0 })).unwrap();
        assert!(serde_json::to_value(zero).unwrap().get("feather").is_none());
    }

    #[test]
    fn the_soft_fields_round_trip_through_canonical_yaml() {
        let registry = crate::builtin_registry();
        let text = ludion_scene::emit(
            &ludion_scene::parse(SOFT_SCENE).expect("the scene parses"),
            &registry,
        );
        assert_eq!(text, SOFT_SCENE);
    }

    const SOFT_SCENE: &str = "\
format: 1
entities:
  - components:
      UiShape:
        shape:
          type: circle
          radius: 20.0
        fill:
          - 1.0
          - 1.0
          - 1.0
          - 1.0
        gradient:
          inner:
            - 1.0
            - 0.0
            - 0.0
            - 1.0
          outer:
            - 0.0
            - 0.0
            - 1.0
            - 0.0
          radius: 30.0
        feather: 4.0
        glow:
          color:
            - 1.0
            - 1.0
            - 0.0
            - 0.5
          width: 12.0
          falloff: exp
";

    #[test]
    fn each_bad_soft_field_names_its_pointer() {
        let l1621 = |at: &str| ("L1621".to_string(), at.to_string());
        let with = |edit: &dyn Fn(&mut Value)| {
            let mut v = soft();
            edit(&mut v);
            v
        };
        let stroke = json!({ "width": 2, "color": [1, 1, 1, 1] });
        let line = json!({ "type": "line", "from": [0, 0], "to": [4, 0] });
        let poly = json!({ "type": "polygon", "points": [[0, 0], [4, 0], [0, 4]] });
        for (value, at) in [
            (with(&|v| v["feather"] = json!(-1.0)), "/feather"),
            (with(&|v| v["feather"] = json!(1e300)), "/feather"),
            (with(&|v| v["glow"]["width"] = json!(-1.0)), "/glow/width"),
            (with(&|v| v["glow"]["width"] = json!(1e300)), "/glow/width"),
            (
                with(&|v| v["glow"]["color"] = json!([1.0, 1e300, 0.0, 1.0])),
                "/glow/color/1",
            ),
            (
                with(&|v| v["gradient"]["inner"] = json!([1e300, 0.0, 0.0, 1.0])),
                "/gradient/inner/0",
            ),
            (
                with(&|v| v["gradient"]["outer"] = json!([0.0, 0.0, 1e300, 1.0])),
                "/gradient/outer/2",
            ),
            (
                with(&|v| v["gradient"]["radius"] = json!(0.0)),
                "/gradient/radius",
            ),
            (
                with(&|v| v["gradient"]["radius"] = json!(-2.0)),
                "/gradient/radius",
            ),
            (
                with(&|v| {
                    v["shape"] = line.clone();
                    v.as_object_mut().unwrap().remove("fill");
                    v.as_object_mut().unwrap().remove("feather");
                    v.as_object_mut().unwrap().remove("glow");
                    v["stroke"] = stroke.clone();
                }),
                "/gradient",
            ),
            (
                with(&|v| {
                    v["shape"] = poly.clone();
                    v.as_object_mut().unwrap().remove("glow");
                    v.as_object_mut().unwrap().remove("gradient");
                }),
                "/feather",
            ),
            (
                with(&|v| {
                    v["shape"] = poly.clone();
                    v.as_object_mut().unwrap().remove("gradient");
                    v["feather"] = json!(0.0);
                }),
                "/glow",
            ),
            (
                with(&|v| {
                    v["shape"] = poly.clone();
                    v.as_object_mut().unwrap().remove("glow");
                    v["feather"] = json!(0.0);
                }),
                "/gradient",
            ),
        ] {
            let got = codes_at(value.clone());
            assert!(got.contains(&l1621(at)), "{value}: {got:?}");
        }
    }

    #[test]
    fn soft_fields_that_are_allowed_are_accepted() {
        assert!(codes_at(soft()).is_empty(), "gradient with fill");
        let stroke = json!({ "width": 2, "color": [1, 1, 1, 1] });
        for shape in [
            json!({ "type": "line", "from": [0, 0], "to": [4, 0] }),
            json!({ "type": "arc", "radius": 10 }),
        ] {
            let got = codes_at(json!({
                "shape": shape, "stroke": stroke,
                "feather": 3.0, "glow": { "color": [1, 1, 1, 1], "width": 0.0 }
            }));
            assert!(got.is_empty(), "{got:?}");
        }
        let got = codes_at(json!({
            "shape": { "type": "polygon", "points": [[0, 0], [4, 0], [0, 4]] },
            "fill": [1, 1, 1, 1], "feather": 0.0, "glow": null, "gradient": null
        }));
        assert!(got.is_empty(), "{got:?}");
    }

    #[test]
    fn every_kind_round_trips() {
        for shape in [
            json!({ "type": "line", "from": [0.0, 0.0], "to": [10.0, 4.0], "cap": "round" }),
            json!({ "type": "circle", "radius": 8.0 }),
            json!({ "type": "ring", "radius": 20.0, "thickness": 4.0, "start_deg": 30.0, "sweep_deg": 90.0 }),
            json!({ "type": "arc", "radius": 20.0, "start_deg": 10.0 }),
            json!({ "type": "wedge", "radius": 20.0, "inner_radius": 5.0, "sweep_deg": 45.0 }),
            json!({ "type": "rounded_rect", "size": [40.0, 20.0], "corner_radius": 6.0 }),
            json!({ "type": "polygon", "points": [[0.0, 0.0], [10.0, 0.0], [5.0, 8.0]] }),
        ] {
            let kind: UiShapeType = serde_json::from_value(shape.clone()).unwrap();
            assert_eq!(serde_json::to_value(kind).unwrap(), shape);
        }
    }

    #[test]
    fn the_default_round_trips() {
        let shape = UiShape::default();
        let value = serde_json::to_value(&shape).unwrap();
        assert_eq!(value["shape"], json!({ "type": "circle", "radius": 16.0 }));
        assert_eq!(serde_json::from_value::<UiShape>(value).unwrap(), shape);
    }

    #[test]
    fn a_valid_shape_has_no_diagnostics() {
        assert!(
            codes_at(json!({
                "shape": { "type": "arc", "radius": 20, "sweep_deg": 0 },
                "stroke": { "width": 2, "color": [1, 1, 1, 1] }
            }))
            .is_empty()
        );
    }

    #[test]
    fn a_dashed_circle_round_trips_and_an_absent_dash_stays_absent() {
        let value = json!({
            "shape": { "type": "circle", "radius": 8.0 },
            "stroke": { "width": 2.0, "color": [1.0, 1.0, 1.0, 1.0] },
            "dash": { "on": 4.0, "off": 2.0 }
        });
        let shape: UiShape = serde_json::from_value(value).unwrap();
        assert_eq!(shape.dash, Some(UiDash { on: 4.0, off: 2.0 }));
        let back = serde_json::to_value(&shape).unwrap();
        assert_eq!(back["dash"], json!({ "on": 4.0, "off": 2.0 }));
        assert!(
            serde_json::to_value(UiShape::default())
                .unwrap()
                .get("dash")
                .is_none()
        );
    }

    #[test]
    fn each_bad_dash_names_its_pointer() {
        let l1621 = |at: &str| vec![("L1621".to_string(), at.to_string())];
        let shape = |dash: Value| {
            json!({
                "shape": { "type": "circle", "radius": 8 },
                "stroke": { "width": 2, "color": [1, 1, 1, 1] },
                "dash": dash
            })
        };
        assert_eq!(
            codes_at(shape(json!({ "on": 1e300, "off": 1 }))),
            l1621("/dash/on")
        );
        assert_eq!(
            codes_at(shape(json!({ "on": 1, "off": 1e300 }))),
            l1621("/dash/off")
        );
        assert_eq!(
            codes_at(shape(json!({ "on": 0, "off": 1 }))),
            l1621("/dash/on")
        );
        assert_eq!(
            codes_at(shape(json!({ "on": 1, "off": -1 }))),
            l1621("/dash/off")
        );
        assert_eq!(
            codes_at(json!({
                "shape": { "type": "circle", "radius": 8 },
                "fill": [1, 1, 1, 1],
                "dash": { "on": 1, "off": 1 }
            })),
            l1621("/dash")
        );
        assert!(codes_at(shape(json!({ "on": 3, "off": 0 }))).is_empty());
    }

    #[test]
    fn each_bad_field_names_its_pointer() {
        let l1621 = |at: &str| ("L1621".to_string(), at.to_string());
        let stroke = json!({ "width": 2, "color": [1, 1, 1, 1] });
        for (value, at) in [
            (
                json!({ "shape": { "type": "circle", "radius": 0 }, "fill": [1, 1, 1, 1] }),
                "/shape/radius",
            ),
            (
                json!({ "shape": { "type": "ring", "radius": 10, "thickness": 11 } }),
                "/shape/thickness",
            ),
            (
                json!({ "shape": { "type": "ring", "radius": 10, "thickness": 0 } }),
                "/shape/thickness",
            ),
            (
                json!({ "shape": { "type": "wedge", "radius": 10, "inner_radius": 10 } }),
                "/shape/inner_radius",
            ),
            (
                json!({ "shape": { "type": "wedge", "radius": 10, "sweep_deg": 361 } }),
                "/shape/sweep_deg",
            ),
            (
                json!({ "shape": { "type": "rounded_rect", "size": [-1, 2] } }),
                "/shape/size/0",
            ),
            (
                json!({ "shape": { "type": "rounded_rect", "size": [1, 2], "corner_radius": -1 } }),
                "/shape/corner_radius",
            ),
            (
                json!({ "shape": { "type": "circle", "radius": 4 }, "stroke": { "width": 0, "color": [1, 1, 1, 1] } }),
                "/stroke/width",
            ),
            (
                json!({ "shape": { "type": "circle", "radius": 4 }, "fill": [1e300, 1, 1, 1] }),
                "/fill/0",
            ),
        ] {
            let got = codes_at(value.clone());
            assert!(got.contains(&l1621(at)), "{value}: {got:?}");
        }
        let _ = stroke;
    }

    #[test]
    fn a_fill_on_an_arc_or_a_strokeless_line_is_rejected() {
        let got = codes_at(json!({
            "shape": { "type": "arc", "radius": 10 },
            "fill": [1, 1, 1, 1],
            "stroke": { "width": 2, "color": [1, 1, 1, 1] }
        }));
        assert_eq!(got, vec![("L1621".to_string(), "/fill".to_string())]);
        let got = codes_at(json!({ "shape": { "type": "line", "from": [0, 0], "to": [4, 0] } }));
        assert_eq!(got, vec![("L1621".to_string(), "/stroke".to_string())]);
    }

    #[test]
    fn polygon_points_are_validated() {
        let l1621 = |at: &str| ("L1621".to_string(), at.to_string());
        let got = codes_at(json!({
            "shape": { "type": "polygon", "points": [[0, 0], [1e300, 0], [0, 4]] },
            "fill": [1, 1, 1, 1]
        }));
        assert_eq!(got, vec![l1621("/shape/points/1/0")]);
        let many: Vec<Value> = (0..257).map(|i| json!([i, 0])).collect();
        let got = codes_at(json!({ "shape": { "type": "polygon", "points": many } }));
        assert_eq!(got, vec![l1621("/shape/points")]);
        let got = codes_at(json!({
            "shape": { "type": "polygon", "points": [[0, 0], [4, 0], [0, 4]] },
            "stroke": { "width": 2, "color": [1, 1, 1, 1] }
        }));
        assert!(got.is_empty(), "{got:?}");
        let got = codes_at(json!({
            "shape": { "type": "polygon", "points": [[0, 0], [4, 0]] },
            "fill": [1, 1, 1, 1]
        }));
        assert!(got.is_empty(), "{got:?}");
    }

    #[test]
    fn polylines_and_joined_polygons_round_trip_with_defaults_omitted() {
        for shape in [
            json!({ "type": "polyline", "points": [[0.0, 0.0], [10.0, 0.0], [5.0, 8.0]] }),
            json!({
                "type": "polyline", "points": [[0.0, 0.0], [10.0, 0.0], [5.0, 8.0]],
                "closed": true, "join": "round", "cap": "round"
            }),
            json!({ "type": "polygon", "points": [[0.0, 0.0], [10.0, 0.0], [5.0, 8.0]], "join": "bevel" }),
        ] {
            let kind: UiShapeType = serde_json::from_value(shape.clone()).unwrap();
            assert_eq!(serde_json::to_value(kind).unwrap(), shape);
        }
    }

    #[test]
    fn a_polyline_is_stroke_only_with_finite_bounded_points() {
        let l1621 = |at: &str| ("L1621".to_string(), at.to_string());
        let stroke = json!({ "width": 2, "color": [1, 1, 1, 1] });
        let points = json!([[0, 0], [4, 0], [0, 4]]);
        let got = codes_at(json!({
            "shape": { "type": "polyline", "points": points },
            "fill": [1, 1, 1, 1], "stroke": stroke
        }));
        assert_eq!(got, vec![l1621("/fill")]);
        let got = codes_at(json!({ "shape": { "type": "polyline", "points": points } }));
        assert_eq!(got, vec![l1621("/stroke")]);
        let got = codes_at(json!({
            "shape": { "type": "polyline", "points": [[0, 0], [0, 1e300]] }, "stroke": stroke
        }));
        assert_eq!(got, vec![l1621("/shape/points/1/1")]);
        let many: Vec<Value> = (0..257).map(|i| json!([i, 0])).collect();
        let got =
            codes_at(json!({ "shape": { "type": "polyline", "points": many }, "stroke": stroke }));
        assert_eq!(got, vec![l1621("/shape/points")]);
        let got = codes_at(json!({
            "shape": { "type": "polyline", "points": [[0, 0]], "closed": true }, "stroke": stroke
        }));
        assert!(got.is_empty(), "{got:?}");
    }

    #[test]
    fn a_nan_rotation_is_l1620() {
        let got = codes_at(json!({
            "shape": { "type": "circle", "radius": 4 },
            "rotation": 1e300
        }));
        assert_eq!(got, vec![("L1620".to_string(), "/rotation".to_string())]);
    }
}
