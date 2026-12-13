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

// ---- panels ----

/// A button naming entity `panel` as its tooltip panel.
fn element(panel: usize) -> String {
    format!(
        "      UiRect: {{}}\n      UiTooltip:\n        panel:\n          index: {panel}\n          generation: 0\n"
    )
}

const HIDDEN: &str = "      UiGroup:\n        visible: false\n";

/// A scene of `entities`, each a component block, `presentation: true` when its flag is set.
fn scene(entities: &[(bool, &str)]) -> Vec<Diagnostic> {
    let mut text = "format: 1\nentities:\n".to_string();
    for (presentation, components) in entities {
        let flag = if *presentation {
            "presentation: true\n    "
        } else {
            ""
        };
        text.push_str(&format!("  - {flag}components:\n{components}"));
    }
    match ludion_scene::check(&text, &ludion_engine::builtin_registry()) {
        Ok(scene) => ludion_engine::scene_engine_diagnostics(std::path::Path::new("."), &scene),
        Err(diagnostics) => diagnostics,
    }
}

/// The `L1638` paths, and the message of the first.
fn refused(entities: &[(bool, &str)]) -> (Vec<String>, String) {
    let out = scene(entities);
    let found: Vec<&Diagnostic> = out
        .iter()
        .filter(|d| d.code == code::UI_TOOLTIP_PANEL_REFUSED)
        .collect();
    let paths = found.iter().filter_map(|d| d.path.clone()).collect();
    let message = found.first().map_or(String::new(), |d| d.message.clone());
    (paths, message)
}

#[test]
fn a_hidden_top_level_group_is_a_clean_panel() {
    let out = scene(&[(false, &element(1)), (false, HIDDEN)]);
    assert!(out.is_empty(), "{:?}", found(&out));
    // A presentation pair, and a panel declared before its user.
    let out = scene(&[(true, &element(1)), (true, HIDDEN)]);
    assert!(out.is_empty(), "{:?}", found(&out));
    let out = scene(&[(false, HIDDEN), (false, &element(0))]);
    assert!(out.is_empty(), "{:?}", found(&out));
}

#[test]
fn each_refused_panel_is_l1638_at_its_pointer() {
    let path = "/entities/0/components/UiTooltip/panel".to_string();
    let cases: [(&str, &str); 7] = [
        ("      UiRect: {}\n", "it has no `UiGroup`"),
        (
            "      UiGroup:\n        visible: false\n        group:\n          index: 2\n          generation: 0\n",
            "its `UiGroup` has a `group`",
        ),
        (
            "      UiGroup:\n        visible: false\n      UiFocusable: {}\n",
            "it carries `UiFocusable` or `UiFocusGroup`",
        ),
        (
            "      UiGroup:\n        visible: false\n      UiLayout: {}\n      UiFocusGroup: {}\n",
            "it carries `UiFocusable` or `UiFocusGroup`",
        ),
        (
            "      UiGroup:\n        visible: false\n      UiWorldAnchor:\n        target:\n          index: 2\n          generation: 0\n",
            "it carries `UiWorldAnchor`",
        ),
        (
            "      UiGroup:\n        visible: true\n",
            "it is `visible: true`",
        ),
        // An absent `visible` is true.
        ("      UiGroup: {}\n", "it is `visible: true`"),
    ];
    for (panel, why) in cases {
        let (paths, message) = refused(&[
            (false, &element(1)),
            (false, panel),
            (false, "      Transform: {}\n      UiGroup: {}\n"),
        ]);
        assert_eq!(paths, std::slice::from_ref(&path), "{why}");
        assert!(message.ends_with(why), "{message}");
    }

    // The element's own group, two up.
    let inside = |group: usize| {
        format!(
            "      UiGroup:\n        visible: false\n        group:\n          index: {group}\n          generation: 0\n"
        )
    };
    let user = "      UiRect:\n        group:\n          index: 1\n          generation: 0\n      UiTooltip:\n        panel:\n          index: 2\n          generation: 0\n";
    let (paths, message) = refused(&[(false, user), (false, &inside(2)), (false, HIDDEN)]);
    assert_eq!(paths, std::slice::from_ref(&path));
    assert!(message.ends_with("`group` ancestors"), "{message}");

    // A presentation element naming a sim panel; the other way round is `L1036` alone.
    let (paths, message) = refused(&[(true, &element(1)), (false, HIDDEN)]);
    assert_eq!(paths, [path]);
    assert!(message.ends_with("sim or presentation"), "{message}");
    let out = scene(&[(false, &element(1)), (true, HIDDEN)]);
    let codes: Vec<&str> = out.iter().map(|d| d.code.as_str()).collect();
    assert_eq!(codes, ["L1036"]);
}

#[test]
fn a_panel_beside_a_text_or_a_key_is_l1637() {
    for content in ["        text: Map\n", "        key: map\n"] {
        let user = element(1) + content;
        let out = scene(&[(false, &user), (false, HIDDEN)]);
        assert_eq!(
            found(&out),
            [(
                "L1637",
                "/entities/0/components/UiTooltip/panel".to_string()
            )]
        );
    }
}

#[test]
fn two_instances_of_a_prefab_each_name_their_own_panel() {
    let dir = std::env::temp_dir().join(format!("ludion-tooltip-prefab-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("a temp content root");
    let prefab = format!(
        "format: 1\nkind: prefab\nname: card\nentities:\n  - name: slot\n    components:\n{}  - name: card\n    components:\n{HIDDEN}",
        element(1)
    );
    std::fs::write(dir.join("card.prefab.yaml"), prefab).unwrap();
    let mut engine = ludion_engine::Engine::builder()
        .project_root(&dir)
        .build()
        .expect("the game builds");
    engine
        .load_inline_scene("format: 1\nentities:\n  - components:\n      Transform: {}\n")
        .expect("the scene loads");
    let copies: Vec<_> = (0..2)
        .map(|_| {
            ludion_engine::spawn_prefab(engine.world_mut(), "card.prefab.yaml", None, None, false)
                .expect("spawns")
        })
        .collect();
    assert_ne!(copies[0][1], copies[1][1]);
    for copy in &copies {
        let tooltip = engine
            .world()
            .get::<ludion_engine::components::UiTooltip>(copy[0])
            .unwrap()
            .unwrap();
        assert_eq!(tooltip.panel, Some(copy[1]));
    }
    let _ = std::fs::remove_dir_all(&dir);
}
