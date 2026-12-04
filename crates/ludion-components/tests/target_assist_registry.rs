//! The opt-in target assist components serialize into their own schema through the registry, are
//! sim-only, and are absent from `builtin_registry()`.

use ludion_ecs::World;
use serde_json::{Value, json};

const NAMES: [&str; 3] = ["TargetAssist", "TargetAssistInput", "TargetAssistState"];

fn fixtures(name: &str) -> Vec<Value> {
    match name {
        "TargetAssist" => vec![
            json!({}),
            json!({ "max_distance": 6.0, "max_angle_deg": 45.0, "angle_weight": 2.0,
                    "distance_weight": 0.0, "keep_margin": 0.5, "keep_angle_slack_deg": 5.0,
                    "keep_distance_slack": 0.0, "max_view_checks": 8,
                    "max_candidates": 64, "candidate_layers": 3, "blocked_by": ["wall"],
                    "eye_height": 1.5 }),
        ],
        "TargetAssistInput" => vec![
            json!({}),
            json!({ "stick": [1.0, -0.5], "switch": "right" }),
        ],
        "TargetAssistState" => vec![
            json!({}),
            json!({ "target": { "index": 0, "generation": 0 }, "view_checks": 2 }),
        ],
        other => panic!("no fixture for {other}"),
    }
}

#[test]
fn the_target_assist_components_serialize_into_their_own_schema() {
    let mut registry = ludion_components::builtin_registry();
    ludion_components::register_target_assist_components(&mut registry)
        .expect("the target assist components register beside the built-ins");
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
fn the_builtin_registry_has_no_target_assist_component() {
    let registry = ludion_components::builtin_registry();
    for name in NAMES {
        assert!(registry.get(name).is_none(), "{name} is opt-in only");
    }
}
