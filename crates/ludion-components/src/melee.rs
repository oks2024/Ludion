//! The [`MeleeSwing`] and [`MeleeSwingState`] components (`Plan/melee-hit-shapes.md`).

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::ids::EntityId;
use ludion_ecs::SemanticValidate;
use ludion_physics::LayerSet;
use ludion_spatial::Shape;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A melee swing in progress: the weapon `shape` the engine's `melee_step` sweeps through the
/// attacker's pose every tick, reporting each struck entity once per [`swing`](MeleeSwing::swing).
///
/// Inserting it starts a swing (even under the id of the swing it replaces), changing `swing`
/// restarts it, removing it stops it. The shape sits
/// at `offset` with orientation `rotation` in the pose frame at angle 0; the [`pose`](MeleeSwing::pose)
/// moves that frame relative to the attacker's world transform. Under a
/// [`socket`](MeleePose::Socket) pose the frame is the joint's, so `offset` and `rotation` are in
/// the joint frame.
///
/// ```yaml
/// MeleeSwing:
///   swing: 1
///   shape:
///     capsule: { half_height: 0.6, radius: 0.1 }
///   offset: [0.0, 1.0, 1.0]
///   rotation: [90.0, 0.0, 0.0]
///   pose:
///     arc: { from_deg: -90.0, to_deg: 90.0, ticks: 6 }
///   include: [enemy]
/// ```
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct MeleeSwing {
    /// The swing id; a change restarts the swing and forgets who it struck (default `0`).
    #[serde(default)]
    pub swing: u32,
    /// The weapon shape: `sphere`, `box`, `capsule` or `cylinder` only.
    pub shape: Shape,
    /// The shape's centre in the pose frame at angle 0, in metres (default `[0, 0, 0]`).
    #[serde(default)]
    pub offset: [f32; 3],
    /// The shape's orientation in that frame: Euler XYZ in degrees, as `Transform` (default
    /// `[0, 0, 0]`).
    #[serde(default)]
    pub rotation: [f32; 3],
    /// Where the pose frame is at each moment of the swing.
    pub pose: MeleePose,
    /// When non-empty, only colliders on these layers are struck (default `[]`: every layer).
    #[serde(default)]
    #[schemars(with = "Vec<String>")]
    pub include: LayerSet,
    /// Colliders on these layers are never struck (default `[]`).
    #[serde(default)]
    #[schemars(with = "Vec<String>")]
    pub ignore: LayerSet,
    /// Whether sensor colliders can be struck too (default `false`: solid colliders only).
    #[serde(default, skip_serializing_if = "is_false")]
    pub sensors: bool,
    /// Engine-written by `melee_step` once the swing has started; leave it `false` when building
    /// a swing. A swing inserted with `false` always starts fresh, even under a running id.
    #[serde(default, skip_serializing_if = "is_false")]
    pub started: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl MeleeSwing {
    /// The swing's length in ticks: after it the swing is finished and sweeps nothing.
    pub fn duration_ticks(&self) -> u32 {
        match &self.pose {
            MeleePose::Arc(arc) => arc.ticks,
            MeleePose::Socket(socket) => socket.ticks,
        }
    }
}

/// Where a [`MeleeSwing`]'s pose frame is during the swing.
///
/// **Every variant carries a doc comment** so `schemars` emits the `oneOf` a schema-driven form
/// renders as a choice.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum MeleePose {
    /// A hand-authored arc: the frame turns about `axis` through `pivot`, from `from_deg` to
    /// `to_deg`, linearly over `ticks`.
    Arc(MeleeArc),
    /// A skin joint's clip pose: the frame follows `joint` of the `skin` entity's animated
    /// skeleton, sampled in the sim at every sub-step, for `ticks`.
    Socket(MeleeSocket),
}

/// A swing frame that follows a skin joint's clip pose.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct MeleeSocket {
    /// The entity whose skin carries the joint, normally the attacker's mesh child (default:
    /// the attacker itself).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<ludion_ecs::EntityRefSchema>")]
    pub skin: Option<EntityId>,
    /// The joint's name in the skin's skeleton.
    pub joint: String,
    /// The swing's length in ticks (at least 1); the game picks the clip window it covers.
    pub ticks: u32,
}

