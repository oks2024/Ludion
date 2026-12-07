//! The [`NavGroup`] and [`NavGroupRoute`] components (`Plan/formations-and-group-movement.md`): a
//! unit's group goal and the one route `nav_group_step` plans and walks for it. Registered by the
//! formation opt-in, [`register_formation_components`](crate::register_formation_components).

use ludion_core::codes::code;
use ludion_core::diagnostics::{Diagnostic, DiagnosticCode};
use ludion_core::ids::EntityId;
use ludion_ecs::SemanticValidate;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A unit's group goal, on its `Group` entity: the whole unit routes there as one, its members
/// following their slots behind a virtual anchor.
///
/// ```yaml
/// NavGroup:
///   goal: { at: [120.0, 0.0, -40.0] }     # or { entity: <hero> }
///   speed: 3.5
///   stop_distance: 0.0                   # a followed entity: stop this far short
///   facing_deg: 0                        # optional: turn to it on arrival
///   narrow: auto                         # or off
///   narrow_margin: 0.8                   # metres kept clear at each side in a narrow span
///   cohesion: 0.8                        # share of counted members in place before the anchor advances
///   cohesion_timeout_s: 5.0
///   rejoin_distance: 24.0                # farther than this from the trail: plan a rejoin route
///   queue_setback: 10.0                  # metres before a chokepoint a queued group waits
///   side: 0                              # game-defined; locks are shared within one side
/// ```
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct NavGroup {
    /// Where the unit routes to: a point or an entity, exactly one.
    pub goal: NavGroupGoal,
    /// The anchor's walking speed in metres per second (default `3.5`).
    #[serde(default = "default_speed")]
    pub speed: f32,
    /// How far short of a followed entity the unit stops, in metres (default `0`).
    #[serde(default)]
    pub stop_distance: f32,
    /// The facing in degrees the unit turns to on arrival (default none: keep the route's heading).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub facing_deg: Option<f32>,
    /// Whether the unit narrows before a chokepoint (default `auto`).
    #[serde(default)]
    pub narrow: NarrowMode,
    /// Metres kept clear at each side in a narrow span (default `0.8`).
    #[serde(default = "default_narrow_margin")]
    pub narrow_margin: f32,
    /// Share of counted members in place before the anchor advances, `0..=1` (default `0.8`).
    #[serde(default = "default_cohesion")]
    pub cohesion: f32,
    /// Seconds the anchor waits for cohesion before it advances anyway (default `5.0`).
    #[serde(default = "default_cohesion_timeout_s")]
    pub cohesion_timeout_s: f32,
    /// A member farther than this many metres from the trail plans a rejoin route (default `24.0`).
    #[serde(default = "default_rejoin_distance")]
    pub rejoin_distance: f32,
    /// Metres before a chokepoint's entry a queued group waits (default `10.0`).
    #[serde(default = "default_queue_setback")]
    pub queue_setback: f32,
    /// Game-defined side; chokepoint locks are shared within one side (default `0`).
    #[serde(default)]
    pub side: u32,
}

impl NavGroup {
    /// A group heading for `goal`, every other field at its documented default: equal to
    /// deserializing `{ goal }` alone. Override with field assignment or struct update.
    ///
    /// ```
    /// use ludion_components::{NavGroup, NavGroupGoal};
    ///
    /// let goal = NavGroupGoal { at: Some([10.0, 0.0, 4.0]), entity: None };
    /// let group = NavGroup { cohesion: 0.9, ..NavGroup::new(goal) };
    /// assert_eq!(group.queue_setback, 10.0);
    /// ```
    pub fn new(goal: NavGroupGoal) -> Self {
        Self {
            goal,
            speed: default_speed(),
            stop_distance: 0.0,
            facing_deg: None,
            narrow: NarrowMode::default(),
            narrow_margin: default_narrow_margin(),
            cohesion: default_cohesion(),
            cohesion_timeout_s: default_cohesion_timeout_s(),
            rejoin_distance: default_rejoin_distance(),
            queue_setback: default_queue_setback(),
            side: 0,
        }
    }
}

