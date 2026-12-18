//! `UiText.underline` / `UiText.strike`: the bars extract emits beside the glyph quads.

use std::path::{Path, PathBuf};

use ludion_core::codes::code;
use ludion_engine::Engine;
use ludion_engine::components::{Anchor, UiText};
use ludion_engine::ui::{FontFace, measure_ui_text, resolve_ui_text};
use ludion_font::{GlyphQuad, YAxis, layout};
use ludion_protocol::command::SceneCheckParams;
use ludion_protocol::{Command, ResponseBody};
use ludion_renderer::{UiInstance, UiRotation};

const VIEWPORT: (u32, u32) = (960, 540);
/// `size * SCALE` is the line height in pixels at [`VIEWPORT`].
const SCALE: f32 = 0.5;

const CAMERA: &str = "  - name: camera\n    components:\n      Transform:\n        translation:\n          - 0.0\n          - 0.0\n          - 5.0\n      Camera: {}\n";

const WRAPPED: &str = "the quick brown fox jumps over the lazy dog";

const DECORATED: &str = "        underline: {}\n        strike: {}\n";

fn root(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ludion-decorations-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("fonts")).expect("a temp content root");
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

/// A scene whose first entity is a `UiText` with `fields` (lines indented 8 spaces).
fn scene(fields: &str) -> String {
    format!("format: 1\nentities:\n  - components:\n      UiText:\n{fields}{CAMERA}")
}

fn load(dir: &Path, text: &str) -> Engine {
    let mut engine = Engine::with_project_root(dir);
    engine.load_inline_scene(text).expect("the scene loads");
    engine
}

struct Run {
    glyphs: Vec<GlyphQuad>,
    rules: Vec<GlyphQuad>,
    rotation: UiRotation,
}

/// The one text run `text` extracts to.
fn run(tag: &str, text: &str) -> Run {
    let dir = root(tag);
    let engine = load(&dir, text);
    let extracted = ludion_engine::extract(
        engine.world(),
        VIEWPORT,
        ludion_assets::AssetRoot::content(engine.project_root()),
    )
    .expect("extracts");
    let mut runs = extracted
        .ui
        .into_iter()
        .filter_map(|instance| match instance {
            UiInstance::Text {
                quads, rotation, ..
            } => Some((quads, rotation)),
            _ => None,
        });
    let (quads, rotation) = runs.next().expect("a text run");
    assert!(runs.next().is_none(), "one run");
    let (rules, glyphs) = quads.into_iter().partition(|q| q.rule.is_some());
    Run {
        glyphs,
        rules,
        rotation,
    }
}

fn wrapped_text() -> UiText {
    UiText {
        text: WRAPPED.to_string(),
        size: 64.0,
        wrap_width: 500.0,
        ..Default::default()
    }
}

fn wrapped_fields(extra: &str) -> String {
    format!("        text: \"{WRAPPED}\"\n        size: 64\n        wrap_width: 500\n{extra}")
}

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 1e-3
}

#[test]
fn each_wrapped_row_gets_its_own_underline_and_strike() {
    let got = run("rows", &scene(&wrapped_fields(DECORATED)));
    let face = FontFace::embedded();
    let text = wrapped_text();
    let laid = layout(face, WRAPPED, text.size, text.wrap_width);
    let rows = laid.lines().len();
    assert!(rows >= 3, "{rows} rows");
    assert_eq!(got.rules.len(), 2 * rows);

    let block = resolve_ui_text(face, &text, VIEWPORT);
    let cell = text.size * SCALE;
    let unit = cell / face.line_units() as f32;
    let (underlines, strikes) = got.rules.split_at(rows);
    for (i, line) in laid.lines().iter().enumerate() {
        let row_top = block[1] + i as f32 * cell;
        let baseline = row_top + face.document().ascender as f32 * unit;
        for rule in [&underlines[i], &strikes[i]] {
            assert!(near(rule.pos[0], block[0]), "{:?}", rule.pos);
            assert!(near(
                rule.pos[2] - rule.pos[0],
                line.width_units as f32 * unit
            ));
        }
        assert!(underlines[i].pos[1] > baseline);
        assert!(strikes[i].pos[1] > row_top && strikes[i].pos[3] < baseline);
    }
}

