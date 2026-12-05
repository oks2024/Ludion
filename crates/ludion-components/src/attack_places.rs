//! The [`AttackPlaces`] and [`Attacker`] components, and their opt-in
//! [`register_attack_places_components`].

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::ids::EntityId;
use ludion_ecs::{EntityRefSchema, Registry, SemanticValidate};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The places around a target that attackers queue on, and how many attack at once. Every field
/// is optional; the defaults are shown:
///
/// ```yaml
/// AttackPlaces:
///   limit: 1                          # attackers at once; 0 = all wait
///   ring: { radius: 1.5, count: 8 }   # places on a horizontal circle around the target
/// ```
///
/// A `limit` above `ring.count` is legal (a game rewrites `limit` at runtime): the effective limit
/// is the smaller of the two.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AttackPlaces {
    /// How many holders attack at once (default `1`); the rest wait on their place.
    #[serde(default = "default_limit", skip_serializing_if = "is_default_limit")]
    pub limit: u32,
    /// The ring of places.
    #[serde(default, skip_serializing_if = "is_default_ring")]
    pub ring: AttackRing,
}

/// A ring of `count` places, `radius` metres around the target in its XZ plane; place `i` sits at
/// angle `TAU * i / count` from +X toward +Z.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AttackRing {
    /// Metres from the target (default `1.5`, above 0 and at most [`MAX_RING_RADIUS_M`]).
    #[serde(default = "default_radius", skip_serializing_if = "is_default_radius")]
    pub radius: f32,
    /// Places on the ring (default `8`, from 1 to [`MAX_RING_COUNT`]).
    #[serde(default = "default_count", skip_serializing_if = "is_default_count")]
    pub count: u32,
}

/// Where an [`Attacker`] stands with its target, written only by `attack_places_step`.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AttackState {
    /// No target, or a target without places.
    #[default]
    Idle,
    /// Holds a place and may attack.
    Attacking,
    /// Holds a place and waits for an attack slot.
    Waiting,
    /// No free place on the ring.
    Refused,
}

/// An attacker's intent and its resolved place. Author `target` only; the other fields are runtime
/// state written by `attack_places_step`, each omitted when default. Set `target` to claim, clear
/// it (or remove the component) to release, write another id to switch.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Attacker {
    /// The entity to attack; `None` is no intent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<EntityRefSchema>")]
    pub target: Option<EntityId>,
    /// The resolved state.
    #[serde(default, skip_serializing_if = "is_idle")]
    pub state: AttackState,
    /// The ring index held, while attacking or waiting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<u32>,
    /// The held place's world point, while attacking or waiting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub point: Option<[f32; 3]>,
    /// The target this state belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<EntityRefSchema>")]
    pub holding: Option<EntityId>,
    /// The game tick the wait started (waiting, refused) or the attack was admitted (attacking).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub since: u64,
}

/// The largest ring `radius` accepted.
pub const MAX_RING_RADIUS_M: f32 = 1e6;
/// The most places a ring may hold.
pub const MAX_RING_COUNT: u32 = 256;

const DEFAULT_LIMIT: u32 = 1;
const DEFAULT_RADIUS: f32 = 1.5;
const DEFAULT_COUNT: u32 = 8;

fn default_limit() -> u32 {
    DEFAULT_LIMIT
}
fn default_radius() -> f32 {
    DEFAULT_RADIUS
}
fn default_count() -> u32 {
    DEFAULT_COUNT
}
fn is_default_limit(v: &u32) -> bool {
    *v == DEFAULT_LIMIT
}
fn is_default_radius(v: &f32) -> bool {
    v.to_bits() == DEFAULT_RADIUS.to_bits()
}
fn is_default_count(v: &u32) -> bool {
    *v == DEFAULT_COUNT
}
fn is_default_ring(v: &AttackRing) -> bool {
    is_default_radius(&v.radius) && is_default_count(&v.count)
}
fn is_idle(v: &AttackState) -> bool {
    *v == AttackState::Idle
}
fn is_zero(v: &u64) -> bool {
    *v == 0
}

impl Default for AttackRing {
    fn default() -> Self {
        Self {
            radius: DEFAULT_RADIUS,
            count: DEFAULT_COUNT,
        }
    }
}

impl Default for AttackPlaces {
    fn default() -> Self {
        Self {
            limit: DEFAULT_LIMIT,
            ring: AttackRing::default(),
        }
    }
}

impl SemanticValidate for AttackPlaces {
    /// `L4129` at `/ring/radius` for a radius that is not finite, above 0 and at most
    /// [`MAX_RING_RADIUS_M`], and at `/ring/count` for a count outside 1..=[`MAX_RING_COUNT`].
    fn validate_semantics(value: &Value) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        let Some(ring) = value.get("ring") else {
            return out;
        };
        let max = f64::from(MAX_RING_RADIUS_M);
        if let Some(r) = ring.get("radius").and_then(crate::as_stored_f32)
            && !(r.is_finite() && r > 0.0 && r <= max)
        {
            out.push(invalid(
                "/ring/radius",
                r,
                &format!("a finite value above 0 and at most {max}"),
            ));
        }
        if let Some(n) = ring.get("count").and_then(Value::as_u64)
            && !(1..=u64::from(MAX_RING_COUNT)).contains(&n)
        {
            out.push(invalid(
                "/ring/count",
                n,
                &format!("a value from 1 to {MAX_RING_COUNT}"),
            ));
        }
        out
    }
}