fn default_speed() -> f32 {
    3.5
}
fn default_narrow_margin() -> f32 {
    0.8
}
fn default_cohesion() -> f32 {
    0.8
}
fn default_cohesion_timeout_s() -> f32 {
    5.0
}
fn default_rejoin_distance() -> f32 {
    24.0
}
fn default_queue_setback() -> f32 {
    10.0
}

/// A [`NavGroup`]'s goal: exactly one of `at` or `entity`.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct NavGroupGoal {
    /// A world point.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<[f32; 3]>,
    /// An entity to follow.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<ludion_ecs::EntityRefSchema>")]
    pub entity: Option<EntityId>,
}

/// Whether a [`NavGroup`] narrows before a chokepoint.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum NarrowMode {
    /// Narrow to the chokepoint's width, then restore once the rear rank has left the span.
    #[default]
    Auto,
    /// Keep the formation's width.
    Off,
}

/// The route `nav_group_step` plans and walks for a [`NavGroup`]. **Written by `nav_group_step`**:
/// a game reads it and never inserts one. It is hashed sim state, in world coordinates only, so a
/// restored world resumes the route it was on.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct NavGroupRoute {
    /// The goal point last planned for.
    pub goal: [f32; 3],
    /// Where the route is in its life.
    pub status: GroupRouteStatus,
    /// The coarse route's portals not yet refined, in order: each portal's representative link as
    /// source then target node position, a pair that maps back to one portal on the current graph.
    pub portals: Vec<[[f32; 3]; 2]>,
    /// The refined window, start first.
    pub waypoints: Vec<[f32; 3]>,
    /// The waypoint the anchor walks to.
    pub index: u32,
    /// The waypoints end at the goal, not at a window edge.
    pub final_window: bool,
    /// Waypoint indices whose next leg enters an `interact` [`NavBlocker`](crate::NavBlocker), as
    /// [`NavRoute::blockers`](crate::NavRoute::blockers).
    pub blockers: Vec<u32>,
    /// The blocker being waited at; set only while `status` is `at_blocker`.
    #[schemars(with = "Option<ludion_ecs::EntityRefSchema>")]
    pub blocker: Option<EntityId>,
    /// The virtual anchor's world position.
    pub anchor: [f32; 3],
    /// The anchor's heading in degrees (the formation frame: 0 faces +z, 90 faces +x).
    pub heading_deg: f32,
    /// The gameplay frame the current cohesion wait began; `None` when not waiting.
    pub waiting_since: Option<u64>,
    /// Passed waypoints kept behind the anchor, oldest first.
    pub trail: Vec<[f32; 3]>,
    /// The chokepoints on the route, in route order.
    pub chokepoints: Vec<RouteChokepoint>,
    /// The gameplay frame the route first wanted a plan or window it has not had yet; `None`
    /// when it wants none. The oldest waiter is served first under the per-tick plan budget.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub planning_since: Option<u64>,
    /// The goal entity vanished (`L4403`); the next plan clears it.
    #[serde(default, skip_serializing_if = "crate::is_false")]
    pub goal_lost: bool,
    /// The files the unit narrows to for a chokepoint; `None` keeps its own layout.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub narrow_files: Option<u32>,
}

/// One chokepoint on a [`NavGroupRoute`].
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct RouteChokepoint {
    /// The chokepoint's canonical id: its id node's world point.
    pub id: [f32; 3],
    /// The waypoint index before the route enters the span.
    pub entry: u32,
    /// The waypoint index after the route leaves the span.
    pub exit: u32,
    /// The gameplay frame the group reached the chokepoint's approach; `None` before.
    pub queued_since: Option<u64>,
    /// The direction: the index (0 or 1) of the chokepoint end nearer the route's entry waypoint.
    pub from_end: u32,
    /// The passage width estimate in metres; it underestimates by at most one cell.
    pub width: f32,
    /// Where the unit's anchor is relative to the span.
    pub phase: ChokepointPhase,
    /// Metres the anchor walked since the phase became `leaving`.
    pub left_m: f32,
    /// Where the route enters the span, on the leg from waypoint `entry`.
    pub enter_at: [f32; 3],
    /// Where the route leaves the span, on the leg into waypoint `exit`.
    pub leave_at: [f32; 3],
    /// The lock was granted for this span; set by the lock pass, kept until release.
    #[serde(skip_serializing_if = "crate::is_false")]
    pub granted: bool,
}

