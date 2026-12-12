//! `UiValue` in a scene: its diagnostics and its canonical text.

use std::path::Path;

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_engine::{Engine, UiValue};

fn diagnostics(components: &str) -> Vec<Diagnostic> {
    let text = format!("format: 1\nentities:\n  - components:\n{components}");
    match ludion_scene::check(&text, &ludion_engine::builtin_registry()) {
        Ok(scene) => ludion_engine::scene_engine_diagnostics(Path::new("."), &scene),
        Err(diagnostics) => diagnostics,
    }
}

fn found(diagnostics: &[Diagnostic]) -> Vec<(&str, String)> {
    diagnostics
        .iter()
        .map(|d| (d.code.as_str(), d.path.clone().unwrap_or_default()))
        .collect()
}

#[test]
fn a_value_needs_a_group() {
    let at = "/entities/0/components/UiValue".to_string();
    let out = diagnostics("      UiValue: {}\n");
    assert_eq!(found(&out), [("L1617", at)]);
    assert_eq!(out[0].code, code::UI_GROUP_IGNORED);
    let clean = diagnostics("      UiGroup: {}\n      UiValue: {}\n");
    assert!(clean.is_empty(), "{:?}", found(&clean));
}

#[test]
fn a_bad_value_is_l1699_with_its_field_pointer() {
    let out = diagnostics(
        "      UiGroup: {}\n      UiValue:\n        step: 0.0\n        big_step: -1.0\n",
    );
    let base = "/entities/0/components/UiValue";
    let expected = vec![
        ("L1699", format!("{base}/step")),
        ("L1699", format!("{base}/big_step")),
    ];
    assert_eq!(found(&out), expected);
    assert_eq!(out[0].code, code::UI_VALUE_INVALID);
}

#[test]
fn a_step_changes_one_line_of_canonical_text() {
    let scene = "\
format: 1
entities:
  - components:
      UiGroup: {}
      UiValue:
        max: 1.0
        step: 0.1
        value: 0.3
";
    let mut engine = Engine::builder().build().expect("the game builds");
    engine.load_inline_scene(scene).expect("the scene loads");
    let before = engine.scene_text().unwrap();
    assert!(before.contains("value: 0.3\n"), "{before}");
    assert!(!before.contains("enabled"), "{before}");
    assert!(!before.contains("big_step"), "{before}");

    let id = engine
        .world()
        .entities()
        .find(|&id| matches!(engine.world().get::<UiValue>(id), Ok(Some(_))))
        .expect("the value loaded");
    let ui = engine.world_mut().get_mut::<UiValue>(id).unwrap().unwrap();
    ui.value = ui.stepped(1);
    let after = engine.scene_text().unwrap();

    assert_eq!(before.lines().count(), after.lines().count());
    let changed: Vec<_> = before
        .lines()
        .zip(after.lines())
        .filter(|(a, b)| a != b)
        .map(|(a, b)| (a.trim(), b.trim()))
        .collect();
    assert_eq!(changed, [("value: 0.3", "value: 0.4")], "{after}");
}