#[test]
fn a_bar_stops_at_the_last_drawn_glyph() {
    let got = run(
        "trailing",
        &scene("        text: \"Total: \"\n        size: 64\n        underline: {}\n"),
    );
    let face = FontFace::embedded();
    let text = UiText {
        text: "Total: ".to_string(),
        size: 64.0,
        ..Default::default()
    };
    let block = resolve_ui_text(face, &text, VIEWPORT);
    assert_eq!(got.rules.len(), 1);
    let bar = got.rules[0].pos;
    let want = measure_ui_text(face, "Total:", text.size)[0] * SCALE;
    assert!(near(bar[2] - bar[0], want), "{bar:?}");
    assert!(bar[2] < block[0] + block[2], "{bar:?} {block:?}");
}

#[test]
fn a_row_of_spaces_gets_no_bar() {
    let got = run(
        "blank-row",
        &scene(&format!(
            "        text: \"a\\n   \\nb\"\n        size: 64\n{DECORATED}"
        )),
    );
    let text = UiText {
        text: "a\n   \nb".to_string(),
        size: 64.0,
        ..Default::default()
    };
    let face = FontFace::embedded();
    let block = resolve_ui_text(face, &text, VIEWPORT);
    let cell = text.size * SCALE;
    let ascent = face.document().ascender as f32 * cell / face.line_units() as f32;
    assert_eq!(got.rules.len(), 4);
    let (underlines, strikes) = got.rules.split_at(2);
    // Rows 0 and 2: an underline hangs below its row's baseline, a strike sits above it.
    for (i, row) in [0.0, 2.0].into_iter().enumerate() {
        let row_top = block[1] + row * cell;
        let baseline = row_top + ascent;
        let under = underlines[i].pos;
        assert!(near(under[1], baseline + 0.08 * cell), "{under:?}");
        let strike = strikes[i].pos;
        assert!(strike[1] > row_top && strike[3] < baseline, "{strike:?}");
    }
}

#[test]
fn leading_spaces_are_not_underlined() {
    let got = run(
        "leading",
        &scene("        text: \"  ab\"\n        size: 64\n        underline: {}\n"),
    );
    let face = FontFace::embedded();
    let text = UiText {
        text: "  ab".to_string(),
        size: 64.0,
        ..Default::default()
    };
    let block = resolve_ui_text(face, &text, VIEWPORT);
    assert_eq!(got.rules.len(), 1);
    let bar = got.rules[0].pos;
    let left = block[0] + measure_ui_text(face, "  ", text.size)[0] * SCALE;
    assert!(near(bar[0], left), "{bar:?}");
    let width = measure_ui_text(face, "ab", text.size)[0] * SCALE;
    assert!(near(bar[2] - bar[0], width), "{bar:?}");
}

#[test]
fn the_bars_move_with_an_anchored_block() {
    let extra = "        anchor: center\n        offset:\n          - 30.0\n          - -20.0\n";
    let got = run(
        "anchor",
        &scene(&wrapped_fields(&format!("{extra}{DECORATED}"))),
    );
    let text = UiText {
        anchor: Anchor::Center,
        offset: [30.0, -20.0],
        ..wrapped_text()
    };
    let block = resolve_ui_text(FontFace::embedded(), &text, VIEWPORT);
    assert!(!got.rules.is_empty());
    assert!(got.rules.iter().all(|r| near(r.pos[0], block[0])));
}

#[test]
fn a_decorated_text_turns_about_the_undecorated_centre() {
    let turned = "        rotation: 90\n";
    let plain = run("turn-plain", &scene(&wrapped_fields(turned)));
    let decorated = run(
        "turn-decorated",
        &scene(&wrapped_fields(&format!("{turned}{DECORATED}"))),
    );
    assert_ne!(plain.rotation.radians, 0.0);
    assert_eq!(decorated.rotation.pivot_px, plain.rotation.pivot_px);
}

#[test]
fn colour_and_thickness_defaults() {
    let height = |r: &GlyphQuad| r.pos[3] - r.pos[1];
    let got = run("defaults", &scene(&wrapped_fields(DECORATED)));
    for rule in &got.rules {
        assert_eq!(rule.rule.and_then(|r| r.color), None);
        assert!(near(height(rule), 64.0 / 16.0 * SCALE), "{}", height(rule));
    }

    let zero = "        underline:\n          thickness: 0\n";
    assert!(run("zero", &scene(&wrapped_fields(zero))).rules.is_empty());

    let tiny = format!("        text: \"tiny\"\n        size: 6\n{DECORATED}");
    let got = run("tiny", &scene(&tiny));
    assert_eq!(got.rules.len(), 2);
    assert!(got.rules.iter().all(|r| near(height(r), 1.0)));
}

