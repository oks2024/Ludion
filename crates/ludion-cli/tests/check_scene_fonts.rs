//! Integration tests for `ludion check-scene`'s font pass (`Plan/font-assets.md` decision 8): an
//! unknown `font` name is `L1254`, characters a table face lacks are an `L1256` warning, and the
//! embedded face is never coverage-checked. Driven against the built `ludion` binary, over a scratch
//! content root holding a copy of the gallery's Inter face.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn root(name: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("ludion-check-fonts-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("fonts")).expect("scratch dir");
    let gallery = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/gallery/fonts");
    for file in ["inter.font.yaml", "inter.png"] {
        std::fs::copy(gallery.join(file), dir.join("fonts").join(file)).expect("copy face");
    }
    std::fs::write(
        dir.join("fonts.yaml"),
        "format: 1\nkind: fonts\nfonts:\n  body: fonts/inter.font.yaml\n",
    )
    .expect("table");
    dir
}

fn check(dir: &Path, scene: &str) -> Output {
    let path = dir.join("scene.yaml");
    std::fs::write(&path, format!("format: 1\nentities:\n{scene}")).expect("scene");
    Command::new(env!("CARGO_BIN_EXE_ludion"))
        .arg("check-scene")
        .arg(&path)
        .output()
        .expect("failed to run the ludion binary")
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn an_unknown_font_name_is_l1254_with_a_suggestion() {
    let dir = root("unknown");
    let output = check(
        &dir,
        "  - name: label\n    components:\n      UiText:\n        text: HI\n        font: bdoy\n",
    );
    assert!(!output.status.success());
    let err = stderr(&output);
    assert!(err.contains("L1254"), "stderr was: {err}");
    assert!(err.contains("did you mean `body`"), "stderr was: {err}");
    assert!(
        err.contains("/entities/0/components/UiText/font"),
        "stderr was: {err}"
    );
}

#[test]
fn a_font_without_a_table_points_at_fonts_yaml() {
    let dir = root("notable");
    std::fs::remove_file(dir.join("fonts.yaml")).unwrap();
    let output = check(
        &dir,
        "  - name: label\n    components:\n      Text:\n        text: HI\n        font: body\n",
    );
    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("add a `fonts.yaml`"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn uncovered_chars_on_a_table_face_warn_and_pass() {
    let dir = root("coverage");
    let output = check(
        &dir,
        "  - name: label\n    components:\n      UiText:\n        text: \"HI \u{2603}\"\n        font: body\n",
    );
    assert!(output.status.success(), "stderr was: {}", stderr(&output));
    let err = stderr(&output);
    assert!(err.contains("L1256"), "stderr was: {err}");
    assert!(err.contains("charset.chars"), "stderr was: {err}");
}

#[test]
fn the_embedded_face_is_never_coverage_checked() {
    let dir = root("embedded");
    let output = check(
        &dir,
        "  - name: label\n    components:\n      UiText:\n        text: \"a ~ b\"\n",
    );
    assert!(output.status.success(), "stderr was: {}", stderr(&output));
    assert!(!stderr(&output).contains("L1256"), "{}", stderr(&output));
}

#[test]
fn a_malformed_table_keeps_l1253() {
    let dir = root("badtable");
    std::fs::write(dir.join("fonts.yaml"), "format: 1\nkind: fonts\nfonts: 3\n").unwrap();
    let output = check(
        &dir,
        "  - name: label\n    components:\n      UiText:\n        text: HI\n",
    );
    assert!(!output.status.success());
    let err = stderr(&output);
    assert!(err.contains("L1253"), "{err}");
    assert!(err.contains("fonts.yaml: 1 error found"), "{err}");
    assert!(!err.contains("scene.yaml"), "{err}");
}

#[test]
fn a_bad_glyph_rect_names_the_face_file_with_its_pointer() {
    let dir = root("badface");
    let face = dir.join("fonts/inter.font.yaml");
    let doc = std::fs::read_to_string(&face).unwrap();
    std::fs::write(
        &face,
        doc.replace("\nascender: ", "\nascender: 2147483647 #"),
    )
    .unwrap();
    let output = check(
        &dir,
        "  - name: label\n    components:\n      UiText:\n        text: HI\n",
    );
    assert!(!output.status.success());
    let err = stderr(&output);
    assert!(err.contains("L1255"), "{err}");
    assert!(err.contains("/ascender"), "{err}");
    assert!(err.contains("inter.font.yaml: 1 error found"), "{err}");
    assert!(!err.contains("scene.yaml"), "{err}");
}

#[test]
fn the_generate_atlas_hint_is_root_relative() {
    let dir = root("hint");
    let output = check(
        &dir,
        "  - name: label\n    components:\n      UiText:\n        text: \"\u{2603}\"\n        font: body\n",
    );
    assert!(
        stderr(&output).contains("generate-atlas fonts/inter.font-source.yaml"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn explain_knows_the_font_codes() {
    for code in ["L1253", "L1254", "L1255", "L1256"] {
        let output = Command::new(env!("CARGO_BIN_EXE_ludion"))
            .args(["explain", code])
            .output()
            .expect("run explain");
        assert!(output.status.success(), "explain {code} failed");
    }
}

#[test]
fn line_breaks_and_tabs_are_not_uncovered_chars() {
    let dir = root("breaks");
    let output = check(
        &dir,
        "  - name: label\n    components:\n      UiText:\n        text: \"HI\\r\\nYOU\\tTOO\"\n        font: body\n",
    );
    assert!(output.status.success(), "stderr was: {}", stderr(&output));
    assert!(
        !stderr(&output).contains("L1256"),
        "stderr was: {}",
        stderr(&output)
    );
}

/// A root whose `body` face is the ASCII-only bitmap Silkscreen, with English and French tables;
/// `fr_override` is the `fonts.yaml` `locales:` entry for `fr`, if any.
fn keyed_root(name: &str, fr_override: Option<&str>) -> PathBuf {
    let dir = root(name);
    let gallery = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/gallery/fonts");
    for file in ["silkscreen.font.yaml", "silkscreen.png"] {
        std::fs::copy(gallery.join(file), dir.join("fonts").join(file)).expect("copy face");
    }
    let locales = fr_override.map_or(String::new(), |path| {
        format!("locales:\n  fr:\n    body: {path}\n")
    });
    std::fs::write(
        dir.join("fonts.yaml"),
        format!("format: 1\nkind: fonts\nfonts:\n  body: fonts/silkscreen.font.yaml\n{locales}"),
    )
    .expect("table");
    std::fs::create_dir_all(dir.join("strings")).expect("strings dir");
    std::fs::write(
        dir.join("strings/en.yaml"),
        "format: 1\nkind: strings\nlocale: en\nstrings:\n  hud.start: Start {count}\n",
    )
    .expect("en");
    std::fs::write(
        dir.join("strings/fr.yaml"),
        "format: 1\nkind: strings\nlocale: fr\nstrings:\n  hud.start: \"D\u{e9}marrer {count}\"\n",
    )
    .expect("fr");
    dir
}

const KEYED: &str =
    "  - name: label\n    components:\n      UiText:\n        key: hud.start\n        font: body\n";

#[test]
fn a_key_missing_from_the_default_locale_is_l1715() {
    let dir = keyed_root("keyed-missing", None);
    let output = check(
        &dir,
        "  - name: label\n    components:\n      UiText:\n        key: hud.nope\n",
    );
    assert!(!output.status.success(), "stderr was: {}", stderr(&output));
    let err = stderr(&output);
    assert!(err.contains("L1715"), "stderr was: {err}");
    assert!(err.contains("hud.nope"), "stderr was: {err}");
    assert!(
        err.contains("/entities/0/components/UiText/key"),
        "stderr was: {err}"
    );
}

#[test]
fn a_missing_widget_key_is_l1715_at_its_own_pointer() {
    let dir = keyed_root("widget-missing", None);
    let output = check(
        &dir,
        "  - name: menu\n    components:\n      UiList:\n        items:\n          - text: A\n            key: menu.nope\n  - name: wheel\n    components:\n      UiRadial:\n        items:\n          - text: B\n            detail_key: tool.nope\n",
    );
    assert!(!output.status.success(), "stderr was: {}", stderr(&output));
    let err = stderr(&output);
    assert!(err.contains("L1715"), "stderr was: {err}");
    assert!(
        err.contains("/entities/0/components/UiList/items/0/key"),
        "stderr was: {err}"
    );
    assert!(
        err.contains("/entities/1/components/UiRadial/items/0/detail_key"),
        "stderr was: {err}"
    );
}

#[test]
fn a_title_key_glyph_the_fr_face_lacks_warns_l1256_at_title_key() {
    let dir = keyed_root("widget-glyph", None);
    // The authored title has an uncovered char, which a keyed title never draws.
    let output = check(
        &dir,
        "  - name: menu\n    components:\n      UiList:\n        title: \"\u{2603}\"\n        title_key: hud.start\n        font: body\n",
    );
    assert!(output.status.success(), "stderr was: {}", stderr(&output));
    let err = stderr(&output);
    assert!(err.contains("L1256"), "stderr was: {err}");
    assert!(err.contains("in locale `fr`"), "stderr was: {err}");
    assert!(
        err.contains("/entities/0/components/UiList/title_key"),
        "stderr was: {err}"
    );
    assert!(!err.contains('\u{2603}'), "stderr was: {err}");
}

#[test]
fn an_unkeyed_list_is_checked_as_its_literals() {
    let dir = keyed_root("widget-literal", None);
    let output = check(
        &dir,
        "  - name: menu\n    components:\n      UiList:\n        title: \"\u{2603}\"\n        items:\n          - text: \"\u{2603}\"\n        font: body\n",
    );
    assert!(output.status.success(), "stderr was: {}", stderr(&output));
    let err = stderr(&output);
    assert!(
        err.contains("/entities/0/components/UiList/title"),
        "stderr was: {err}"
    );
    assert!(
        err.contains("/entities/0/components/UiList/items/0/text"),
        "stderr was: {err}"
    );
    assert!(
        !err.contains("title_key") && !err.contains("L1715"),
        "{err}"
    );
}

#[test]
fn a_locale_string_the_locales_face_lacks_warns_l1256_naming_the_locale() {
    let dir = keyed_root("keyed-glyph", None);
    let output = check(&dir, KEYED);
    assert!(output.status.success(), "stderr was: {}", stderr(&output));
    let err = stderr(&output);
    assert!(err.contains("L1256"), "stderr was: {err}");
    assert!(err.contains("in locale `fr`"), "stderr was: {err}");
    assert!(!err.contains("in locale `en`"), "stderr was: {err}");
    assert!(err.contains("\u{e9}"), "stderr was: {err}");
}

#[test]
fn a_locale_face_override_with_the_glyph_clears_the_warning() {
    let dir = keyed_root("keyed-override", Some("fonts/inter.font.yaml"));
    let output = check(&dir, KEYED);
    assert!(output.status.success(), "stderr was: {}", stderr(&output));
    assert!(!stderr(&output).contains("L1256"), "{}", stderr(&output));
}

#[test]
fn a_scene_without_keys_ignores_the_string_tables() {
    let dir = keyed_root("keyed-none", None);
    let output = check(
        &dir,
        "  - name: label\n    components:\n      UiText:\n        text: HI\n        font: body\n",
    );
    assert!(output.status.success(), "stderr was: {}", stderr(&output));
    let err = stderr(&output);
    assert!(!err.contains("L1715") && !err.contains("L1256"), "{err}");
}

/// A root whose `pixel` face (Silkscreen, ASCII only) falls back to `body` (Inter).
fn chained_root(name: &str) -> PathBuf {
    let dir = root(name);
    let gallery = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/gallery/fonts");
    for file in ["silkscreen.font.yaml", "silkscreen.png"] {
        std::fs::copy(gallery.join(file), dir.join("fonts").join(file)).expect("copy face");
    }
    std::fs::write(
        dir.join("fonts.yaml"),
        "format: 1\nkind: fonts\nfonts:\n  body: fonts/inter.font.yaml\n  pixel:\n    path: \
         fonts/silkscreen.font.yaml\n    fallback:\n      - body\n",
    )
    .expect("table");
    dir
}

#[test]
fn a_char_missing_from_the_primary_but_in_a_fallback_no_longer_warns() {
    let dir = chained_root("chain-covered");
    let text = |font: &str, shown: &str| {
        format!(
            "  - name: label\n    components:\n      UiText:\n        text: \"{shown}\"\n        font: {font}\n"
        )
    };
    // Silkscreen alone lacks the accent; the chain has it from Inter.
    let covered = check(&dir, &text("pixel", "CAF\u{C9}"));
    assert!(covered.status.success(), "stderr was: {}", stderr(&covered));
    assert!(!stderr(&covered).contains("L1256"), "{}", stderr(&covered));
    // A char no chain face has still warns.
    let uncovered = check(&dir, &text("pixel", "CAF\u{C9} \u{2603}"));
    assert!(uncovered.status.success(), "{}", stderr(&uncovered));
    let err = stderr(&uncovered);
    assert!(err.contains("L1256"), "stderr was: {err}");
    assert!(err.contains('\u{2603}'), "stderr was: {err}");
}

#[test]
fn a_fallback_cycle_in_the_table_is_l1253() {
    let dir = chained_root("chain-cycle");
    std::fs::write(
        dir.join("fonts.yaml"),
        "format: 1\nkind: fonts\nfonts:\n  body:\n    path: fonts/inter.font.yaml\n    fallback:\n      - pixel\n  pixel:\n    path: fonts/silkscreen.font.yaml\n    fallback:\n      - body\n",
    )
    .expect("table");
    let output = check(
        &dir,
        "  - name: label\n    components:\n      UiText:\n        text: HI\n        font: body\n",
    );
    assert!(!output.status.success());
    assert!(stderr(&output).contains("L1253"), "{}", stderr(&output));
}

#[test]
fn a_missing_tooltip_key_is_l1715_at_its_key() {
    let dir = keyed_root("tooltip-missing", None);
    let output = check(
        &dir,
        "  - name: button\n    components:\n      UiRect: {}\n      UiTooltip:\n        key: hud.nope\n",
    );
    assert!(!output.status.success(), "stderr was: {}", stderr(&output));
    let err = stderr(&output);
    assert!(err.contains("L1715"), "stderr was: {err}");
    assert!(
        err.contains("/entities/0/components/UiTooltip/key"),
        "stderr was: {err}"
    );
}

/// A tooltip before the view that gives it its face: `body` is the ASCII-only Silkscreen.
fn tooltip_scene(tooltip: &str) -> String {
    format!(
        "  - name: button\n    components:\n      UiRect: {{}}\n      UiTooltip:\n        {tooltip}\n  \
         - name: cursor\n    components:\n      UiTooltipView:\n        font: body\n"
    )
}

#[test]
fn a_tooltip_glyph_the_view_face_lacks_warns_l1256() {
    let dir = keyed_root("tooltip-glyph", None);
    let literal = check(&dir, &tooltip_scene("text: \"\u{2603}\""));
    assert!(literal.status.success(), "stderr was: {}", stderr(&literal));
    let err = stderr(&literal);
    assert!(err.contains("L1256"), "stderr was: {err}");
    assert!(
        err.contains("/entities/0/components/UiTooltip/text"),
        "stderr was: {err}"
    );

    let keyed = check(&dir, &tooltip_scene("key: hud.start"));
    assert!(keyed.status.success(), "stderr was: {}", stderr(&keyed));
    let err = stderr(&keyed);
    assert!(err.contains("L1256"), "stderr was: {err}");
    assert!(err.contains("in locale `fr`"), "stderr was: {err}");
    assert!(
        err.contains("/entities/0/components/UiTooltip/key"),
        "stderr was: {err}"
    );
}

#[test]
fn an_unknown_tooltip_view_font_is_one_l1254_at_the_view() {
    let dir = keyed_root("tooltip-unknown", None);
    let output = check(
        &dir,
        "  - name: button\n    components:\n      UiRect: {}\n      UiTooltip:\n        text: HI\n  \
         - name: cursor\n    components:\n      UiTooltipView:\n        font: bdoy\n",
    );
    assert!(!output.status.success());
    let err = stderr(&output);
    assert_eq!(err.matches("L1254").count(), 1, "stderr was: {err}");
    assert!(
        err.contains("/entities/1/components/UiTooltipView/font"),
        "stderr was: {err}"
    );
    assert!(!err.contains("UiTooltip/font"), "stderr was: {err}");
}
