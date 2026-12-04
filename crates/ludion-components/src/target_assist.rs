//! The [`TargetAssist`], [`TargetAssistInput`] and [`TargetAssistState`] components, and their
//! opt-in [`register_target_assist_components`].

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::ids::EntityId;
use ludion_ecs::{Registry, SemanticValidate};
use ludion_physics::LayerSet;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Target help on an attacker: which candidates count, how they score, how long a pick is kept,
/// and which physics layers hide a candidate.
///
/// ```yaml
/// TargetAssist:
///   max_distance: 4.0        # metres, 3D
///   max_angle_deg: 60.0      # half-angle of the aim cone
///   candidate_layers: 1      # a spatial3d layer mask
///   blocked_by: [wall]       # physics layers; empty means no view test
/// ```
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct TargetAssist {
    /// The 3D reach in metres, inclusive (default `4.0`).
    pub max_distance: f32,
    /// The half-angle of the aim cone in degrees, in (0, 180] (default `60.0`).
    pub max_angle_deg: f32,
    /// The weight of the angle off aim in the score (default `1.0`).
    pub angle_weight: f32,
    /// The weight of the distance in the score (default `0.5`).
    pub distance_weight: f32,
    /// The score bonus of the kept target (default `0.25`).
    pub keep_margin: f32,
    /// Degrees added to `max_angle_deg` for the kept target's cone only (default `10.0`).
    pub keep_angle_slack_deg: f32,
    /// Metres added to `max_distance` for the kept target's range only (default `0.5`).
    pub keep_distance_slack: f32,
    /// The most view rays one tick casts, in 1 to 64 (default `3`).
    pub max_view_checks: u32,
    /// A safety cap on candidates scored per hero per tick; over it, the nearest are kept. In 1 to
    /// 4096 (default `256`).
    pub max_candidates: u32,
    /// The `spatial3d` layer mask a candidate's `SpatialVolume` must share (default `1`).
    pub candidate_layers: u32,
    /// Physics layers that hide a candidate; empty means no view test.
    pub blocked_by: LayerSet,
    /// The view ray starts this far above the attacker's origin (default `1.0`).
    pub eye_height: f32,
    /// Height above the target's index centre that the clear-view ray aims at (default `1.0`).
    pub target_height: f32,
}

impl Default for TargetAssist {
    fn default() -> Self {
        Self {
            max_distance: 4.0,
            max_angle_deg: 60.0,
            angle_weight: 1.0,
            distance_weight: 0.5,
            keep_margin: 0.25,
            keep_angle_slack_deg: 10.0,
            keep_distance_slack: 0.5,
            max_view_checks: 3,
            max_candidates: 256,
            candidate_layers: 1,
            blocked_by: LayerSet::default(),
            eye_height: 1.0,
            target_height: 1.0,
        }
    }
}

/// The attacker's aim and switch request for this tick. Game-written; `switch` is cleared by the
/// engine once read.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Default)]
#[serde(default, deny_unknown_fields)]
pub struct TargetAssistInput {
    /// The stick as a world x/z direction; `None` aims along the facing.
    pub stick: Option<[f32; 2]>,
    /// A one-shot request to step to the next target on one side.
    pub switch: Option<TargetSwitch>,
}

/// Which way a [`TargetAssistInput::switch`] steps.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TargetSwitch {
    /// Toward the next target counter-clockwise, seen from above.
    Left,
    /// Toward the next target clockwise, seen from above.
    Right,
}

/// The attacker's current target. Engine-written; a game reads it.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Default)]
#[serde(default, deny_unknown_fields)]
pub struct TargetAssistState {
    /// The picked target; `None` when nothing qualifies.
    #[schemars(with = "Option<ludion_ecs::EntityRefSchema>")]
    pub target: Option<EntityId>,
    /// How many view checks the last tick made.
    pub view_checks: u32,
}

impl SemanticValidate for TargetAssist {
    /// `L1345` at each field's JSON Pointer for a non-positive `max_distance`, a `max_angle_deg`
    /// outside (0, 180], a negative weight, `keep_margin` or keep slack, a `max_view_checks` outside 1 to 64,
    /// a `max_candidates` outside 1 to 4096, a zero `candidate_layers`, or a non-finite number.
    fn validate_semantics(value: &Value) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        let number = |field: &str| value.get(field).and_then(crate::as_stored_f32);
        if let Some(n) = number("max_distance")
            && !(n.is_finite() && n > 0.0)
        {
            out.push(invalid("max_distance", n, "a finite value above 0"));
        }
        if let Some(n) = number("max_angle_deg")
            && !(n.is_finite() && n > 0.0 && n <= 180.0)
        {
            out.push(invalid("max_angle_deg", n, "a value in (0, 180]"));
        }
        for field in [
            "angle_weight",
            "distance_weight",
            "keep_margin",
            "keep_angle_slack_deg",
            "keep_distance_slack",
        ] {
            if let Some(n) = number(field)
                && !(n.is_finite() && n >= 0.0)
            {
                out.push(invalid(field, n, "a finite value of 0 or more"));
            }
        }
        for (field, max) in [("max_view_checks", 64), ("max_candidates", 4096)] {
            if let Some(n) = value.get(field).and_then(Value::as_u64)
                && !(1..=max).contains(&n)
            {
                out.push(invalid(field, n, &format!("a value in 1 to {max}")));
            }
        }
        if value.get("candidate_layers").and_then(Value::as_u64) == Some(0) {
            out.push(invalid("candidate_layers", 0, "at least one layer bit"));
        }
        for field in ["eye_height", "target_height"] {
            if let Some(n) = number(field)
                && !n.is_finite()
            {
                out.push(invalid(field, n, "a finite value"));
            }
        }
        out
    }
}

