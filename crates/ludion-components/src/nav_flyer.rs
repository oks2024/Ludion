//! [`NavBehaviour`] and [`NavOrbitSense`], the steering choices of a flying `NavAgent`, and the rule
//! that keeps them off walkers.

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// What a flying `NavAgent` does with its aim point. Walkers only [`Seek`](NavBehaviour::Seek).
///
/// ```yaml
/// components:
///   NavAgent:
///     flying: true
///     behaviour: arrive
/// ```
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum NavBehaviour {
    /// Head for the aim at full speed, stopping inside `arrive_radius`.
    #[default]
    Seek,
    /// Seek, slowing from `slow_radius` down to nothing at `arrive_radius`.
    Arrive,
    /// Head for where a moving target will be, and hold station beside it.
    Pursue,
    /// Head directly away from the aim.
    Flee,
    /// Head directly away from where a moving target will be.
    Evade,
    /// Circle the aim at `orbit_radius`.
    Orbit,
}

/// Which way an orbiting `NavAgent` turns, seen from the positive end of the orbit axis.
///
/// ```yaml
/// components:
///   NavAgent:
///     flying: true
///     behaviour: orbit
///     orbit_sense: cw
/// ```
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum NavOrbitSense {
    /// Counter-clockwise.
    #[default]
    Ccw,
    /// Clockwise.
    Cw,
}

/// Rejects a walker (`flying` absent or `false`) with a flyer-only `NavAgent` setting (`L1529`,
/// pointers `/behaviour`, `/target_entity`, `/turn_rate_deg`). `agent` is the `NavAgent` JSON value.
pub(crate) fn validate_flyer_fields(agent: &Value) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    if agent.get("flying").and_then(Value::as_bool) == Some(true) {
        return out;
    }
    let present = |field: &str| agent.get(field).is_some_and(|v| !v.is_null());
    let behaviour = agent.get("behaviour").and_then(Value::as_str);
    for (field, set) in [
        ("behaviour", behaviour.is_some_and(|b| b != "seek")),
        ("target_entity", present("target_entity")),
        ("turn_rate_deg", present("turn_rate_deg")),
    ] {
        if set {
            out.push(
                Diagnostic::new(
                    code::NAV_FLYER_ONLY,
                    format!("a walking `NavAgent` cannot have `{field}`"),
                )
                .with_path(format!("/{field}"))
                .with_help("set `flying: true`, or remove it; `ludion explain L1529`"),
            );
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NavAgent;
    use ludion_ecs::SemanticValidate;
    use serde_json::json;

    #[test]
    fn defaults_are_omitted() {
        let agent: NavAgent = serde_json::from_value(json!({})).unwrap();
        assert_eq!(agent.behaviour, NavBehaviour::Seek);
        assert_eq!(agent.orbit_sense, NavOrbitSense::Ccw);
        assert_eq!((agent.slow_radius, agent.orbit_radius), (4.0, 4.0));
        assert_eq!(agent.turn_rate_deg, None);
        assert_eq!(serde_json::to_value(agent).unwrap(), json!({}));
    }

    #[test]
    fn each_flyer_only_setting_is_refused_on_a_walker() {
        for (walker, path) in [
            (json!({ "behaviour": "arrive" }), "/behaviour"),
            (
                json!({ "flying": false, "target_entity": "e1" }),
                "/target_entity",
            ),
            (json!({ "turn_rate_deg": 90.0 }), "/turn_rate_deg"),
        ] {
            let found = NavAgent::validate_semantics(&walker);
            assert_eq!(found.len(), 1, "{walker}");
            assert_eq!(found[0].code, code::NAV_FLYER_ONLY);
            assert_eq!(found[0].path.as_deref(), Some(path));
        }
        let walker = json!({ "behaviour": "seek", "slow_radius": 2.0, "orbit_sense": "cw" });
        assert!(NavAgent::validate_semantics(&walker).is_empty());
    }

    #[test]
    fn a_bad_number_is_refused() {
        for (field, value) in [
            ("slow_radius", -1.0),
            ("orbit_radius", -1.0),
            ("turn_rate_deg", 0.0),
        ] {
            let found = NavAgent::validate_semantics(&json!({ "flying": true, field: value }));
            assert_eq!(found.len(), 1, "{field}");
            assert_eq!(found[0].code, code::NAV_AGENT_INVALID);
            assert_eq!(found[0].path, Some(format!("/{field}")));
        }
    }

    #[test]
    fn a_flyer_with_every_field_validates() {
        let flyer = json!({
            "flying": true,
            "behaviour": "orbit",
            "target_entity": "e1",
            "slow_radius": 6.0,
            "orbit_radius": 8.0,
            "orbit_sense": "cw",
            "turn_rate_deg": 120.0,
        });
        assert!(NavAgent::validate_semantics(&flyer).is_empty());
    }
}
