//! The [`Formation`], [`FormationSlot`] and [`FormationState`] components
//! (`Plan/formations-and-group-movement.md`), and their opt-in [`register_formation_components`].

use ludion_core::codes::code;
use ludion_core::diagnostics::{Diagnostic, DiagnosticCode};
use ludion_core::ids::EntityId;
use ludion_ecs::{Registry, SemanticValidate};
use ludion_slots::MAX_SLOTS;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A unit's formation, on its `Group` entity: the slot layout its `GroupMember`s stand in, how far
/// apart, which way it faces, how it turns and how it closes gaps.
///
/// ```yaml
/// Formation:
///   layout: { block: { files: 25 } }      # or { wedge: {} }, or { custom: { offsets: [[0, 0], [1.2, -1.4]] } }
///   spacing: [1.2, 1.4]                   # lateral, depth (metres)
///   facing_deg: 90
///   turn: { mode: in_place, rate_deg_s: 45, about_face_deg: 135 }   # or wheel
///   fill: { hold_s: 4.0, paused: false }
/// ```
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Formation {
    /// Where the slots sit in the unit frame.
    pub layout: FormationLayout,
    /// Slot spacing in metres: lateral, depth (default `[1.2, 1.4]`).
    #[serde(default = "default_spacing")]
    pub spacing: [f32; 2],
    /// The unit's facing in degrees about +y (default `0`).
    #[serde(default)]
    pub facing_deg: f32,
    /// How the unit turns (default: in place, 45°/s, about-face above 135°).
    #[serde(default)]
    pub turn: FormationTurn,
    /// How gaps hold and fill (default: held 4 s, not paused).
    #[serde(default)]
    pub fill: FormationFill,
}

impl Formation {
    /// A formation of `layout`, every other field at its documented default: equal to
    /// deserializing `{ layout }` alone. Override with field assignment or struct update.
    ///
    /// ```
    /// use ludion_components::{Formation, FormationBlock, FormationLayout};
    ///
    /// let layout = FormationLayout::Block(FormationBlock { files: 5 });
    /// let formation = Formation { facing_deg: 90.0, ..Formation::new(layout) };
    /// assert_eq!(formation.spacing, [1.2, 1.4]);
    /// ```
    pub fn new(layout: FormationLayout) -> Self {
        Self {
            layout,
            spacing: default_spacing(),
            facing_deg: 0.0,
            turn: FormationTurn::default(),
            fill: FormationFill::default(),
        }
    }
}

fn default_spacing() -> [f32; 2] {
    [1.2, 1.4]
}

/// A [`Formation`]'s slot layout.
///
/// **Every variant carries a doc comment** so `schemars` emits the `oneOf` a schema-driven form
/// renders as a choice.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum FormationLayout {
    /// Ranks of `files` slots each; a partial rear rank is centred.
    Block(FormationBlock),
    /// Rank `r` holds `2r + 1` slots, the point at the front.
    Wedge(FormationWedge),
    /// Hand-placed slot offsets in the unit frame.
    Custom(FormationCustom),
}

impl FormationLayout {
    /// The `ludion-slots` layout this describes.
    pub fn to_slots(&self) -> ludion_slots::Layout {
        match self {
            FormationLayout::Block(block) => ludion_slots::Layout::Block { files: block.files },
            FormationLayout::Wedge(_) => ludion_slots::Layout::Wedge,
            FormationLayout::Custom(custom) => ludion_slots::Layout::Custom(custom.offsets.clone()),
        }
    }
}

/// A block layout.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FormationBlock {
    /// Slots per rank (at least 1).
    pub files: u32,
}

/// A wedge layout; it has no parameters.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FormationWedge {}

/// A custom layout.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FormationCustom {
    /// Slot offsets `[x, z]` in metres in the unit frame (x right, z forward); 1 to 256 of them.
    pub offsets: Vec<[f32; 2]>,
}

/// How a [`Formation`] turns.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct FormationTurn {
    /// Where the slot frame pivots (default `in_place`).
    pub mode: TurnMode,
    /// The slot frame's turn rate in degrees per second (default `45`).
    pub rate_deg_s: f32,
    /// A facing change above this many degrees reassigns slots instead of turning (default `135`).
    pub about_face_deg: f32,
}

impl Default for FormationTurn {
    fn default() -> Self {
        Self {
            mode: TurnMode::InPlace,
            rate_deg_s: 45.0,
            about_face_deg: 135.0,
        }
    }
}