/// Where a unit's anchor is relative to a [`RouteChokepoint`]'s span.
///
/// **Every variant carries a doc comment** so `schemars` emits the `oneOf` a schema-driven form
/// renders as a choice.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum ChokepointPhase {
    /// The anchor has not passed the entry yet.
    #[default]
    Ahead,
    /// The anchor passed the entry.
    Inside,
    /// The anchor passed the exit; the rear may still be in the span.
    Leaving,
}

/// Where a [`NavGroupRoute`] is in its life.
///
/// **Every variant carries a doc comment** so `schemars` emits the `oneOf` a schema-driven form
/// renders as a choice.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum GroupRouteStatus {
    /// Not planned yet: waiting for the per-tick group plan budget; the anchor stands.
    #[default]
    Planning,
    /// The anchor walks toward `waypoints[index]`.
    Following,
    /// Waiting `queue_setback` before a chokepoint another group of the same side holds.
    Queued,
    /// Stopped before an `interact` blocker; `blocker` names it.
    AtBlocker,
    /// The anchor reached the goal.
    Arrived,
    /// No route to the goal; the anchor stands until the goal changes.
    Unreachable,
}

impl SemanticValidate for NavGroup {
    /// `L1771` for a non-finite number, a `goal` with neither or both of `at` and `entity`, a
    /// non-positive `speed` or `rejoin_distance`, a negative `stop_distance`, `narrow_margin`,
    /// `queue_setback` or `cohesion_timeout_s`, or a `cohesion` outside `0..=1`, each at its JSON
    /// Pointer.
    fn validate_semantics(value: &Value) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        non_finite_numbers(value, "", code::NAV_GROUP_INVALID, "NavGroup", &mut out);
        if let Some(goal) = value.get("goal") {
            let set = |field| goal.get(field).is_some_and(|v| !v.is_null());
            match (set("at"), set("entity")) {
                (false, false) => out.push(group_invalid(
                    "NavGroup `goal` has neither `at` nor `entity`".to_string(),
                    "/goal",
                    "give the goal a point, `at: [x, y, z]`, or an entity to follow, `entity: <id>`",
                )),
                (true, true) => out.push(group_invalid(
                    "NavGroup `goal` has both `at` and `entity`".to_string(),
                    "/goal",
                    "keep one: `at` for a point, `entity` to follow an entity",
                )),
                _ => {}
            }
        }
        let number = |field: &str| {
            value
                .get(field)
                .and_then(crate::as_stored_f32)
                .filter(|n| n.is_finite())
        };
        for field in ["speed", "rejoin_distance"] {
            if let Some(n) = number(field)
                && n <= 0.0
            {
                out.push(group_invalid(
                    format!("NavGroup `{field}` is {n}, not above 0"),
                    &format!("/{field}"),
                    "give the field a positive value",
                ));
            }
        }
        for field in [
            "stop_distance",
            "narrow_margin",
            "queue_setback",
            "cohesion_timeout_s",
        ] {
            if let Some(n) = number(field)
                && n < 0.0
            {
                out.push(group_invalid(
                    format!("NavGroup `{field}` is {n}, below 0"),
                    &format!("/{field}"),
                    "give the field 0 or more",
                ));
            }
        }
        if let Some(n) = number("cohesion")
            && !(0.0..=1.0).contains(&n)
        {
            out.push(group_invalid(
                format!("NavGroup `cohesion` is {n}, outside 0..=1"),
                "/cohesion",
                "give the share of members in place as a fraction from 0 to 1, e.g. 0.8",
            ));
        }
        out
    }
}

