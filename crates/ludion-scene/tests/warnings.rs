//! A value that only warns passes every check; errors still refuse, with the warnings beside them.

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_ecs::{Registry, SemanticValidate};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Serialize, Deserialize, JsonSchema, Clone)]
struct Panel {
    #[serde(default)]
    fill: bool,
}

impl SemanticValidate for Panel {
    fn validate_semantics(value: &Value) -> Vec<Diagnostic> {
        if value["fill"] != true {
            return Vec::new();
        }
        vec![Diagnostic::new(code::UI_RECT_FILL_IGNORES_PLACEMENT, "ignored").with_path("/fill")]
    }
}

fn registry() -> Registry {
    let mut registry = Registry::new();
    registry.register_validated::<Panel>("Panel").unwrap();
    registry
}

const WARNED: &str = "format: 1\nentities:\n  - components:\n      Panel:\n        fill: true\n";
const WARNED_AND_WRONG: &str = "format: 1\nentities:\n  - components:\n      Panel:\n        fill: true\n  - components:\n      Nope: {}\n";
const PREFAB: &str = "format: 1\nkind: prefab\nentities:\n  - name: face\n    components:\n      Panel:\n        fill: true\n";

fn codes(diagnostics: &[Diagnostic]) -> Vec<&str> {
    diagnostics.iter().map(|d| d.code.as_str()).collect()
}

#[test]
fn a_scene_and_a_prefab_that_only_warn_pass() {
    let registry = registry();
    let scene = ludion_scene::check(WARNED, &registry).expect("passes");
    assert_eq!(ludion_scene::validate(&scene, &registry).len(), 1);
    let doc = ludion_scene::check_prefab(PREFAB, &registry).expect("passes");
    assert_eq!(ludion_scene::validate_prefab(&doc, &registry).len(), 1);
}

#[test]
fn an_error_beside_a_warning_returns_both() {
    let errors = ludion_scene::check(WARNED_AND_WRONG, &registry()).unwrap_err();
    assert_eq!(codes(&errors), ["L1316", "L1013"]);
}

#[test]
fn an_error_alone_still_refuses() {
    let source = "format: 1\nentities:\n  - components:\n      Nope: {}\n";
    let errors = ludion_scene::check(source, &registry()).unwrap_err();
    assert_eq!(codes(&errors), ["L1013"]);
}

#[test]
fn value_warnings_point_at_the_value_in_a_prefab_part_and_an_override_too() {
    let registry = registry();
    let source = "format: 1\nentities:\n  - components:\n      Panel:\n        fill: true\n  - name: a\n    prefab: p.prefab.yaml\n  - name: b\n    prefab: quiet.prefab.yaml\n    overrides:\n      face:\n        Panel:\n          fill: true\n";
    let quiet =
        "format: 1\nkind: prefab\nentities:\n  - name: face\n    components:\n      Panel: {}\n";
    let scene = ludion_scene::check(source, &registry).expect("passes");
    let expanded = ludion_scene::expand(&scene, &registry, &mut |path| {
        Ok(if path == "p.prefab.yaml" {
            PREFAB
        } else {
            quiet
        }
        .to_string())
    })
    .expect("a warning refuses no expansion");
    let paths: Vec<String> = ludion_scene::value_warnings(&expanded.scene, &registry)
        .into_iter()
        .filter_map(|d| d.path)
        .collect();
    assert_eq!(
        paths,
        [
            "/entities/0/components/Panel/fill",
            "/entities/1/components/Panel/fill",
            "/entities/2/components/Panel/fill",
        ]
    );
}