/// Where a turning [`Formation`]'s slot frame pivots.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum TurnMode {
    /// About the slots' centroid.
    #[default]
    InPlace,
    /// About the inside flank, which stands still.
    Wheel,
}

/// How a [`Formation`]'s gaps hold and fill.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct FormationFill {
    /// Seconds a gap stays open before the rank behind steps up (default `4.0`).
    pub hold_s: f32,
    /// While `true`, every gap stays open (default `false`).
    pub paused: bool,
}

impl Default for FormationFill {
    fn default() -> Self {
        Self {
            hold_s: 4.0,
            paused: false,
        }
    }
}

/// A member's slot in its unit's [`Formation`]. Engine-written; a game reads it.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct FormationSlot {
    /// The slot index; `None` when unassigned (past the slot count).
    pub slot: Option<u32>,
    /// The slot's world point this tick; the member's own position when `Unassigned`.
    pub at: [f32; 3],
    /// Where the member stands relative to its slot.
    pub status: SlotStatus,
    /// Waypoints of a rejoin route to the slot; empty when none.
    pub rejoin: Vec<[f32; 3]>,
    /// The next waypoint in `rejoin`.
    pub rejoin_index: u32,
    /// The slot point the current rejoin route (or strand) was planned for; `None` when neither.
    pub rejoin_goal: Option<[f32; 3]>,
    /// A kept rejoin's progress window; `None` when not rejoining.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stall: Option<RejoinStall>,
}

/// Where a rejoining member stood when its progress window began, and the gameplay frame then.
/// Engine-written: a rejoin with no half-cell progress for two seconds is planned again.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Default)]
#[serde(default)]
pub struct RejoinStall {
    /// The member's position when the window began.
    pub at: [f32; 3],
    /// The gameplay frame the window began.
    pub since: u64,
}

/// Where a member stands relative to its [`FormationSlot`].
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum SlotStatus {
    /// Steering to its slot's world point.
    #[default]
    InSlot,
    /// Stepping up into a gap ahead.
    Closing,
    /// Following the unit's trail.
    Trail,
    /// Walking a rejoin route back to its slot.
    Rejoining,
    /// Its slot is unreachable; it stands.
    Stranded,
    /// No slot: the layout is full or cannot be built. It stands where it is and keeps avoidance;
    /// it does not seek.
    Unassigned,
}

/// A unit's slot frame and slot records. Engine-written; a game reads it.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct FormationState {
    /// The layout the last solve used; `None` before first sight.
    pub layout: Option<FormationLayout>,
    /// The spacing the last solve used.
    pub spacing: [f32; 2],
    /// A narrowing override in files: the unit lays out as a block of this many files; `None` uses
    /// its own layout.
    pub width: Option<u32>,
    /// The slot frame's current facing in degrees.
    pub heading_deg: f32,
    /// The slot frame's front-centre in world space.
    pub origin: [f32; 3],
    /// The unit entity's world translation at the last step; the frame follows the anchor's motion
    /// by this delta.
    pub anchor: [f32; 3],
    /// One record per slot, in slot order.
    #[schemars(with = "ludion_ecs::EntityRefCollection<Vec<FormationSlotRecord>>")]
    pub slots: Vec<FormationSlotRecord>,
}

/// One slot of a [`FormationState`]: held by a member, a held gap, or vacant (neither set).
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct FormationSlotRecord {
    /// The slot's offset `[x, z]` in the unit frame.
    pub offset: [f32; 2],
    /// The member holding the slot.
    #[schemars(with = "Option<ludion_ecs::EntityRefSchema>")]
    pub member: Option<EntityId>,
    /// The gameplay tick a held gap opened.
    pub gap_opened: Option<u64>,
}

