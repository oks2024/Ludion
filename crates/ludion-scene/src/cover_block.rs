//! The scene's top-level `cover:` block: a `CoverConfig` as YAML. The scene crate keeps it as an
//! erased JSON value — `ludion-engine` owns the type, merges the mapping over its defaults and
//! validates it — and knows only the key order the emitter writes.

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use serde_json::Value;

use crate::parse::node_to_value;
use crate::yaml::{Node, NodeValue};

/// `CoverConfig`'s field names in declaration order (pinned by a `ludion-engine` test).
pub const COVER_KEY_ORDER: [&str; 26] = [
    "layers",
    "radius",
    "height",
    "levels",
    "level_tolerance",
    "min_width",
    "max_face_tilt_deg",
    "max_slope_deg",
    "step_height",
    "floor_gap",
    "min_opening",
    "join_gap",
    "join_offset",
    "join_angle_deg",
    "depth",
    "station_spacing",
    "lean_reach",
    "over_height",
    "sight_height",
    "vault_height",
    "vault_depth",
    "vault_drop",
    "rest_speed",
    "rest_ticks",
    "spot_spacing",
    "hold_drift",
];

/// `CoverLevel`'s field names in declaration order (pinned by a `ludion-engine` test).
pub const COVER_LEVEL_KEY_ORDER: [&str; 2] = ["name", "height"];

/// Parses the `cover:` mapping into a JSON value, document key order kept. `None` when it is not a
/// mapping.
pub(crate) fn parse_cover(node: &Node, diagnostics: &mut Vec<Diagnostic>) -> Option<Value> {
    if !matches!(node.value, NodeValue::Mapping(_)) {
        diagnostics.push(
            Diagnostic::new(
                code::SCENE_TYPE_MISMATCH,
                format!(
                    "`cover` must be a mapping of cover settings, found {} (line {})",
                    node.value.type_phrase(),
                    node.line
                ),
            )
            .with_path("/cover")
            .with_help("write the settings you change as keys:\n  cover:\n    radius: 0.3"),
        );
        return None;
    }
    Some(node_to_value(node))
}

/// The synthesized schema the emitter orders `cover:` keys by: known keys in declaration order.
pub(crate) fn cover_schema() -> &'static Value {
    static SCHEMA: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    SCHEMA.get_or_init(|| {
        let props = |keys: &[&str]| -> serde_json::Map<String, Value> {
            keys.iter()
                .map(|key| ((*key).to_string(), serde_json::json!({})))
                .collect()
        };
        let mut properties = props(&COVER_KEY_ORDER);
        properties.insert(
            "levels".to_string(),
            serde_json::json!({ "items": { "properties": props(&COVER_LEVEL_KEY_ORDER) } }),
        );
        serde_json::json!({ "properties": properties })
    })
}
