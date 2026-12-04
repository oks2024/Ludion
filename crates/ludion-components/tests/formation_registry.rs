//! The opt-in formation and group-route components serialize into their own schema through the registry, are
//! sim-only, and are absent from `builtin_registry()`.

use ludion_ecs::World;
use serde_json::{Value, json};

const NAMES: [&str; 5] = [
    "Formation",
    "FormationSlot",
    "FormationState",
    "NavGroup",
    "NavGroupRoute",
];

fn fixtures(name: &str) -> Vec<Value> {
    let entity_ref = json!({ "index": 0, "generation": 0 });
    match name {
        "Formation" => vec![
            json!({ "layout": { "block": { "files": 4 } } }),
            json!({ "layout": { "wedge": {} } }),
            json!({ "layout": { "custom": { "offsets": [[0.0, 0.0], [1.2, -1.4]] } } }),
        ],
        "FormationSlot" => vec![
            json!({}),
            json!({ "slot": 3, "at": [1.0, 0.0, 2.0], "status": "rejoining",
                    "rejoin": [[0.5, 0.0, 1.0]], "rejoin_index": 1 }),
        ],
        "FormationState" => vec![
            json!({}),
            json!({
                "layout": { "wedge": {} },
                "spacing": [1.2, 1.4],
                "width": 3,
                "slots": [
                    { "offset": [0.0, 0.0], "member": entity_ref },
                    { "offset": [1.2, -1.4], "gap_opened": 12 },
                ],
            }),
        ],
        "NavGroup" => vec![
            json!({ "goal": { "at": [12.0, 0.0, -4.0] } }),
            json!({ "goal": { "entity": entity_ref }, "stop_distance": 2.0, "facing_deg": 90.0,
                    "narrow": "off", "side": 1 }),
        ],
        "NavGroupRoute" => vec![
            json!({}),
            json!({
                "goal": [12.0, 0.0, -4.0],
                "status": "at_blocker",
                "portals": [[[3.5, 0.0, 0.5], [4.5, 0.0, 0.5]]],
                "waypoints": [[0.5, 0.0, 0.5], [2.5, 0.0, 0.5], [3.5, 0.0, 0.5]],
                "index": 1,
                "blockers": [1],
                "blocker": entity_ref,
                "anchor": [1.0, 0.0, 0.5],
                "heading_deg": 90.0,
                "waiting_since": 40,
                "trail": [[0.5, 0.0, 0.5]],
                "chokepoints": [{ "id": [2.5, 0.0, 0.5], "entry": 1, "exit": 2, "queued_since": 30 }],
            }),
        ],
        other => panic!("no fixture for {other}"),
    }
}

#[test]
fn the_formation_components_serialize_into_their_own_schema() {
    let mut registry = ludion_components::builtin_registry();
    ludion_components::register_formation_components(&mut registry)
        .expect("the formation components register beside the built-ins");
    let mut world = World::new();
    let mut failures = Vec::new();
    for name in NAMES {
        let info = registry.get(name).expect("registered");
        assert!(info.sim_only(), "{name} is sim-only");
        for fixture in fixtures(name) {
            let entity = world.spawn();
            if let Err(error) = info.deserialize_insert(&fixture, &mut world, entity) {
                failures.push(format!(
                    "{name}: the fixture {fixture} does not build ({error})"
                ));
                continue;
            }
            let value = info
                .serialize(&world, entity)
                .expect("a present component serializes")
                .expect("the inserted component is present");
            let diagnostics = ludion_scene::check_component(name, &value, &registry);
            if !diagnostics.is_empty() {
                let messages: Vec<String> = diagnostics.iter().map(ToString::to_string).collect();
                failures.push(format!("{name}: {value} — {}", messages.join("; ")));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn the_builtin_registry_has_no_formation_component() {
    let registry = ludion_components::builtin_registry();
    for name in NAMES {
        assert!(registry.get(name).is_none(), "{name} is opt-in only");
    }
}