impl SemanticValidate for Formation {
    /// `L1770` for a block with 0 files, an empty or over-`MAX_SLOTS` custom list, a non-finite
    /// number, a non-positive spacing or turn angle, or a negative `hold_s`, each at its JSON Pointer.
    fn validate_semantics(value: &Value) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for field in ["layout", "spacing", "facing_deg", "turn", "fill"] {
            if let Some(child) = value.get(field) {
                non_finite_numbers(
                    child,
                    &format!("/{field}"),
                    code::FORMATION_INVALID,
                    "Formation",
                    &mut out,
                );
            }
        }
        let layout = value.get("layout");
        if layout
            .and_then(|layout| layout.get("block"))
            .and_then(|block| block.get("files"))
            .and_then(Value::as_u64)
            == Some(0)
        {
            out.push(invalid(
                code::FORMATION_INVALID,
                "Formation block `files` is 0".to_string(),
                "/layout/block/files".to_string(),
                "give the block 1 or more files",
            ));
        }
        if let Some(offsets) = layout
            .and_then(|layout| layout.get("custom"))
            .and_then(|custom| custom.get("offsets"))
            .and_then(Value::as_array)
        {
            if offsets.is_empty() {
                out.push(invalid(
                    code::FORMATION_INVALID,
                    "Formation custom `offsets` is empty".to_string(),
                    "/layout/custom/offsets".to_string(),
                    "list at least one slot offset, e.g. [[0, 0]]",
                ));
            } else if offsets.len() > MAX_SLOTS {
                out.push(invalid(
                    code::FORMATION_INVALID,
                    format!(
                        "Formation custom `offsets` has {} slots, above the {MAX_SLOTS} ceiling",
                        offsets.len()
                    ),
                    "/layout/custom/offsets".to_string(),
                    "a formation holds at most 256 slots (MAX_SLOTS): split the unit",
                ));
            }
        }
        if let Some(spacing) = value.get("spacing").and_then(Value::as_array) {
            for (index, component) in spacing.iter().enumerate() {
                not_positive(component, &format!("/spacing/{index}"), &mut out);
            }
        }
        if let Some(turn) = value.get("turn") {
            for field in ["rate_deg_s", "about_face_deg"] {
                if let Some(number) = turn.get(field) {
                    not_positive(number, &format!("/turn/{field}"), &mut out);
                }
            }
        }
        if let Some(hold) = value
            .get("fill")
            .and_then(|fill| fill.get("hold_s"))
            .and_then(crate::as_stored_f32)
            && hold.is_finite()
            && hold < 0.0
        {
            out.push(invalid(
                code::FORMATION_INVALID,
                format!("Formation `fill.hold_s` is {hold}, below 0"),
                "/fill/hold_s".to_string(),
                "hold gaps for 0 or more seconds",
            ));
        }
        out
    }
}

/// Pushes an `L1770` when a finite `number` at `pointer` is not above 0.
fn not_positive(number: &Value, pointer: &str, out: &mut Vec<Diagnostic>) {
    if let Some(n) = crate::as_stored_f32(number)
        && n.is_finite()
        && n <= 0.0
    {
        out.push(invalid(
            code::FORMATION_INVALID,
            format!("Formation `{pointer}` is {n}, not above 0"),
            pointer.to_string(),
            "give the field a positive value",
        ));
    }
}

impl SemanticValidate for FormationSlot {
    /// `L1772` for a non-finite number, a `slot` at or above `MAX_SLOTS`, or a `rejoin_index` past
    /// the end of `rejoin`, each at its JSON Pointer.
    fn validate_semantics(value: &Value) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for field in ["at", "rejoin", "rejoin_goal"] {
            if let Some(child) = value.get(field) {
                non_finite_numbers(
                    child,
                    &format!("/{field}"),
                    code::FORMATION_STATE_INVALID,
                    "FormationSlot",
                    &mut out,
                );
            }
        }
        if let Some(slot) = value.get("slot").and_then(Value::as_u64)
            && slot >= MAX_SLOTS as u64
        {
            out.push(invalid(
                code::FORMATION_STATE_INVALID,
                format!("FormationSlot `slot` {slot} is not below {MAX_SLOTS}"),
                "/slot".to_string(),
                "remove the component and let the engine assign the slot",
            ));
        }
        let rejoin_len = value
            .get("rejoin")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        if let Some(index) = value.get("rejoin_index").and_then(Value::as_u64)
            && index > rejoin_len as u64
        {
            out.push(invalid(
                code::FORMATION_STATE_INVALID,
                format!(
                    "FormationSlot `rejoin_index` {index} is past the {rejoin_len} rejoin waypoints"
                ),
                "/rejoin_index".to_string(),
                "set it to at most the length of `rejoin`",
            ));
        }
        out
    }
}