/// A hand-authored swing arc in the attacker's local space.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct MeleeArc {
    /// The angle at the swing's start, in degrees.
    pub from_deg: f32,
    /// The angle at the swing's end, in degrees.
    pub to_deg: f32,
    /// The swing's length in ticks (at least 1); the angle is linear in swing time.
    pub ticks: u32,
    /// The turn axis in the attacker's local space; normalised at use (default `[0, 1, 0]`).
    #[serde(default = "up")]
    pub axis: [f32; 3],
    /// The point the frame turns about, in the attacker's local space (default `[0, 0, 0]`).
    #[serde(default)]
    pub pivot: [f32; 3],
}

fn up() -> [f32; 3] {
    [0.0, 1.0, 0.0]
}

/// What `melee_step` writes beside a [`MeleeSwing`]: the swing's progress and who it struck.
/// Engine-written; a game reads it.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct MeleeSwingState {
    /// The swing id this state belongs to.
    pub swing: u32,
    /// Swing time in ticks, fractional under a game time scale.
    pub elapsed: f32,
    /// The attacker's world translation at the last tick.
    pub attacker_translation: [f32; 3],
    /// The attacker's world rotation (`[x, y, z, w]`) at the last tick.
    pub attacker_rotation: [f32; 4],
    /// Every entity this swing struck, in report order.
    #[schemars(with = "ludion_ecs::EntityRefCollection<Vec<MeleeHit>>")]
    pub struck: Vec<MeleeHit>,
    /// How many entries at the end of `struck` were struck this tick.
    pub new_hits: u32,
    /// Whether an `L4394` was reported for this swing; it then sweeps nothing.
    pub faulted: bool,
    /// The sim frame this start of the swing began on; part of its diagnostic keys.
    pub started_frame: u64,
}

impl MeleeSwingState {
    /// The hits reported this tick, in sweep order.
    pub fn new_hits(&self) -> &[MeleeHit] {
        let new = (self.new_hits as usize).min(self.struck.len());
        &self.struck[self.struck.len() - new..]
    }

    /// Whether the swing has run its full `duration_ticks` (see [`MeleeSwing::duration_ticks`]).
    pub fn finished(&self, duration_ticks: u32) -> bool {
        self.elapsed >= duration_ticks as f32
    }

    /// Whether this swing already struck `entity`.
    pub fn struck_entity(&self, entity: EntityId) -> bool {
        self.struck.iter().any(|hit| hit.entity == Some(entity))
    }
}

/// One entity a swing struck.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct MeleeHit {
    /// The struck entity; `None` once it is gone from a saved and reloaded world (a snapshot
    /// restore keeps the dead id, which no longer resolves).
    #[schemars(with = "Option<ludion_ecs::EntityRefSchema>")]
    pub entity: Option<EntityId>,
    /// Where along that tick's sweep the contact happened, from 0 to 1.
    pub fraction: f32,
    /// The contact point in world space.
    pub point: [f32; 3],
    /// The contact normal in world space.
    pub normal: [f32; 3],
}

const SWEEPABLE_SHAPES: [&str; 4] = ["sphere", "box", "capsule", "cylinder"];