impl SemanticValidate for Attacker {
    fn validate_semantics(_value: &Value) -> Vec<Diagnostic> {
        Vec::new()
    }
}

/// `L4129` — an `AttackPlaces` ring field is out of range.
fn invalid(path: &str, value: impl std::fmt::Display, want: &str) -> Diagnostic {
    let field = path.trim_start_matches('/').replace('/', ".");
    Diagnostic::new(
        code::ATTACK_PLACES_INVALID,
        format!("AttackPlaces `{field}` is {value}, out of range"),
    )
    .with_path(path.to_string())
    .with_help(format!(
        "give `{field}` {want}, or omit it to take its default"
    ))
}

/// Registers [`AttackPlaces`] and [`Attacker`], in that order, both sim-only.
///
/// Opt-in: never part of [`builtin_registry`](crate::builtin_registry), so a game that does not
/// call it keeps its registration order and world hash.
pub fn register_attack_places_components(registry: &mut Registry) -> Result<(), Diagnostic> {
    registry.register_validated::<AttackPlaces>("AttackPlaces")?;
    registry.register_validated::<Attacker>("Attacker")?;
    for name in ["AttackPlaces", "Attacker"] {
        registry.mark_sim_only(name)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn paths(value: &Value) -> Vec<String> {
        let mut found: Vec<String> = AttackPlaces::validate_semantics(value)
            .into_iter()
            .inspect(|d| assert_eq!(d.code, code::ATTACK_PLACES_INVALID))
            .map(|d| d.path.clone().unwrap_or_default())
            .collect();
        found.sort();
        found
    }

    #[test]
    fn the_defaults_are_valid_and_serialize_empty() {
        let places: AttackPlaces = serde_json::from_value(json!({})).unwrap();
        assert_eq!(places, AttackPlaces::default());
        assert_eq!(places.limit, 1);
        assert_eq!(places.ring.radius, 1.5);
        assert_eq!(places.ring.count, 8);
        let value = serde_json::to_value(&places).unwrap();
        assert_eq!(value, json!({}));
        assert!(paths(&value).is_empty());

        let attacker: Attacker = serde_json::from_value(json!({})).unwrap();
        assert_eq!(attacker, Attacker::default());
        assert_eq!(attacker.state, AttackState::Idle);
        assert_eq!(serde_json::to_value(&attacker).unwrap(), json!({}));
    }

    #[test]
    fn only_non_defaults_serialize() {
        let places = AttackPlaces {
            limit: 4,
            ring: AttackRing {
                radius: 1.6,
                ..AttackRing::default()
            },
        };
        assert_eq!(
            serde_json::to_value(&places).unwrap(),
            json!({ "limit": 4, "ring": { "radius": 1.6f32 } })
        );
        let attacker = Attacker {
            state: AttackState::Waiting,
            place: Some(3),
            since: 120,
            ..Attacker::default()
        };
        assert_eq!(
            serde_json::to_value(&attacker).unwrap(),
            json!({ "state": "waiting", "place": 3, "since": 120 })
        );
    }

    #[test]
    fn unknown_fields_are_refused() {
        assert!(serde_json::from_value::<AttackPlaces>(json!({ "limt": 2 })).is_err());
        assert!(serde_json::from_value::<AttackPlaces>(json!({ "ring": { "r": 2 } })).is_err());
        assert!(serde_json::from_value::<Attacker>(json!({ "targt": null })).is_err());
    }

    #[test]
    fn each_invalid_ring_field_reports_l4129_at_its_pointer() {
        for (field, bad, path) in [
            ("radius", json!(0.0), "/ring/radius"),
            ("radius", json!(-1.0), "/ring/radius"),
            ("radius", json!(2e6), "/ring/radius"),
            ("radius", json!(1e300), "/ring/radius"),
            ("count", json!(0), "/ring/count"),
            ("count", json!(257), "/ring/count"),
        ] {
            let mut ring = json!({});
            ring[field] = bad.clone();
            assert_eq!(
                paths(&json!({ "ring": ring })),
                vec![path.to_string()],
                "{field}: {bad}"
            );
        }
    }

    #[test]
    fn ring_bounds_and_a_limit_above_count_are_valid() {
        assert!(paths(&json!({ "ring": { "radius": 1e6, "count": 256 } })).is_empty());
        assert!(paths(&json!({ "ring": { "count": 1 } })).is_empty());
        assert!(paths(&json!({ "limit": 20, "ring": { "count": 4 } })).is_empty());
        assert!(paths(&json!({ "limit": 0 })).is_empty());
    }

    #[test]
    fn registration_is_opt_in_and_sim_only() {
        let mut registry = Registry::new();
        register_attack_places_components(&mut registry).unwrap();
        assert!(registry.get("AttackPlaces").is_some());
        assert!(registry.get("Attacker").is_some());
        assert!(crate::builtin_registry().get("AttackPlaces").is_none());
        assert!(crate::builtin_registry().get("Attacker").is_none());
    }
}