/// `L1345` — a `TargetAssist` field is out of range.
fn invalid(field: &str, value: impl std::fmt::Display, want: &str) -> Diagnostic {
    Diagnostic::new(
        code::TARGET_ASSIST_INVALID,
        format!("TargetAssist `{field}` is {value}, out of range"),
    )
    .with_path(format!("/{field}"))
    .with_help(format!(
        "give `{field}` {want}, or omit it to take its default"
    ))
}

impl SemanticValidate for TargetAssistInput {
    fn validate_semantics(_value: &Value) -> Vec<Diagnostic> {
        Vec::new()
    }
}

impl SemanticValidate for TargetAssistState {
    fn validate_semantics(_value: &Value) -> Vec<Diagnostic> {
        Vec::new()
    }
}

/// Registers [`TargetAssist`], [`TargetAssistInput`] and [`TargetAssistState`], in that order,
/// all sim-only.
///
/// Opt-in: never part of [`builtin_registry`](crate::builtin_registry), so a game that does not
/// call it keeps its registration order and world hash.
pub fn register_target_assist_components(registry: &mut Registry) -> Result<(), Diagnostic> {
    registry.register_validated::<TargetAssist>("TargetAssist")?;
    registry.register_validated::<TargetAssistInput>("TargetAssistInput")?;
    registry.register_validated::<TargetAssistState>("TargetAssistState")?;
    for name in ["TargetAssist", "TargetAssistInput", "TargetAssistState"] {
        registry.mark_sim_only(name)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn paths(value: &Value) -> Vec<String> {
        let mut found: Vec<String> = TargetAssist::validate_semantics(value)
            .into_iter()
            .inspect(|d| assert_eq!(d.code, code::TARGET_ASSIST_INVALID))
            .map(|d| d.path.clone().unwrap_or_default())
            .collect();
        found.sort();
        found
    }

    #[test]
    fn the_default_is_valid_and_takes_every_default() {
        let assist: TargetAssist = serde_json::from_value(json!({})).unwrap();
        assert_eq!(assist, TargetAssist::default());
        assert_eq!(assist.max_distance, 4.0);
        assert_eq!(assist.max_view_checks, 3);
        assert_eq!(assist.max_candidates, 256);
        assert_eq!(assist.target_height, 1.0);
        assert!(assist.blocked_by.is_empty());
        assert!(paths(&serde_json::to_value(&assist).unwrap()).is_empty());
    }

    #[test]
    fn each_invalid_field_reports_l1345_at_its_pointer() {
        for (field, bad) in [
            ("max_distance", json!(0.0)),
            ("max_distance", json!(1e300)),
            ("max_angle_deg", json!(0.0)),
            ("max_angle_deg", json!(180.5)),
            ("angle_weight", json!(-0.1)),
            ("distance_weight", json!(-1.0)),
            ("keep_margin", json!(1e300)),
            ("keep_angle_slack_deg", json!(-1.0)),
            ("keep_distance_slack", json!(1e300)),
            ("max_view_checks", json!(0)),
            ("max_view_checks", json!(65)),
            ("max_candidates", json!(0)),
            ("max_candidates", json!(4097)),
            ("candidate_layers", json!(0)),
            ("eye_height", json!(-1e300)),
            ("target_height", json!(1e300)),
        ] {
            let mut value = serde_json::to_value(TargetAssist::default()).unwrap();
            value[field] = bad.clone();
            assert_eq!(paths(&value), vec![format!("/{field}")], "{field}: {bad}");
        }
    }

    #[test]
    fn the_range_edges_are_valid() {
        let value = json!({
            "max_angle_deg": 180.0,
            "angle_weight": 0.0,
            "max_view_checks": 64,
            "max_candidates": 4096,
            "eye_height": -0.5,
        });
        assert!(paths(&value).is_empty());
    }

    #[test]
    fn input_and_state_round_trip() {
        let input = TargetAssistInput {
            stick: Some([1.0, -0.5]),
            switch: Some(TargetSwitch::Left),
        };
        let value = serde_json::to_value(input).unwrap();
        assert_eq!(value["switch"], json!("left"));
        assert_eq!(
            serde_json::from_value::<TargetAssistInput>(value).unwrap(),
            input
        );
        let state = TargetAssistState {
            target: Some(EntityId::new(4, 1)),
            view_checks: 2,
        };
        let back = serde_json::to_value(state).unwrap();
        assert_eq!(
            serde_json::from_value::<TargetAssistState>(back).unwrap(),
            state
        );
    }

    #[test]
    fn input_and_state_refuse_unknown_keys() {
        assert!(
            serde_json::from_value::<TargetAssistInput>(json!({ "stik": [1.0, 0.0] })).is_err()
        );
        assert!(serde_json::from_value::<TargetAssistState>(json!({ "targt": null })).is_err());
    }
}