impl SemanticValidate for MeleeSwing {
    /// `L1762` for an unsweepable shape, a non-finite number, a zero arc axis, `ticks: 0`, an
    /// empty socket joint or an empty layer name, each at its JSON Pointer.
    fn validate_semantics(value: &Value) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        if let Some(kind) = value
            .get("shape")
            .and_then(Value::as_object)
            .and_then(|shape| shape.keys().next())
            && !SWEEPABLE_SHAPES.contains(&kind.as_str())
        {
            out.push(melee_swing_invalid(
                format!("MeleeSwing shape `{kind}` cannot be swept"),
                "/shape".to_string(),
                "use a sphere, box, capsule or cylinder",
            ));
        }
        for field in ["shape", "offset", "rotation", "pose"] {
            if let Some(child) = value.get(field) {
                non_finite_numbers(child, &format!("/{field}"), &mut out);
            }
        }
        if let Some(arc) = value.get("pose").and_then(|pose| pose.get("arc")) {
            if arc.get("ticks").and_then(Value::as_u64) == Some(0) {
                out.push(melee_swing_invalid(
                    "MeleeSwing arc `ticks` is 0".to_string(),
                    "/pose/arc/ticks".to_string(),
                    "give the arc 1 or more ticks",
                ));
            }
            if let Some(axis) = arc.get("axis").and_then(Value::as_array)
                && axis
                    .iter()
                    .all(|c| crate::as_stored_f32(c).is_some_and(|n| n == 0.0))
            {
                out.push(melee_swing_invalid(
                    "MeleeSwing arc `axis` is zero".to_string(),
                    "/pose/arc/axis".to_string(),
                    "give the axis a non-zero direction, e.g. [0, 1, 0]",
                ));
            }
        }
        if let Some(socket) = value.get("pose").and_then(|pose| pose.get("socket")) {
            if socket.get("ticks").and_then(Value::as_u64) == Some(0) {
                out.push(melee_swing_invalid(
                    "MeleeSwing socket `ticks` is 0".to_string(),
                    "/pose/socket/ticks".to_string(),
                    "give the socket swing 1 or more ticks",
                ));
            }
            if socket.get("joint").and_then(Value::as_str) == Some("") {
                out.push(melee_swing_invalid(
                    "MeleeSwing socket `joint` is empty".to_string(),
                    "/pose/socket/joint".to_string(),
                    "name a joint of the skin's skeleton, e.g. `hand_r`",
                ));
            }
        }
        for field in ["include", "ignore"] {
            let Some(names) = value.get(field).and_then(Value::as_array) else {
                continue;
            };
            for (index, name) in names.iter().enumerate() {
                if name.as_str() == Some("") {
                    out.push(melee_swing_invalid(
                        format!("MeleeSwing `{field}` entry {index} is empty"),
                        format!("/{field}/{index}"),
                        "name a layer declared under `physics.layers`, or `default`",
                    ));
                }
            }
        }
        out
    }
}

/// Pushes an `L1762` for every number under `value` that is not finite as an `f32`.
fn non_finite_numbers(value: &Value, pointer: &str, out: &mut Vec<Diagnostic>) {
    match value {
        Value::Number(_) => {
            if let Some(number) = crate::as_stored_f32(value)
                && !number.is_finite()
            {
                out.push(melee_swing_invalid(
                    format!("MeleeSwing number {number} at `{pointer}` is not finite"),
                    pointer.to_string(),
                    "give the field a finite value",
                ));
            }
        }
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                non_finite_numbers(item, &format!("{pointer}/{index}"), out);
            }
        }
        Value::Object(fields) => {
            for (key, item) in fields {
                non_finite_numbers(item, &format!("{pointer}/{key}"), out);
            }
        }
        _ => {}
    }
}