impl SemanticValidate for FormationState {
    /// `L1772` for a non-finite number, more than `MAX_SLOTS` slot records, `width: 0`, a record
    /// with both `member` and `gap_opened`, or a non-positive spacing beside a `layout`, each at its
    /// JSON Pointer.
    fn validate_semantics(value: &Value) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        non_finite_numbers(
            value,
            "",
            code::FORMATION_STATE_INVALID,
            "FormationState",
            &mut out,
        );
        let slots = value.get("slots").and_then(Value::as_array);
        if let Some(slots) = slots
            && slots.len() > MAX_SLOTS
        {
            out.push(invalid(
                code::FORMATION_STATE_INVALID,
                format!(
                    "FormationState holds {} slots, above the {MAX_SLOTS} ceiling",
                    slots.len()
                ),
                "/slots".to_string(),
                "remove the component and let the engine write it",
            ));
        }
        if value.get("width").and_then(Value::as_u64) == Some(0) {
            out.push(invalid(
                code::FORMATION_STATE_INVALID,
                "FormationState `width` is 0".to_string(),
                "/width".to_string(),
                "set a width of 1 or more files, or remove it",
            ));
        }
        for (index, record) in slots.into_iter().flatten().enumerate() {
            let set = |field| record.get(field).is_some_and(|v| !v.is_null());
            if set("member") && set("gap_opened") {
                out.push(invalid(
                    code::FORMATION_STATE_INVALID,
                    format!("FormationState slot {index} has both a `member` and a `gap_opened`"),
                    format!("/slots/{index}"),
                    "a slot is held by a member or is a gap, never both: clear one",
                ));
            }
        }
        if value.get("layout").is_some_and(|layout| !layout.is_null())
            && let Some(spacing) = value.get("spacing").and_then(Value::as_array)
        {
            for (index, component) in spacing.iter().enumerate() {
                if let Some(n) = crate::as_stored_f32(component)
                    && n.is_finite()
                    && n <= 0.0
                {
                    out.push(invalid(
                        code::FORMATION_STATE_INVALID,
                        format!("FormationState `spacing` component {index} is {n}, not above 0"),
                        format!("/spacing/{index}"),
                        "give the spacing positive values, or remove the component",
                    ));
                }
            }
        }
        out
    }
}

/// Pushes a `code` diagnostic for every number under `value` that is not finite as an `f32`.
fn non_finite_numbers(
    value: &Value,
    pointer: &str,
    code: DiagnosticCode,
    owner: &str,
    out: &mut Vec<Diagnostic>,
) {
    match value {
        Value::Number(_) => {
            if let Some(number) = crate::as_stored_f32(value)
                && !number.is_finite()
            {
                out.push(invalid(
                    code,
                    format!("{owner} number {number} at `{pointer}` is not finite"),
                    pointer.to_string(),
                    "give the field a finite value",
                ));
            }
        }
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                non_finite_numbers(item, &format!("{pointer}/{index}"), code, owner, out);
            }
        }
        Value::Object(fields) => {
            for (key, item) in fields {
                non_finite_numbers(item, &format!("{pointer}/{key}"), code, owner, out);
            }
        }
        _ => {}
    }
}

/// `L1770` or `L1772` — a formation component is unusable as authored.
fn invalid(code: DiagnosticCode, message: String, pointer: String, help: &str) -> Diagnostic {
    Diagnostic::new(code, message)
        .with_path(pointer)
        .with_help(help.to_string())
}