#[test]
fn group_opacity_fades_an_explicit_bar_colour() {
    let text = "format: 1\nentities:\n  - name: panel\n    components:\n      UiGroup:\n        size:\n          - 400.0\n          - 200.0\n        opacity: 0.5\n  - components:\n      UiText:\n        text: \"faded\"\n        group:\n          index: 0\n          generation: 0\n        underline:\n          color:\n            - 1.0\n            - 0.0\n            - 0.0\n            - 1.0\n";
    let got = run("opacity", &format!("{text}{CAMERA}"));
    assert_eq!(got.rules.len(), 1);
    let color = got.rules[0].rule.and_then(|r| r.color).expect("explicit");
    assert_eq!(color, [1.0, 0.0, 0.0, 0.5]);
}

#[test]
fn an_undecorated_text_has_only_its_glyph_quads() {
    let got = run("plain", &scene(&wrapped_fields("")));
    assert!(got.rules.is_empty());
    let face = FontFace::embedded();
    let text = wrapped_text();
    let block = resolve_ui_text(face, &text, VIEWPORT);
    let want = layout(face, WRAPPED, text.size, text.wrap_width).quads(
        [block[0], block[1]],
        text.size * SCALE,
        YAxis::Down,
    );
    assert_eq!(got.glyphs, want);
}

#[test]
fn a_negative_thickness_is_refused_at_its_pointer() {
    let dir = root("refused");
    let mut engine = Engine::with_project_root(&dir);
    let errors = engine
        .load_inline_scene(&scene(
            "        text: \"x\"\n        underline:\n          thickness: -1\n",
        ))
        .expect_err("refused");
    assert!(
        errors
            .iter()
            .any(|d| d.code == code::UI_TEXT_DECORATION_INVALID
                && d.path.as_deref() == Some("/entities/0/components/UiText/underline/thickness")),
        "{errors:?}"
    );
}

#[test]
fn decorations_round_trip_through_canonical_text() {
    let dir = root("round-trip");
    let fields = "        text: \"x\"\n        underline:\n          thickness: 3.0\n        strike:\n          color:\n            - 1.0\n            - 0.0\n            - 0.0\n            - 1.0\n";
    let mut engine = load(&dir, &scene(fields));
    let text = engine.scene_text().unwrap();
    assert!(
        text.contains("underline") && text.contains("strike"),
        "{text}"
    );
    let mut reloaded = load(&dir, &text);
    assert_eq!(reloaded.world_hash().unwrap(), engine.world_hash().unwrap());

    let plain = load(&dir, &scene("        text: \"x\"\n"));
    let text = plain.scene_text().unwrap();
    assert!(
        !text.contains("underline") && !text.contains("strike"),
        "{text}"
    );
}

#[test]
fn an_sdf_face_outlines_its_bars_as_far_as_its_glyphs() {
    let fields =
        "        text: \"Hamburg\"\n        font: body\n        size: 64\n        underline: {}\n";
    let outline = "        outline:\n          width: 2.0\n          color:\n            - 0.0\n            - 0.0\n            - 0.0\n            - 1.0\n";
    let reach = |tag: &str, extra: &str| {
        let got = run(tag, &scene(&format!("{fields}{extra}")));
        assert_eq!(got.rules.len(), 1);
        got.rules[0].rule.expect("a rule").outline_px
    };
    assert_eq!(reach("sdf-plain", ""), 0.0);
    assert!(reach("sdf-outlined", outline) > 0.0);
}

/// The staged scene sits below the gallery root, where no other gate loads it with the gallery's fonts.
#[test]
fn the_staged_decorations_scene_checks_clean_at_the_gallery_root() {
    let gallery = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/gallery");
    let mut engine = Engine::with_project_root(gallery);
    let response = ludion_engine::dispatch(
        &mut engine,
        Command::SceneCheck(SceneCheckParams {
            path: "staged/ui-text-decorations.yaml".into(),
        }),
    )
    .expect("dispatches");
    let ResponseBody::SceneChecked { diagnostics, .. } = response.body else {
        panic!("expected SceneChecked");
    };
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
}
