//! `UiTooltip` and `UiTooltipView`: what a scene check reports about them.

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;

fn diagnostics(components: &str) -> Vec<Diagnostic> {
    let text = format!("format: 1\nentities:\n  - components:\n{components}");
    match ludion_scene::check(&text, &ludion_engine::builtin_registry()) {
        Ok(scene) => ludion_engine::scene_engine_diagnostics(std::path::Path::new("."), &scene),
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
fn a_tooltip_needs_a_ui_element() {
    let tooltip = "      UiTooltip:\n        text: Map\n";
    let out = diagnostics(tooltip);
    assert_eq!(
        found(&out),
        [("L1617", "/entities/0/components/UiTooltip".to_string())]
    );
    assert_eq!(out[0].code, code::UI_GROUP_IGNORED);
    for element in [
        "UiRect", "UiText", "UiList", "UiShape", "UiRadial", "UiGroup",
    ] {
        let fields = if element == "UiShape" {
            "\n        shape:\n          type: circle\n          radius: 10.0\n        fill:\n          - 1.0\n          - 1.0\n          - 1.0\n          - 1.0\n"
        } else {
            " {}\n"
        };
        let out = diagnostics(&format!("      {element}:{fields}{tooltip}"));
        assert!(out.is_empty(), "{element}: {:?}", found(&out));
    }
}

#[test]
fn a_view_without_a_focus_cursor_is_not_reported() {
    let out = diagnostics("      UiTooltipView: {}\n");
    assert!(out.is_empty(), "{:?}", found(&out));
}

#[test]
fn a_bad_view_is_l1637_with_its_field_pointer() {
    let out = diagnostics(
        "      UiTooltipView:\n        delay: -1.0\n        size: 0.0\n        stroke:\n          width: 0.0\n          color:\n            - 1.0\n            - 1.0\n            - 1.0\n            - 1.0\n",
    );
    let base = "/entities/0/components/UiTooltipView";
    let expected = vec![
        ("L1637", format!("{base}/delay")),
        ("L1637", format!("{base}/size")),
        ("L1637", format!("{base}/stroke/width")),
    ];
    assert_eq!(found(&out), expected);
    assert_eq!(out[0].code, code::UI_TOOLTIP_INVALID);
}

/// The YAML examples of the `UiTooltip`, `UiTooltipSide` and `UiTooltipView` doc comments.
#[test]
fn the_documented_scenes_are_clean() {
    let tooltip = "      UiRect:
        size:
          - 40.0
          - 40.0
      UiTooltip:
        text: Open the map
";
    let side = "      UiTooltipView:
        side: left
";
    let view = "      UiFocus: {}
      UiTooltipView:
        delay: 0.4
        side: below
        stroke:
          width: 1.0
          color:
            - 1.0
            - 1.0
            - 1.0
            - 0.4
";
    for components in [tooltip, side, view] {
        let out = diagnostics(components);
        assert!(out.is_empty(), "{:?}", found(&out));
    }
}