/// Registers [`Formation`], [`FormationSlot`], [`FormationState`], [`NavGroup`] and
/// [`NavGroupRoute`], in that order, all sim-only.
///
/// [`NavGroup`]: crate::NavGroup
/// [`NavGroupRoute`]: crate::NavGroupRoute
///
/// Opt-in: never part of [`builtin_registry`](crate::builtin_registry), so a game that does not
/// call it keeps its registration order and world hash. Games call it through
/// `ludion::formations::register`, which registers `Group` first.
pub fn register_formation_components(registry: &mut Registry) -> Result<(), Diagnostic> {
    registry.register_validated::<Formation>("Formation")?;
    registry.register_validated::<FormationSlot>("FormationSlot")?;
    registry.register_validated::<FormationState>("FormationState")?;
    registry.register_validated::<crate::NavGroup>("NavGroup")?;
    registry.register_validated::<crate::NavGroupRoute>("NavGroupRoute")?;
    for name in [
        "Formation",
        "FormationSlot",
        "FormationState",
        "NavGroup",
        "NavGroupRoute",
    ] {
        registry.mark_sim_only(name)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn new_equals_deserializing_the_layout_alone() {
        let parsed: Formation =
            serde_json::from_value(json!({ "layout": { "block": { "files": 5 } } })).unwrap();
        let layout = FormationLayout::Block(FormationBlock { files: 5 });
        assert_eq!(Formation::new(layout), parsed);
    }

    fn valid() -> Value {
        json!({
            "layout": { "block": { "files": 25 } },
            "spacing": [1.2, 1.4],
            "facing_deg": 90.0,
            "turn": { "mode": "in_place", "rate_deg_s": 45.0, "about_face_deg": 135.0 },
            "fill": { "hold_s": 4.0, "paused": false },
        })
    }

    fn paths_of<T: SemanticValidate>(value: &Value, expected: DiagnosticCode) -> Vec<String> {
        let mut found: Vec<String> = T::validate_semantics(value)
            .into_iter()
            .inspect(|d| assert_eq!(d.code, expected))
            .map(|d| d.path.clone().unwrap_or_default())
            .collect();
        found.sort();
        found
    }

    fn paths(value: &Value) -> Vec<String> {
        paths_of::<Formation>(value, code::FORMATION_INVALID)
    }

    fn slot_paths(value: &Value) -> Vec<String> {
        paths_of::<FormationSlot>(value, code::FORMATION_STATE_INVALID)
    }

    fn state_paths(value: &Value) -> Vec<String> {
        paths_of::<FormationState>(value, code::FORMATION_STATE_INVALID)
    }

    #[test]
    fn the_minimal_formation_takes_every_default() {
        let formation: Formation =
            serde_json::from_value(json!({ "layout": { "wedge": {} } })).unwrap();
        assert_eq!(formation.layout, FormationLayout::Wedge(FormationWedge {}));
        assert_eq!(formation.spacing, [1.2, 1.4]);
        assert_eq!(formation.facing_deg, 0.0);
        assert_eq!(formation.turn, FormationTurn::default());
        assert_eq!(formation.turn.mode, TurnMode::InPlace);
        assert_eq!(formation.turn.rate_deg_s, 45.0);
        assert_eq!(formation.turn.about_face_deg, 135.0);
        assert_eq!(formation.fill.hold_s, 4.0);
        assert!(!formation.fill.paused);
    }

    #[test]
    fn a_formation_parses_from_scene_yaml() {
        let scene = "format: 1\nentities:\n  - components:\n      Formation:\n        layout:\n          \
                     wedge: {}\n        turn:\n          mode: wheel\n";
        let parsed = ludion_scene::parse(scene).expect("the scene parses");
        let (_, value) = &parsed.entities[0].components[0];
        assert!(paths(value).is_empty());
        let formation: Formation = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(formation.layout, FormationLayout::Wedge(FormationWedge {}));
        assert_eq!(formation.turn.mode, TurnMode::Wheel);
        assert_eq!(formation.turn.rate_deg_s, 45.0);
    }

    #[test]
    fn each_layout_round_trips_and_maps_to_slots() {
        for (layout, slots) in [
            (
                json!({ "block": { "files": 25 } }),
                ludion_slots::Layout::Block { files: 25 },
            ),
            (json!({ "wedge": {} }), ludion_slots::Layout::Wedge),
            (
                json!({ "custom": { "offsets": [[0.0, 0.0], [1.2, -1.4]] } }),
                ludion_slots::Layout::Custom(vec![[0.0, 0.0], [1.2, -1.4]]),
            ),
        ] {
            let mut value = valid();
            value["layout"] = layout.clone();
            assert!(paths(&value).is_empty());
            let formation: Formation = serde_json::from_value(value).unwrap();
            assert_eq!(formation.layout.to_slots(), slots);
            let back = serde_json::to_value(&formation).unwrap();
            assert_eq!(
                back["layout"]
                    .as_object()
                    .unwrap()
                    .keys()
                    .collect::<Vec<_>>(),
                layout.as_object().unwrap().keys().collect::<Vec<_>>()
            );
            assert_eq!(
                serde_json::from_value::<Formation>(back).unwrap(),
                formation
            );
        }
    }

    #[test]
    fn a_valid_formation_passes() {
        assert!(paths(&valid()).is_empty());
    }

    #[test]
    fn zero_files_is_rejected() {
        let mut value = valid();
        value["layout"]["block"]["files"] = json!(0);
        assert_eq!(paths(&value), ["/layout/block/files"]);
    }

    #[test]
    fn an_empty_or_oversized_custom_list_is_rejected() {
        let mut value = valid();
        value["layout"] = json!({ "custom": { "offsets": [] } });
        assert_eq!(paths(&value), ["/layout/custom/offsets"]);
        let too_many: Vec<[f32; 2]> = (0..=MAX_SLOTS).map(|i| [i as f32, 0.0]).collect();
        value["layout"] = json!({ "custom": { "offsets": too_many } });
        assert_eq!(paths(&value), ["/layout/custom/offsets"]);
        let at_cap: Vec<[f32; 2]> = (0..MAX_SLOTS).map(|i| [i as f32, 0.0]).collect();
        value["layout"] = json!({ "custom": { "offsets": at_cap } });
        assert!(paths(&value).is_empty());
    }

    #[test]
    fn a_non_finite_number_is_rejected_at_its_pointer_once() {
        let mut value = valid();
        value["layout"] = json!({ "custom": { "offsets": [[0.0, 1e39]] } });
        value["spacing"][0] = json!(-1e39);
        value["facing_deg"] = json!(1e40);
        value["turn"]["rate_deg_s"] = json!(-1e39);
        value["fill"]["hold_s"] = json!(-1e39);
        assert_eq!(
            paths(&value),
            [
                "/facing_deg",
                "/fill/hold_s",
                "/layout/custom/offsets/0/1",
                "/spacing/0",
                "/turn/rate_deg_s",
            ]
        );
    }

    #[test]
    fn non_positive_spacing_and_turn_angles_and_a_negative_hold_are_rejected() {
        let mut value = valid();
        value["spacing"] = json!([0.0, -1.0]);
        value["turn"]["rate_deg_s"] = json!(0.0);
        value["turn"]["about_face_deg"] = json!(-10.0);
        value["fill"]["hold_s"] = json!(-0.5);
        assert_eq!(
            paths(&value),
            [
                "/fill/hold_s",
                "/spacing/0",
                "/spacing/1",
                "/turn/about_face_deg",
                "/turn/rate_deg_s",
            ]
        );
        value["fill"]["hold_s"] = json!(0.0);
        assert!(!paths(&value).contains(&"/fill/hold_s".to_string()));
    }

    #[test]
    fn the_state_defaults_serialize_and_pass_their_own_validation() {
        let slot = serde_json::to_value(FormationSlot::default()).unwrap();
        assert!(slot_paths(&slot).is_empty());
        assert_eq!(
            serde_json::from_value::<FormationSlot>(json!({})).unwrap(),
            FormationSlot::default()
        );
        let state = serde_json::to_value(FormationState::default()).unwrap();
        assert!(state_paths(&state).is_empty());
        assert_eq!(
            serde_json::from_value::<FormationState>(json!({})).unwrap(),
            FormationState::default()
        );
    }

    #[test]
    fn a_bad_formation_slot_is_rejected_at_its_pointers() {
        let value = json!({
            "slot": MAX_SLOTS,
            "at": [0.0, 1e39, 0.0],
            "status": "rejoining",
            "rejoin": [[1.0, 0.0, -1e39]],
            "rejoin_index": 2,
        });
        assert_eq!(
            slot_paths(&value),
            ["/at/1", "/rejoin/0/2", "/rejoin_index", "/slot"]
        );
        let ok = json!({ "slot": MAX_SLOTS - 1, "rejoin": [[1.0, 0.0, 2.0]], "rejoin_index": 1 });
        assert!(slot_paths(&ok).is_empty());
    }

    #[test]
    fn a_bad_formation_state_is_rejected_at_its_pointers() {
        let entity = json!({ "index": 3, "generation": 0 });
        let value = json!({
            "layout": { "wedge": {} },
            "spacing": [0.0, 1.4],
            "width": 0,
            "heading_deg": 1e39,
            "origin": [0.0, 0.0, -1e39],
            "slots": [
                { "offset": [0.0, 0.0], "member": entity, "gap_opened": 7 },
                { "offset": [1e39, 0.0], "gap_opened": 7 },
            ],
        });
        assert_eq!(
            state_paths(&value),
            [
                "/heading_deg",
                "/origin/2",
                "/slots/0",
                "/slots/1/offset/0",
                "/spacing/0",
                "/width",
            ]
        );
        let unseen = json!({ "spacing": [0.0, 0.0] });
        assert!(state_paths(&unseen).is_empty());
        let records: Vec<Value> = (0..=MAX_SLOTS).map(|_| json!({})).collect();
        assert_eq!(state_paths(&json!({ "slots": records })), ["/slots"]);
    }

    #[test]
    fn registration_appends_the_five_sim_only() {
        let mut registry = Registry::new();
        register_formation_components(&mut registry).unwrap();
        let names: Vec<&str> = registry.iter().map(|info| info.name()).collect();
        assert_eq!(
            names,
            [
                "Formation",
                "FormationSlot",
                "FormationState",
                "NavGroup",
                "NavGroupRoute"
            ]
        );
        assert!(registry.iter().all(|info| info.sim_only()));
    }
}