impl SemanticValidate for NavGroupRoute {
    /// `L1772` for a non-finite number, an `index` past `waypoints`, a `blockers` entry not below
    /// the waypoint count, or a chokepoint whose `entry` is after its `exit` or whose `exit` is not
    /// below the waypoint count (unchecked while `waypoints` is empty), each at its JSON Pointer.
    fn validate_semantics(value: &Value) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        non_finite_numbers(
            value,
            "",
            code::FORMATION_STATE_INVALID,
            "NavGroupRoute",
            &mut out,
        );
        let len = value
            .get("waypoints")
            .and_then(Value::as_array)
            .map_or(0, Vec::len) as u64;
        if let Some(index) = value.get("index").and_then(Value::as_u64)
            && index > len
        {
            out.push(route_invalid(
                format!("NavGroupRoute `index` {index} is past its {len} waypoints"),
                "/index".to_string(),
            ));
        }
        let entries = |field| {
            value
                .get(field)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .enumerate()
        };
        for (n, entry) in entries("blockers") {
            if let Some(i) = entry.as_u64()
                && i >= len
            {
                out.push(route_invalid(
                    format!("NavGroupRoute blocker stop {i} is past its {len} waypoints"),
                    format!("/blockers/{n}"),
                ));
            }
        }
        // A planning route keeps its chokepoint records without waypoints.
        for (n, chokepoint) in entries("chokepoints").filter(|_| len > 0) {
            let index = |field| chokepoint.get(field).and_then(Value::as_u64).unwrap_or(0);
            let (entry, exit) = (index("entry"), index("exit"));
            if entry > exit {
                out.push(route_invalid(
                    format!(
                        "NavGroupRoute chokepoint {n} enters at {entry}, after its exit {exit}"
                    ),
                    format!("/chokepoints/{n}/entry"),
                ));
            }
            if exit >= len {
                out.push(route_invalid(
                    format!(
                        "NavGroupRoute chokepoint {n} exits at {exit}, past its {len} waypoints"
                    ),
                    format!("/chokepoints/{n}/exit"),
                ));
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
                out.push(
                    Diagnostic::new(
                        code,
                        format!("{owner} number {number} at `{pointer}` is not finite"),
                    )
                    .with_path(pointer.to_string())
                    .with_help("give the field a finite value".to_string()),
                );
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

/// `L1771` — a `NavGroup` is unusable as authored.
fn group_invalid(message: String, pointer: &str, help: &str) -> Diagnostic {
    Diagnostic::new(code::NAV_GROUP_INVALID, message)
        .with_path(pointer.to_string())
        .with_help(help.to_string())
}

/// `L1772` — a hand-authored `NavGroupRoute` holds a value the engine never writes.
fn route_invalid(message: String, pointer: String) -> Diagnostic {
    Diagnostic::new(code::FORMATION_STATE_INVALID, message)
        .with_path(pointer)
        .with_help("delete the component and let `nav_group_step` plan again".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn new_equals_deserializing_the_goal_alone() {
        let goal = NavGroupGoal {
            at: Some([1.0, 0.0, 2.0]),
            entity: None,
        };
        let parsed: NavGroup =
            serde_json::from_value(json!({ "goal": { "at": [1.0, 0.0, 2.0] } })).unwrap();
        assert_eq!(NavGroup::new(goal), parsed);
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

    fn group_paths(value: &Value) -> Vec<String> {
        paths_of::<NavGroup>(value, code::NAV_GROUP_INVALID)
    }

    fn route_paths(value: &Value) -> Vec<String> {
        paths_of::<NavGroupRoute>(value, code::FORMATION_STATE_INVALID)
    }

    #[test]
    fn the_minimal_nav_group_takes_every_default() {
        let value = json!({ "goal": { "at": [1, 0, 2] } });
        assert!(group_paths(&value).is_empty());
        let group: NavGroup = serde_json::from_value(value).unwrap();
        assert_eq!(
            group,
            NavGroup {
                goal: NavGroupGoal {
                    at: Some([1.0, 0.0, 2.0]),
                    entity: None,
                },
                speed: 3.5,
                stop_distance: 0.0,
                facing_deg: None,
                narrow: NarrowMode::Auto,
                narrow_margin: 0.8,
                cohesion: 0.8,
                cohesion_timeout_s: 5.0,
                rejoin_distance: 24.0,
                queue_setback: 10.0,
                side: 0,
            }
        );
        let back = serde_json::to_value(&group).unwrap();
        assert_eq!(back["goal"], json!({ "at": [1.0, 0.0, 2.0] }));
        assert_eq!(serde_json::from_value::<NavGroup>(back).unwrap(), group);
    }

    #[test]
    fn a_nav_group_parses_from_scene_yaml() {
        let scene = "format: 1\nentities:\n  - components:\n      NavGroup:\n        goal:\n          at:\n            \
                     - 120.0\n            - 0.0\n            - -40.0\n        narrow: off\n        facing_deg: 90\n        \
                     side: 2\n";
        let parsed = ludion_scene::parse(scene).expect("the scene parses");
        let (_, value) = &parsed.entities[0].components[0];
        assert!(group_paths(value).is_empty());
        let group: NavGroup = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(group.goal.at, Some([120.0, 0.0, -40.0]));
        assert_eq!(group.narrow, NarrowMode::Off);
        assert_eq!(group.facing_deg, Some(90.0));
        assert_eq!(group.side, 2);
        assert_eq!(group.speed, 3.5);
    }

    #[test]
    fn an_entity_goal_round_trips() {
        let value = json!({ "goal": { "entity": { "index": 7, "generation": 0 } } });
        assert!(group_paths(&value).is_empty());
        let group: NavGroup = serde_json::from_value(value).unwrap();
        assert!(group.goal.at.is_none() && group.goal.entity.is_some());
        let back = serde_json::to_value(&group).unwrap();
        assert_eq!(serde_json::from_value::<NavGroup>(back).unwrap(), group);
    }

    #[test]
    fn a_goal_needs_exactly_one_target() {
        assert_eq!(group_paths(&json!({ "goal": {} })), ["/goal"]);
        let both = json!({
            "goal": { "at": [0.0, 0.0, 0.0], "entity": { "index": 1, "generation": 0 } },
        });
        assert_eq!(group_paths(&both), ["/goal"]);
    }

    #[test]
    fn a_non_finite_number_is_rejected_at_its_pointer_once() {
        let value = json!({
            "goal": { "at": [0.0, 1e39, 0.0] },
            "speed": -1e39,
            "facing_deg": 1e40,
            "cohesion": 1e39,
        });
        assert_eq!(
            group_paths(&value),
            ["/cohesion", "/facing_deg", "/goal/at/1", "/speed"]
        );
    }

    #[test]
    fn out_of_range_group_numbers_are_rejected() {
        let value = json!({
            "goal": { "at": [0.0, 0.0, 0.0] },
            "speed": 0.0,
            "rejoin_distance": -1.0,
            "stop_distance": -0.1,
            "narrow_margin": -0.1,
            "queue_setback": -0.1,
            "cohesion_timeout_s": -0.1,
            "cohesion": 1.5,
        });
        assert_eq!(
            group_paths(&value),
            [
                "/cohesion",
                "/cohesion_timeout_s",
                "/narrow_margin",
                "/queue_setback",
                "/rejoin_distance",
                "/speed",
                "/stop_distance",
            ]
        );
        let edges = json!({
            "goal": { "at": [0.0, 0.0, 0.0] },
            "stop_distance": 0.0,
            "narrow_margin": 0.0,
            "queue_setback": 0.0,
            "cohesion_timeout_s": 0.0,
            "cohesion": 0.0,
        });
        assert!(group_paths(&edges).is_empty());
        assert_eq!(
            group_paths(&json!({ "goal": { "at": [0.0, 0.0, 0.0] }, "cohesion": -0.1 })),
            ["/cohesion"]
        );
    }

    #[test]
    fn the_route_default_serializes_and_passes_its_own_validation() {
        let route = serde_json::to_value(NavGroupRoute::default()).unwrap();
        assert!(route_paths(&route).is_empty());
        assert_eq!(
            serde_json::from_value::<NavGroupRoute>(json!({})).unwrap(),
            NavGroupRoute::default()
        );
    }

    #[test]
    fn a_populated_route_round_trips_and_passes() {
        let route = NavGroupRoute {
            goal: [10.0, 0.0, 4.0],
            status: GroupRouteStatus::Following,
            portals: vec![[[3.5, 0.0, 0.5], [4.5, 0.0, 0.5]]],
            waypoints: vec![[0.5, 0.0, 0.5], [2.5, 0.0, 0.5], [3.5, 0.0, 0.5]],
            index: 1,
            final_window: false,
            blockers: vec![1],
            blocker: None,
            anchor: [1.0, 0.0, 0.5],
            heading_deg: 90.0,
            waiting_since: Some(12),
            trail: vec![[0.5, 0.0, 0.5]],
            chokepoints: vec![RouteChokepoint {
                id: [2.5, 0.0, 0.5],
                entry: 1,
                exit: 2,
                queued_since: None,
                from_end: 1,
                width: 3.5,
                phase: ChokepointPhase::Leaving,
                left_m: 2.25,
                enter_at: [2.0, 0.0, 0.5],
                leave_at: [3.0, 0.0, 0.5],
                granted: true,
            }],
            planning_since: Some(11),
            goal_lost: true,
            narrow_files: Some(2),
        };
        let value = serde_json::to_value(&route).unwrap();
        assert!(route_paths(&value).is_empty());
        assert_eq!(
            serde_json::from_value::<NavGroupRoute>(value).unwrap(),
            route
        );
    }

    #[test]
    fn a_bad_route_is_rejected_at_its_pointers() {
        let value = json!({
            "goal": [0.0, 1e39, 0.0],
            "portals": [[[0.0, 0.0, 0.0], [1e39, 0.0, 0.0]]],
            "waypoints": [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]],
            "index": 3,
            "blockers": [1, 2],
            "heading_deg": -1e39,
            "chokepoints": [
                { "id": [0.0, 0.0, 0.0], "entry": 1, "exit": 0 },
                { "id": [0.0, 0.0, 0.0], "entry": 0, "exit": 2 },
            ],
        });
        assert_eq!(
            route_paths(&value),
            [
                "/blockers/1",
                "/chokepoints/0/entry",
                "/chokepoints/1/exit",
                "/goal/1",
                "/heading_deg",
                "/index",
                "/portals/0/1/0",
            ]
        );
        let at_end = json!({ "waypoints": [[0.0, 0.0, 0.0]], "index": 1 });
        assert!(route_paths(&at_end).is_empty());
    }

    #[test]
    fn a_planning_route_keeps_its_chokepoints_without_waypoints() {
        let planning = json!({
            "status": "planning",
            "chokepoints": [
                { "id": [0.0, 0.0, 0.0], "entry": 3, "exit": 5, "phase": "inside", "queued_since": 4 },
            ],
        });
        assert!(route_paths(&planning).is_empty());
        let route: NavGroupRoute = serde_json::from_value(planning).unwrap();
        assert_eq!(route.chokepoints[0].phase, ChokepointPhase::Inside);
        let reversed = json!({
            "waypoints": [[0.0, 0.0, 0.0]],
            "chokepoints": [{ "id": [0.0, 0.0, 0.0], "entry": 3, "exit": 5 }],
        });
        assert_eq!(route_paths(&reversed), ["/chokepoints/0/exit"]);
    }
}