/// `L1762` — a [`MeleeSwing`] cannot be swept as authored.
fn melee_swing_invalid(message: String, pointer: String, help: &str) -> Diagnostic {
    Diagnostic::new(code::MELEE_SWING_INVALID, message)
        .with_path(pointer)
        .with_help(help.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn valid() -> Value {
        json!({
            "swing": 1,
            "shape": { "capsule": { "half_height": 0.6, "radius": 0.1 } },
            "offset": [0.0, 1.0, 1.0],
            "rotation": [90.0, 0.0, 0.0],
            "pose": { "arc": { "from_deg": -90.0, "to_deg": 90.0, "ticks": 6 } },
            "include": ["enemy"],
            "ignore": ["debris"],
        })
    }

    fn paths(value: &Value) -> Vec<String> {
        MeleeSwing::validate_semantics(value)
            .into_iter()
            .inspect(|d| assert_eq!(d.code, code::MELEE_SWING_INVALID))
            .map(|d| d.path.clone().unwrap_or_default())
            .collect()
    }

    #[test]
    fn a_valid_swing_passes_and_deserializes() {
        assert!(paths(&valid()).is_empty());
        let swing: MeleeSwing = serde_json::from_value(valid()).unwrap();
        assert_eq!(swing.duration_ticks(), 6);
        let MeleePose::Arc(arc) = &swing.pose else {
            panic!("an arc pose");
        };
        assert_eq!(arc.axis, [0.0, 1.0, 0.0]);
        assert_eq!(arc.pivot, [0.0, 0.0, 0.0]);
    }

    #[test]
    fn sensors_and_started_default_to_false_and_serialize_only_when_true() {
        let scene = "format: 1\nentities:\n  - components:\n      MeleeSwing:\n        shape:\n          \
                     sphere:\n            radius: 0.2\n        pose:\n          arc:\n            \
                     from_deg: 0.0\n            to_deg: 90.0\n            ticks: 2\n";
        let parsed = ludion_scene::parse(scene).expect("the scene parses");
        let (_, value) = &parsed.entities[0].components[0];
        let mut swing: MeleeSwing = serde_json::from_value(value.clone()).unwrap();
        assert!(!swing.sensors);
        assert!(!swing.started);
        let value = serde_json::to_value(&swing).unwrap();
        assert!(value.get("sensors").is_none() && value.get("started").is_none());
        swing.sensors = true;
        swing.started = true;
        let value = serde_json::to_value(&swing).unwrap();
        assert_eq!(value["sensors"], json!(true));
        assert_eq!(value["started"], json!(true));
    }

    #[test]
    fn every_sweepable_shape_passes() {
        for shape in [
            json!({ "sphere": { "radius": 0.2 } }),
            json!({ "box": { "half_extents": [0.1, 0.2, 0.3] } }),
            json!({ "capsule": { "half_height": 0.5, "radius": 0.1 } }),
            json!({ "cylinder": { "half_height": 0.5, "radius": 0.1 } }),
        ] {
            let mut value = valid();
            value["shape"] = shape;
            assert!(paths(&value).is_empty());
        }
    }

    #[test]
    fn an_unsweepable_shape_is_rejected() {
        let mut value = valid();
        value["shape"] = json!({ "mesh": { "path": "a.mesh.yaml" } });
        assert_eq!(paths(&value), ["/shape"]);
    }

    #[test]
    fn a_non_finite_number_is_rejected_at_its_pointer() {
        let mut value = valid();
        value["offset"][1] = json!(1e39);
        value["pose"]["arc"]["to_deg"] = json!(-1e39);
        value["shape"]["capsule"]["radius"] = json!(1e40);
        let mut found = paths(&value);
        found.sort();
        assert_eq!(
            found,
            ["/offset/1", "/pose/arc/to_deg", "/shape/capsule/radius"]
        );
    }

    #[test]
    fn zero_ticks_and_a_zero_axis_are_rejected() {
        let mut value = valid();
        value["pose"]["arc"]["ticks"] = json!(0);
        value["pose"]["arc"]["axis"] = json!([0.0, 0.0, 0.0]);
        let mut found = paths(&value);
        found.sort();
        assert_eq!(found, ["/pose/arc/axis", "/pose/arc/ticks"]);
    }

    fn socket() -> Value {
        let mut value = valid();
        value["pose"] = json!({ "socket": { "joint": "lower_arm_l", "ticks": 4 } });
        value
    }

    #[test]
    fn a_valid_socket_passes_and_omits_a_default_skin() {
        assert!(paths(&socket()).is_empty());
        let swing: MeleeSwing = serde_json::from_value(socket()).unwrap();
        assert_eq!(swing.duration_ticks(), 4);
        let MeleePose::Socket(socket) = &swing.pose else {
            panic!("a socket pose");
        };
        assert_eq!(socket.skin, None);
        assert_eq!(socket.joint, "lower_arm_l");
        let value = serde_json::to_value(&swing).unwrap();
        assert!(value["pose"]["socket"].get("skin").is_none());
        let back: MeleeSwing = serde_json::from_value(value).unwrap();
        assert_eq!(back, swing);
    }

    #[test]
    fn zero_socket_ticks_and_an_empty_joint_are_rejected() {
        let mut value = socket();
        value["pose"]["socket"]["ticks"] = json!(0);
        value["pose"]["socket"]["joint"] = json!("");
        let mut found = paths(&value);
        found.sort();
        assert_eq!(found, ["/pose/socket/joint", "/pose/socket/ticks"]);
    }

    #[test]
    fn an_empty_layer_name_is_rejected() {
        let mut value = valid();
        value["include"] = json!(["enemy", ""]);
        value["ignore"] = json!([""]);
        assert_eq!(paths(&value), ["/include/1", "/ignore/0"]);
    }

    #[test]
    fn new_hits_are_the_tail_of_struck() {
        let hit = |index| MeleeHit {
            entity: Some(EntityId::new(index, 0)),
            ..MeleeHit::default()
        };
        let state = MeleeSwingState {
            struck: vec![hit(1), hit(2), hit(3)],
            new_hits: 2,
            elapsed: 3.0,
            ..MeleeSwingState::default()
        };
        assert_eq!(state.new_hits(), &state.struck[1..]);
        assert!(state.struck_entity(EntityId::new(1, 0)));
        assert!(!state.struck_entity(EntityId::new(4, 0)));
        assert!(state.finished(3));
        assert!(!state.finished(4));
    }
}
