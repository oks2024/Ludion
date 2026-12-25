//! Localization (`ludion docs localization`): `kind: strings`, `kind: locales`, the active locale
//! and keyed `UiText`/`Text`/`UiList`/`UiRadial`/`UiTooltip`. Every test writes its docs to a fresh temp root.

use ludion_testkit::{ScratchDir, Scratched};
use std::path::{Path, PathBuf};

use ludion_core::codes::code;
use ludion_core::ids::EntityId;
use ludion_ecs::{SystemCtx, World};
use ludion_engine::components::{
    Text, UiList, UiListItem, UiPointerState, UiRadial, UiRadialItem, UiRect, UiText, UiTooltip,
    UiTooltipView,
};
use ludion_engine::ui::{UiTooltipResult, ui_tooltip_step};
use ludion_engine::{Diagnostics, Engine, EngineBuilder, extract, localization};
use ludion_protocol::command::{
    AssetReloadParams, EngineRestoreParams, SceneSaveParams, SimStepParams,
};
use ludion_protocol::{Command, ResponseBody};
use ludion_renderer::UiInstance;
use serde_json::Value;

const STRINGS_EN: &str = "format: 1
kind: strings
locale: en
strings:
  hud.start: Start game
  hud.ammo: \"Ammo {count}\"
  hud.only_en: English only
  world.sign: Exit
  menu.title: Paused
  menu.resume: Resume
  tool.axe: Axe
  tool.axe.detail: \"{count} left\"
";

const STRINGS_FR: &str = "format: 1
kind: strings
locale: fr
strings:
  hud.start: Demarrer le jeu
  hud.ammo: \"Munitions {count}\"
  world.sign: Sortie
  menu.title: Pause
  menu.resume: Reprendre
  tool.axe: Hache
  tool.axe.detail: \"{count} restants\"
";

const SCENE: &str = "format: 1
seed: 1
entities:
  - name: start
    components:
      UiText:
        text: Start (authored)
        key: hud.start
  - name: sign
    components:
      Text:
        text: Exit (authored)
        key: world.sign
";

const PLAIN_SCENE: &str = "format: 1
seed: 1
entities:
  - name: plain
    components:
      UiText:
        text: Hello
  - name: sign
    components:
      Text:
        text: World
";

fn fresh_dir(name: &str) -> ScratchDir {
    ScratchDir::new(&format!("localization-{name}"))
}

fn write(root: &Path, rel: &str, contents: &str) {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, contents).unwrap();
}

/// A fresh root holding the English and French tables.
fn root_with_tables(name: &str) -> ScratchDir {
    let root = fresh_dir(name);
    write(&root, "strings/en.yaml", STRINGS_EN);
    write(&root, "strings/fr.yaml", STRINGS_FR);
    root
}

fn game(root: &Path) -> EngineBuilder {
    Engine::builder().project_root(root).localization()
}

fn boot(name: &str, scene: &str) -> (Scratched<Engine>, PathBuf) {
    let root = root_with_tables(name);
    let mut engine = game(&root).build().expect("the tables are valid");
    engine.load_inline_scene(scene).unwrap();
    let path = root.path().to_path_buf();
    (root.holding(engine), path)
}

fn tick(engine: &mut Engine) {
    engine
        .execute(Command::SimStep(SimStepParams {
            ticks: 1,
            hash: false,
        }))
        .unwrap();
}

fn ui_ids(engine: &mut Engine) -> Vec<EntityId> {
    let mut ids: Vec<EntityId> = engine
        .world_mut()
        .query_ids::<(&UiText,)>()
        .map(|(id, _)| id)
        .collect();
    ids.sort();
    ids
}

fn the_ui_text(engine: &mut Engine) -> UiText {
    let id = ui_ids(engine)[0];
    engine.world().get::<UiText>(id).unwrap().unwrap().clone()
}

fn the_text(engine: &mut Engine) -> Text {
    let id = engine
        .world_mut()
        .query_ids::<(&Text,)>()
        .map(|(id, _)| id)
        .min()
        .unwrap();
    engine.world().get::<Text>(id).unwrap().unwrap().clone()
}

fn reported(engine: &Engine, code: ludion_core::diagnostics::DiagnosticCode) -> Vec<String> {
    engine
        .world()
        .resource::<Diagnostics>()
        .unwrap()
        .reported(code)
        .map(String::from)
        .collect()
}

fn failing(builder: EngineBuilder) -> String {
    match builder.build() {
        Ok(_) => panic!("the build should have failed"),
        Err(error) => format!("{error:?}"),
    }
}

fn drawn_ui_text(engine: &Engine, root: &Path) -> String {
    let scene = extract(
        engine.world(),
        (1920, 1080),
        ludion_assets::AssetRoot::content(root),
    )
    .unwrap();
    match &scene.ui[0] {
        UiInstance::Text { text, .. } => text.clone(),
        other => panic!("expected Text, got {other:?}"),
    }
}

#[test]
fn a_keyed_text_resolves_and_follows_the_locale() {
    let (mut engine, _root) = boot("resolve", SCENE);
    tick(&mut engine);
    let ui = the_ui_text(&mut engine);
    assert_eq!(ui.shown(), "Start game");
    assert_eq!(
        ui.text, "Start (authored)",
        "the authored text is never written"
    );
    assert_eq!(the_text(&mut engine).shown(), "Exit");

    localization::set_locale(engine.world_mut(), "fr");
    tick(&mut engine);
    let ui = the_ui_text(&mut engine);
    assert_eq!(ui.shown(), "Demarrer le jeu");
    assert_eq!(ui.text, "Start (authored)");
    assert_eq!(the_text(&mut engine).shown(), "Sortie");
    // Measured over the French string.
    let face = ludion_font::FontFace::embedded();
    let rect = ludion_engine::ui::resolve_ui_text(face, &ui, (1920, 1080));
    let block = ludion_engine::ui::measure_ui_text(face, "Demarrer le jeu", ui.size);
    assert_eq!([rect[2], rect[3]], block);
}

#[test]
fn text_args_fill_placeholders_and_a_missing_one_warns() {
    let scene = "format: 1
seed: 1
entities:
  - name: ammo
    components:
      UiText:
        key: hud.ammo
  - name: bare
    components:
      Text:
        key: hud.ammo
";
    let (mut engine, _root) = boot("args", scene);
    let id = ui_ids(&mut engine)[0];
    assert!(localization::set_text_args(
        engine.world_mut(),
        id,
        &[("count", "12")]
    ));
    tick(&mut engine);
    assert_eq!(the_ui_text(&mut engine).shown(), "Ammo 12");
    assert_eq!(the_text(&mut engine).shown(), "Ammo {count}");
    assert_eq!(
        reported(&engine, code::STRING_ARG_MISSING),
        ["string_arg:hud.ammo/count"]
    );
    localization::set_locale(engine.world_mut(), "fr");
    tick(&mut engine);
    assert_eq!(the_ui_text(&mut engine).shown(), "Munitions 12");
}

#[test]
fn fallback_and_missing_keys_report_once() {
    let scene = "format: 1
seed: 1
entities:
  - name: a
    components:
      UiText:
        key: hud.only_en
  - name: b
    components:
      Text:
        key: no.such
";
    let (mut engine, _root) = boot("fallback", scene);
    localization::set_locale(engine.world_mut(), "fr");
    for _ in 0..3 {
        tick(&mut engine);
    }
    assert_eq!(the_ui_text(&mut engine).shown(), "English only");
    assert_eq!(the_text(&mut engine).shown(), "no.such");
    assert_eq!(
        reported(&engine, code::STRING_FELL_BACK),
        ["string_fell_back:fr/hud.only_en"]
    );
    assert_eq!(
        reported(&engine, code::STRING_MISSING),
        ["string_missing:no.such"]
    );
}

#[test]
fn a_strings_hot_reload_re_resolves() {
    let (mut engine, root) = boot("reload", SCENE);
    tick(&mut engine);
    assert_eq!(the_ui_text(&mut engine).shown(), "Start game");
    write(
        &root,
        "strings/en.yaml",
        &STRINGS_EN.replace("Start game", "Begin"),
    );
    engine
        .execute(Command::AssetReload(AssetReloadParams {
            path: Some("strings/en.yaml".to_string()),
        }))
        .unwrap();
    tick(&mut engine);
    assert_eq!(the_ui_text(&mut engine).shown(), "Begin");
}

#[test]
fn the_locales_doc_names_the_default_and_validates() {
    let locales = "format: 1\nkind: locales\ndefault: fr\nlocales:\n  en:\n    name: English\n  fr:\n    name: French\n";
    let root = root_with_tables("locales-default");
    write(&root, "locales.yaml", locales);
    let mut engine = game(&root).build().unwrap();
    assert_eq!(localization::default_locale(engine.world()), "fr");
    assert_eq!(localization::locale(engine.world_mut()), "fr");

    // L1722: a default that is not listed, and a second locales doc.
    let unlisted = root_with_tables("locales-unlisted");
    write(
        &unlisted,
        "locales.yaml",
        "format: 1\nkind: locales\ndefault: de\nlocales:\n  en:\n    name: English\n  fr:\n    name: French\n",
    );
    assert!(failing(game(&unlisted)).contains("L1722"));
    let two = root_with_tables("locales-two");
    write(&two, "locales.yaml", locales);
    write(&two, "more/locales.yaml", locales);
    assert!(failing(game(&two)).contains("L1722"));

    // L1723: a strings locale the doc does not list.
    let missing = root_with_tables("locales-strings");
    write(
        &missing,
        "locales.yaml",
        "format: 1\nkind: locales\ndefault: en\nlocales:\n  en:\n    name: English\n",
    );
    assert!(failing(game(&missing)).contains("L1723"));
}

#[test]
fn keyed_text_without_the_opt_in_draws_its_text_and_warns_once() {
    let root = fresh_dir("no-opt-in");
    let mut engine = Engine::builder().project_root(root.path()).build().unwrap();
    engine.load_inline_scene(SCENE).unwrap();
    for _ in 0..3 {
        tick(&mut engine);
    }
    assert_eq!(the_ui_text(&mut engine).shown(), "Start (authored)");
    assert_eq!(drawn_ui_text(&engine, &root), "Start (authored)");
    assert_eq!(reported(&engine, code::LOCALIZATION_NOT_ENABLED).len(), 1);
}

#[test]
fn a_locale_without_strings_warns_once_and_falls_back() {
    let (mut engine, _root) = boot("no-table", SCENE);
    for _ in 0..2 {
        localization::set_locale(engine.world_mut(), "de");
        tick(&mut engine);
    }
    assert_eq!(localization::locale(engine.world_mut()), "de");
    assert_eq!(the_ui_text(&mut engine).shown(), "Start game");
    assert_eq!(
        reported(&engine, code::LOCALE_WITHOUT_STRINGS),
        ["locale_without_strings:de"]
    );
}

fn saved(engine: &mut Engine, root: &Path, name: &str) -> String {
    ludion_engine::dispatch(
        engine,
        Command::SceneSave(SceneSaveParams {
            path: name.to_string(),
            force: true,
        }),
    )
    .unwrap();
    std::fs::read_to_string(root.join(name)).unwrap()
}

#[test]
fn saving_under_fr_equals_saving_under_en() {
    let (mut engine, root) = boot("save", SCENE);
    tick(&mut engine);
    let en = saved(&mut engine, &root, "out_en.yaml");
    localization::set_locale(engine.world_mut(), "fr");
    tick(&mut engine);
    let fr = saved(&mut engine, &root, "out_fr.yaml");
    assert_eq!(en, fr);
    assert!(
        en.contains("key: hud.start") && en.contains("key: world.sign"),
        "{en}"
    );
    assert!(
        en.contains("Start (authored)") && en.contains("Exit (authored)"),
        "{en}"
    );
    assert!(!fr.contains("Demarrer") && !fr.contains("Sortie"), "{fr}");
}

#[test]
fn resolved_is_not_hashed() {
    let (mut engine, _root) = boot("hash", SCENE);
    tick(&mut engine);
    let resolved = engine.world_hash().unwrap();
    let ui = ui_ids(&mut engine)[0];
    engine
        .world_mut()
        .get_mut::<UiText>(ui)
        .unwrap()
        .unwrap()
        .resolved = None;
    assert_eq!(engine.world_hash().unwrap(), resolved);
}

#[test]
fn unkeyed_text_hashes_the_same_with_and_without_localization() {
    let root = fresh_dir("unkeyed");
    let mut plain = Engine::builder().project_root(root.path()).build().unwrap();
    plain.load_inline_scene(PLAIN_SCENE).unwrap();
    let mut localized = game(&root).build().unwrap();
    localized.load_inline_scene(PLAIN_SCENE).unwrap();
    for _ in 0..3 {
        tick(&mut plain);
        tick(&mut localized);
    }
    assert_eq!(plain.world_hash().unwrap(), localized.world_hash().unwrap());
}

fn snapshot_of(engine: &mut Engine) -> Value {
    match engine.execute(Command::EngineSnapshot).unwrap().body {
        ResponseBody::Snapshot { snapshot } => snapshot,
        other => panic!("expected a snapshot, got {other:?}"),
    }
}

fn restore(engine: &mut Engine, snapshot: Value) {
    match engine
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .unwrap()
        .body
    {
        ResponseBody::Restored { .. } => {}
        other => panic!("expected a restore, got {other:?}"),
    }
}

fn run_and_snapshot(name: &str) -> (Scratched<Engine>, PathBuf, Value) {
    let (mut engine, root) = boot(name, SCENE);
    tick(&mut engine);
    localization::set_locale(engine.world_mut(), "fr");
    tick(&mut engine);
    let snapshot = snapshot_of(&mut engine);
    (engine, root, snapshot)
}

#[test]
fn a_restore_keeps_the_locale_and_draws_the_resolved_text() {
    let (mut engine, root, snapshot) = run_and_snapshot("restore");
    let hash = engine.world_hash().unwrap();
    // Wander off, then restore.
    localization::set_locale(engine.world_mut(), "en");
    tick(&mut engine);
    restore(&mut engine, snapshot.clone());
    assert_eq!(localization::locale(engine.world_mut()), "fr");
    assert_eq!(engine.world_hash().unwrap(), hash);
    // Before any tick: the first extract already shows French.
    assert_eq!(drawn_ui_text(&engine, &root), "Demarrer le jeu");

    // A fresh engine restored from the same snapshot lands on the same hash.
    let mut other = game(&root).build().unwrap();
    other.load_inline_scene(SCENE).unwrap();
    restore(&mut other, snapshot);
    assert_eq!(other.world_hash().unwrap(), hash);
    assert_eq!(drawn_ui_text(&other, &root), "Demarrer le jeu");
}

#[test]
fn two_runs_hash_alike() {
    let (mut a, _ra, _sa) = run_and_snapshot("det-a");
    let (mut b, _rb, _sb) = run_and_snapshot("det-b");
    assert_eq!(a.world_hash().unwrap(), b.world_hash().unwrap());
}

/// A root with the keyed `UiText` on the `body` face, whose `fr` override is the bitmap face.
fn root_with_locale_faces(name: &str) -> ScratchDir {
    let root = root_with_tables(name);
    let gallery = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/gallery/fonts");
    for file in [
        "inter.font.yaml",
        "inter.png",
        "silkscreen.font.yaml",
        "silkscreen.png",
    ] {
        std::fs::create_dir_all(root.join("fonts")).unwrap();
        std::fs::copy(gallery.join(file), root.join("fonts").join(file)).unwrap();
    }
    write(
        &root,
        "fonts.yaml",
        "format: 1\nkind: fonts\nfonts:\n  body: fonts/inter.font.yaml\n  default: fonts/inter.font.yaml\n\
         locales:\n  fr:\n    body: fonts/silkscreen.font.yaml\n",
    );
    root
}

const FACE_SCENE: &str = "format: 1
seed: 1
entities:
  - name: start
    components:
      UiText:
        text: Start (authored)
        key: hud.start
        font: body
";

/// What extract draws for the one keyed `UiText`: whether its face is SDF, and the right edge of
/// its quads and their vertical middle.
fn drawn_face(engine: &Engine, root: &Path) -> (bool, f32, f32) {
    let scene = extract(
        engine.world(),
        (1920, 1080),
        ludion_assets::AssetRoot::content(root),
    )
    .unwrap();
    match &scene.ui[0] {
        UiInstance::Text { font, quads, .. } => {
            let top = quads.iter().map(|q| q.pos[1]).fold(f32::MAX, f32::min);
            let bottom = quads.iter().map(|q| q.pos[3]).fold(f32::MIN, f32::max);
            (
                font.expect("a table face is placed").sdf,
                quads.iter().map(|q| q.pos[2]).fold(f32::MIN, f32::max),
                (top + bottom) / 2.0,
            )
        }
        other => panic!("expected Text, got {other:?}"),
    }
}

fn hits(engine: &Engine, cursor: [f32; 2]) -> bool {
    let id = engine
        .world()
        .entities()
        .find(|id| engine.world().get::<UiText>(*id).ok().flatten().is_some())
        .unwrap();
    ludion_engine::ui::ui_hit(
        engine.world(),
        id,
        (1920, 1080),
        cursor,
        ludion_core::time::SimTime::from_ticks(0, ludion_core::time::TickRate::DEFAULT),
    )
}

#[test]
fn the_active_locale_picks_the_face_for_atlas_layout_and_hit_test() {
    let root = root_with_locale_faces("face");
    let mut engine = game(&root).build().expect("valid");
    engine.load_inline_scene(FACE_SCENE).unwrap();
    tick(&mut engine);

    let (sdf_en, right_en, mid_en) = drawn_face(&engine, &root);
    assert!(sdf_en, "en uses the base SDF face");
    assert!(hits(&engine, [right_en - 1.0, mid_en]));
    assert!(!hits(&engine, [right_en + 40.0, mid_en]));

    localization::set_locale(engine.world_mut(), "fr");
    tick(&mut engine);
    let (sdf_fr, right_fr, mid_fr) = drawn_face(&engine, &root);
    assert!(!sdf_fr, "fr uses the override's bitmap face");
    assert!(hits(&engine, [right_fr - 1.0, mid_fr]));
    assert!(!hits(&engine, [right_fr + 40.0, mid_fr]));
}

fn fonts_root(name: &str, fonts_table: &str, en_extra: &str) -> ScratchDir {
    let root = root_with_tables(name);
    let gallery = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/gallery/fonts");
    for file in [
        "inter.font.yaml",
        "inter.png",
        "silkscreen.font.yaml",
        "silkscreen.png",
    ] {
        std::fs::create_dir_all(root.join("fonts")).unwrap();
        std::fs::copy(gallery.join(file), root.join("fonts").join(file)).unwrap();
    }
    write(&root, "fonts.yaml", fonts_table);
    write(
        &root,
        "strings/extra.yaml",
        &format!("format: 1\nkind: strings\nlocale: en\nstrings:\n{en_extra}"),
    );
    root
}

fn glyph_warnings(root: &Path) -> Vec<String> {
    let engine = game(root).build().expect("the tables are valid");
    engine
        .doc_validation_warnings()
        .iter()
        .filter(|d| d.code == ludion_core::codes::code::FONT_GLYPH_MISSING)
        .map(|d| d.path.clone().unwrap_or_default())
        .collect()
}

const CHAINED_DEFAULT: &str = "format: 1\nkind: fonts\nfonts:\n  body: fonts/inter.font.yaml\n  default:\n    path: fonts/silkscreen.font.yaml\n    fallback:\n      - body\n";

#[test]
fn a_string_table_is_checked_whole_against_the_default_face_chain() {
    // The accent is in the fallback; the snowman is in no chain face.
    let root = fonts_root(
        "table-glyphs",
        CHAINED_DEFAULT,
        "  chain.covered: \"CAF\u{C9}\"\n  chain.missing: \"CAF\u{C9} \u{2603}\"\n",
    );
    assert_eq!(
        glyph_warnings(&root),
        ["strings/strings/extra.yaml/strings/chain.missing"]
    );
}

#[test]
fn a_font_table_without_a_default_skips_the_whole_table_check() {
    let root = fonts_root(
        "table-no-default",
        "format: 1\nkind: fonts\nfonts:\n  body: fonts/inter.font.yaml\n",
        "  chain.missing: \"\u{2603}\"\n",
    );
    assert!(glyph_warnings(&root).is_empty());
}

const WIDGET_SCENE: &str = "format: 1
seed: 1
entities:
  - name: menu
    components:
      UiList:
        title: Paused (authored)
        title_key: menu.title
        items:
          - text: Resume (authored)
            key: menu.resume
          - text: Plain
          - text: Ammo (authored)
            key: hud.ammo
            args:
              count: \"7\"
          - key: hud.ammo
  - name: wheel
    components:
      UiRadial:
        items:
          - text: AXE
            key: tool.axe
            detail_key: tool.axe.detail
            args:
              count: \"3\"
          - text: Bow
";

fn the_list(engine: &mut Engine) -> (EntityId, UiList) {
    engine
        .world_mut()
        .query_ids::<(&UiList,)>()
        .map(|(id, (list,))| (id, list.clone()))
        .min_by_key(|(id, _)| *id)
        .unwrap()
}

fn the_radial(engine: &mut Engine) -> (EntityId, UiRadial) {
    engine
        .world_mut()
        .query_ids::<(&UiRadial,)>()
        .map(|(id, (radial,))| (id, radial.clone()))
        .min_by_key(|(id, _)| *id)
        .unwrap()
}

fn item_lines(list: &UiList) -> Vec<&str> {
    list.items.iter().map(UiListItem::shown).collect()
}

fn drawn_texts(engine: &Engine, root: &Path) -> Vec<String> {
    extract(
        engine.world(),
        (1920, 1080),
        ludion_assets::AssetRoot::content(root),
    )
    .unwrap()
    .ui
    .iter()
    .filter_map(|instance| match instance {
        UiInstance::Text { text, .. } => Some(text.clone()),
        _ => None,
    })
    .collect()
}

#[test]
fn a_keyed_list_and_radial_resolve_and_follow_the_locale() {
    let (mut engine, _root) = boot("widgets", WIDGET_SCENE);
    tick(&mut engine);
    let (_, list) = the_list(&mut engine);
    assert_eq!(list.title_shown(), "Paused");
    assert_eq!(list.title, "Paused (authored)");
    assert_eq!(
        item_lines(&list),
        ["Resume", "Plain", "Ammo 7", "Ammo {count}"]
    );
    assert_eq!(list.items[0].text, "Resume (authored)");
    assert_eq!(
        reported(&engine, code::STRING_ARG_MISSING),
        ["string_arg:hud.ammo/count"]
    );
    let (_, radial) = the_radial(&mut engine);
    assert_eq!(radial.items[0].shown(), "Axe");
    assert_eq!(radial.items[0].detail_shown(), Some("3 left"));
    assert_eq!(radial.items[1].shown(), "Bow");
    assert_eq!(radial.items[1].detail_shown(), None);

    localization::set_locale(engine.world_mut(), "fr");
    tick(&mut engine);
    let (_, list) = the_list(&mut engine);
    assert_eq!(list.title_shown(), "Pause");
    assert_eq!(
        item_lines(&list),
        ["Reprendre", "Plain", "Munitions 7", "Munitions {count}"]
    );
    let (_, radial) = the_radial(&mut engine);
    assert_eq!(radial.items[0].shown(), "Hache");
    assert_eq!(radial.items[0].detail_shown(), Some("3 restants"));
    // Measured over the French strings: "Munitions {count}" is the widest line.
    let face = ludion_font::FontFace::embedded();
    let widest = ludion_engine::ui::measure_ui_text(face, "Munitions {count}", list.size)[0];
    assert_eq!(ludion_engine::ui::measure_ui_list(face, &list)[0], widest);
}

#[test]
fn widget_keys_fall_back_and_a_cleared_key_restores_the_authored_text() {
    let scene = "format: 1
seed: 1
entities:
  - name: menu
    components:
      UiList:
        title: Title (authored)
        title_key: menu.title
        items:
          - key: hud.only_en
          - text: Gone (authored)
            key: no.such
  - name: wheel
    components:
      UiRadial:
        items:
          - text: AXE
            detail: Sharp
            detail_key: hud.only_en
";
    let (mut engine, _root) = boot("widgets-fallback", scene);
    localization::set_locale(engine.world_mut(), "fr");
    for _ in 0..3 {
        tick(&mut engine);
    }
    let (menu, list) = the_list(&mut engine);
    assert_eq!(item_lines(&list), ["English only", "no.such"]);
    assert_eq!(
        reported(&engine, code::STRING_FELL_BACK),
        ["string_fell_back:fr/hud.only_en"]
    );
    assert_eq!(
        reported(&engine, code::STRING_MISSING),
        ["string_missing:no.such"]
    );
    let (wheel, radial) = the_radial(&mut engine);
    assert_eq!(radial.items[0].shown(), "AXE");
    assert_eq!(radial.items[0].detail_shown(), Some("English only"));

    {
        let world = engine.world_mut();
        let list = world.get_mut::<UiList>(menu).unwrap().unwrap();
        list.title_key = None;
        list.items[1].key = None;
        let radial = world.get_mut::<UiRadial>(wheel).unwrap().unwrap();
        radial.items[0].detail_key = None;
    }
    tick(&mut engine);
    let (_, list) = the_list(&mut engine);
    assert_eq!(list.title_resolved, None);
    assert_eq!(list.title_shown(), "Title (authored)");
    assert_eq!(item_lines(&list), ["English only", "Gone (authored)"]);
    assert_eq!(list.items[1].resolved, None);
    let (_, radial) = the_radial(&mut engine);
    assert_eq!(radial.items[0].detail_resolved, None);
    assert_eq!(radial.items[0].detail_shown(), Some("Sharp"));
}

#[test]
fn a_keyed_widget_without_the_opt_in_draws_its_text_and_warns_once() {
    let list = "format: 1
entities:
  - name: menu
    components:
      UiList:
        items:
          - text: Resume (authored)
            key: menu.resume
";
    let title = "format: 1
entities:
  - name: menu
    components:
      UiList:
        title: Paused (authored)
        title_key: menu.title
        items:
          - text: Plain
";
    let radial = "format: 1
entities:
  - name: wheel
    components:
      UiRadial:
        items:
          - text: AXE (authored)
            detail_key: tool.axe.detail
";
    for (name, scene, drawn) in [
        ("no-opt-in-list", list, "Resume (authored)"),
        ("no-opt-in-title", title, "Paused (authored)"),
        ("no-opt-in-radial", radial, "AXE (authored)"),
    ] {
        let root = fresh_dir(name);
        let mut engine = Engine::builder().project_root(root.path()).build().unwrap();
        engine.load_inline_scene(scene).unwrap();
        for _ in 0..3 {
            tick(&mut engine);
        }
        assert_eq!(drawn_texts(&engine, &root)[0], drawn, "{name}");
        assert_eq!(
            reported(&engine, code::LOCALIZATION_NOT_ENABLED).len(),
            1,
            "{name}"
        );
    }
}

#[test]
fn widget_resolved_strings_are_not_hashed() {
    let (mut engine, _root) = boot("widgets-hash", WIDGET_SCENE);
    tick(&mut engine);
    let resolved = engine.world_hash().unwrap();
    let (menu, _) = the_list(&mut engine);
    let (wheel, _) = the_radial(&mut engine);
    let world = engine.world_mut();
    let list = world.get_mut::<UiList>(menu).unwrap().unwrap();
    list.title_resolved = None;
    for item in &mut list.items {
        item.resolved = None;
    }
    let radial = world.get_mut::<UiRadial>(wheel).unwrap().unwrap();
    for item in &mut radial.items {
        item.resolved = None;
        item.detail_resolved = None;
    }
    assert_eq!(engine.world_hash().unwrap(), resolved);
}

#[test]
fn saving_widgets_under_fr_equals_saving_under_en() {
    let (mut engine, root) = boot("widgets-save", WIDGET_SCENE);
    tick(&mut engine);
    let en = saved(&mut engine, &root, "out_en.yaml");
    localization::set_locale(engine.world_mut(), "fr");
    tick(&mut engine);
    let fr = saved(&mut engine, &root, "out_fr.yaml");
    assert_eq!(en, fr);
    assert!(
        en.contains("title_key: menu.title") && en.contains("detail_key: tool.axe.detail"),
        "{en}"
    );
    assert!(en.contains("Resume (authored)"), "{en}");
    assert!(!fr.contains("Reprendre") && !fr.contains("Hache"), "{fr}");
}

#[test]
fn unkeyed_widgets_hash_the_same_with_and_without_localization() {
    let scene = "format: 1
seed: 1
entities:
  - name: menu
    components:
      UiList:
        title: Shop
        items:
          - text: Buy
  - name: wheel
    components:
      UiRadial:
        items:
          - text: AXE
            detail: x3
";
    let root = fresh_dir("widgets-unkeyed");
    let mut plain = Engine::builder().project_root(root.path()).build().unwrap();
    plain.load_inline_scene(scene).unwrap();
    let mut localized = game(&root).build().unwrap();
    localized.load_inline_scene(scene).unwrap();
    for _ in 0..3 {
        tick(&mut plain);
        tick(&mut localized);
    }
    assert_eq!(plain.world_hash().unwrap(), localized.world_hash().unwrap());
}

#[test]
fn extract_draws_the_resolved_widget_strings() {
    let (mut engine, root) = boot("widgets-extract", WIDGET_SCENE);
    localization::set_locale(engine.world_mut(), "fr");
    tick(&mut engine);
    let drawn = drawn_texts(&engine, &root);
    for want in [
        "Pause",
        "Reprendre",
        "Plain",
        "Munitions 7",
        "Hache",
        "3 restants",
        "Bow",
    ] {
        assert!(drawn.iter().any(|text| text == want), "{want}: {drawn:?}");
    }
    assert!(
        !drawn.iter().any(|text| text.contains("authored")),
        "{drawn:?}"
    );
}

/// A game that writes its rebuilt items only when they differ leaves resolved ones alone.
#[test]
fn rebuilt_items_compare_equal_after_resolution() {
    let (mut engine, _root) = boot("widgets-rebuild", WIDGET_SCENE);
    let (_, authored) = the_list(&mut engine);
    let (_, authored_wheel) = the_radial(&mut engine);
    let new_items: Vec<UiListItem> = authored
        .items
        .iter()
        .map(|item| UiListItem {
            resolved: None,
            ..item.clone()
        })
        .collect();
    let new_wheel: Vec<UiRadialItem> = authored_wheel
        .items
        .iter()
        .map(|item| UiRadialItem {
            resolved: None,
            detail_resolved: None,
            ..item.clone()
        })
        .collect();
    tick(&mut engine);
    let (_, list) = the_list(&mut engine);
    assert!(list.items[0].resolved.is_some());
    assert!(list.items == new_items);
    let (_, radial) = the_radial(&mut engine);
    assert!(radial.items[0].resolved.is_some());
    assert!(radial.items == new_wheel);
}

const TOOLTIP_SCENE: &str = "format: 1
seed: 1
entities:
  - name: tip
    components:
      UiRect: {}
      UiTooltip:
        text: Tip (authored)
        key: hud.start
";

fn the_tooltip(engine: &mut Engine) -> (EntityId, UiTooltip) {
    let id = engine
        .world_mut()
        .query_ids::<(&UiTooltip,)>()
        .map(|(id, _)| id)
        .min()
        .unwrap();
    (
        id,
        engine
            .world()
            .get::<UiTooltip>(id)
            .unwrap()
            .unwrap()
            .clone(),
    )
}

#[test]
fn a_keyed_tooltip_resolves_follows_the_locale_and_falls_back() {
    let (mut engine, _root) = boot("tooltip-resolve", TOOLTIP_SCENE);
    tick(&mut engine);
    let (id, tip) = the_tooltip(&mut engine);
    assert_eq!(tip.shown(), "Start game");
    assert_eq!(tip.text, "Tip (authored)");

    localization::set_locale(engine.world_mut(), "fr");
    tick(&mut engine);
    assert_eq!(the_tooltip(&mut engine).1.shown(), "Demarrer le jeu");

    engine
        .world_mut()
        .get_mut::<UiTooltip>(id)
        .unwrap()
        .unwrap()
        .key = Some("hud.only_en".into());
    tick(&mut engine);
    assert_eq!(the_tooltip(&mut engine).1.shown(), "English only");
    assert_eq!(
        reported(&engine, code::STRING_FELL_BACK),
        ["string_fell_back:fr/hud.only_en"]
    );
}

#[test]
fn text_args_fill_a_tooltip_alone_and_beside_a_text() {
    let scene = "format: 1
seed: 1
entities:
  - name: alone
    components:
      UiRect: {}
      UiTooltip:
        key: hud.ammo
  - name: both
    components:
      UiText:
        key: hud.ammo
      UiTooltip:
        key: tool.axe.detail
";
    let (mut engine, _root) = boot("tooltip-args", scene);
    let mut ids: Vec<EntityId> = engine
        .world_mut()
        .query_ids::<(&UiTooltip,)>()
        .map(|(id, _)| id)
        .collect();
    ids.sort();
    let world = engine.world_mut();
    assert!(localization::set_text_args(
        world,
        ids[0],
        &[("count", "3")]
    ));
    assert!(localization::set_text_args(
        world,
        ids[1],
        &[("count", "7")]
    ));
    tick(&mut engine);
    let shown = |engine: &Engine, id| {
        let tip = engine.world().get::<UiTooltip>(id).unwrap().unwrap();
        tip.shown().to_string()
    };
    assert_eq!(shown(&engine, ids[0]), "Ammo 3");
    assert_eq!(shown(&engine, ids[1]), "7 left");
    assert_eq!(the_ui_text(&mut engine).shown(), "Ammo 7");
}

#[test]
fn a_missing_tooltip_key_shows_nothing_and_a_text_still_shows_the_key() {
    let scene = "format: 1
seed: 1
entities:
  - name: a
    components:
      UiRect: {}
      UiTooltip:
        text: Tip (authored)
        key: no.such
  - name: b
    components:
      UiText:
        key: no.such
";
    let (mut engine, _root) = boot("tooltip-missing", scene);
    for _ in 0..3 {
        tick(&mut engine);
    }
    assert_eq!(the_tooltip(&mut engine).1.shown(), "");
    assert_eq!(the_ui_text(&mut engine).shown(), "no.such");
    assert_eq!(
        reported(&engine, code::STRING_MISSING),
        ["string_missing:no.such"]
    );
}

#[test]
fn a_hot_reload_adding_the_key_brings_the_tooltip_text() {
    let scene = TOOLTIP_SCENE.replace("hud.start", "hud.new");
    let (mut engine, root) = boot("tooltip-reload", &scene);
    tick(&mut engine);
    assert_eq!(the_tooltip(&mut engine).1.shown(), "");
    write(
        &root,
        "strings/en.yaml",
        &format!("{STRINGS_EN}  hud.new: Fresh\n"),
    );
    engine
        .execute(Command::AssetReload(AssetReloadParams {
            path: Some("strings/en.yaml".to_string()),
        }))
        .unwrap();
    tick(&mut engine);
    assert_eq!(the_tooltip(&mut engine).1.shown(), "Fresh");
}

#[test]
fn clearing_a_tooltip_key_brings_the_authored_text_back() {
    let (mut engine, _root) = boot("tooltip-clear", TOOLTIP_SCENE);
    tick(&mut engine);
    let (id, _) = the_tooltip(&mut engine);
    engine
        .world_mut()
        .get_mut::<UiTooltip>(id)
        .unwrap()
        .unwrap()
        .key = None;
    tick(&mut engine);
    let (_, tip) = the_tooltip(&mut engine);
    assert_eq!(tip.resolved, None);
    assert_eq!(tip.shown(), "Tip (authored)");
}

#[test]
fn a_keyed_tooltip_without_the_opt_in_shows_its_text_and_warns_once() {
    let root = fresh_dir("tooltip-no-opt-in");
    let mut engine = Engine::builder().project_root(root.path()).build().unwrap();
    engine.load_inline_scene(TOOLTIP_SCENE).unwrap();
    for _ in 0..3 {
        tick(&mut engine);
    }
    let (_, tip) = the_tooltip(&mut engine);
    assert_eq!(tip.resolved, None);
    assert_eq!(tip.shown(), "Tip (authored)");
    assert_eq!(reported(&engine, code::LOCALIZATION_NOT_ENABLED).len(), 1);
}

#[test]
fn a_restore_resolves_a_tooltip_before_the_first_tick() {
    let (mut engine, _root) = boot("tooltip-restore", TOOLTIP_SCENE);
    tick(&mut engine);
    localization::set_locale(engine.world_mut(), "fr");
    tick(&mut engine);
    let snapshot = snapshot_of(&mut engine);
    localization::set_locale(engine.world_mut(), "en");
    tick(&mut engine);
    restore(&mut engine, snapshot);
    assert_eq!(the_tooltip(&mut engine).1.shown(), "Demarrer le jeu");
}

#[test]
fn a_resolved_tooltip_is_not_hashed() {
    let (mut engine, _root) = boot("tooltip-hash", TOOLTIP_SCENE);
    tick(&mut engine);
    let resolved = engine.world_hash().unwrap();
    let (id, tip) = the_tooltip(&mut engine);
    assert!(tip.resolved.is_some());
    engine
        .world_mut()
        .get_mut::<UiTooltip>(id)
        .unwrap()
        .unwrap()
        .resolved = None;
    assert_eq!(engine.world_hash().unwrap(), resolved);
    tick(&mut engine);
    assert_eq!(the_tooltip(&mut engine).1.shown(), "Start game");
    let settled = engine.world_hash().unwrap();
    for _ in 0..3 {
        tick(&mut engine);
    }
    assert_eq!(engine.world_hash().unwrap(), settled);
}

/// No keyed text anywhere in the scene, so only what a test spawns looks strings up.
const CAMERA_SCENE: &str = "format: 1
seed: 1
entities:
  - name: cam
    components:
      Transform: {}
      Camera: {}
";

/// What [`drive`] does before it steps the tooltip of `cursor`.
struct Drive {
    cursor: EntityId,
    element: EntityId,
    /// The key the element's tooltip is replaced whole with on a tick, if it is replaced.
    replace: fn(u64) -> Option<&'static str>,
    ticks: u64,
    results: Vec<UiTooltipResult>,
}

fn keyed(key: &str) -> UiTooltip {
    UiTooltip {
        key: Some(key.into()),
        ..UiTooltip::default()
    }
}

/// Spawns what a tooltip needs: a button with `tooltip`, and a cursor showing it at once.
fn hovered(
    world: &mut World,
    new: fn(&mut World) -> EntityId,
    tooltip: UiTooltip,
) -> (EntityId, EntityId) {
    let element = new(world);
    let rect = UiRect {
        size: [40.0, 40.0],
        ..UiRect::default()
    };
    world.insert(element, rect).unwrap();
    world.insert(element, tooltip).unwrap();
    let cursor = new(world);
    let view = UiTooltipView {
        delay: 0.0,
        next_delay: 0.0,
        ..UiTooltipView::default()
    };
    world.insert(cursor, view).unwrap();
    let pointer = UiPointerState {
        hovered: Some(element),
        ..UiPointerState::default()
    };
    world.insert(cursor, pointer).unwrap();
    (element, cursor)
}

/// Replaces the tooltip, then steps it: a game system after `localize_text`.
fn drive(world: &mut World, ctx: &SystemCtx) {
    let Some(drive) = world.resource_mut::<Drive>() else {
        return;
    };
    drive.ticks += 1;
    let (cursor, element, key) = (drive.cursor, drive.element, (drive.replace)(drive.ticks));
    if let Some(key) = key {
        world.insert(element, keyed(key)).unwrap();
    }
    let result = ui_tooltip_step(world, cursor, ctx.time);
    world.resource_mut::<Drive>().unwrap().results.push(result);
}

fn driven(name: &str, replace: fn(u64) -> Option<&'static str>) -> (Scratched<Engine>, PathBuf) {
    let root = root_with_tables(name);
    let mut engine = game(&root).system("drive", drive).build().unwrap();
    engine.load_inline_scene(CAMERA_SCENE).unwrap();
    let world = engine.world_mut();
    let (element, cursor) = hovered(world, World::spawn, keyed("hud.start"));
    world.insert_resource(Drive {
        cursor,
        element,
        replace,
        ticks: 0,
        results: Vec::new(),
    });
    let path = root.path().to_path_buf();
    (root.holding(engine), path)
}

/// Runs six ticks, asserting that the tooltip stays up and that each tick draws `text(tick)`;
/// returns the hash after each.
fn stays_up(engine: &mut Engine, root: &Path, text: fn(u64) -> &'static str) -> Vec<u64> {
    let element = engine.world().resource::<Drive>().unwrap().element;
    let hashes = (1..=6)
        .map(|tick| {
            engine.advance_live();
            assert_eq!(drawn_texts(engine, root), [text(tick)], "tick {tick}");
            engine.world_hash().unwrap().as_u64()
        })
        .collect();
    let results = &engine.world().resource::<Drive>().unwrap().results;
    for (at, result) in results.iter().enumerate() {
        assert_eq!(result.source, Some(element), "tick {}", at + 1);
        assert_eq!(result.changed, at == 0, "tick {}", at + 1);
    }
    hashes
}

#[test]
fn a_shown_keyed_tooltip_replaced_whole_once_stays_up() {
    let (mut engine, root) = driven("tooltip-once", |tick| (tick == 3).then_some("hud.start"));
    stays_up(&mut engine, &root, |_| "Start game");
}

#[test]
fn a_keyed_tooltip_replaced_every_tick_stays_up_and_hashes_as_one_left_alone() {
    let (mut engine, root) = driven("tooltip-every", |_| Some("hud.start"));
    let replaced = stays_up(&mut engine, &root, |_| "Start game");
    let (mut left, root) = driven("tooltip-left", |_| None);
    assert_eq!(stays_up(&mut left, &root, |_| "Start game"), replaced);
    assert!(replaced.windows(2).all(|pair| pair[0] == pair[1]));
}

#[test]
fn a_shown_tooltip_replaced_with_another_key_changes_in_place() {
    let (mut engine, root) = driven("tooltip-other", |tick| (tick == 3).then_some("hud.only_en"));
    stays_up(&mut engine, &root, |tick| {
        if tick < 3 {
            "Start game"
        } else {
            "English only"
        }
    });
}

#[test]
fn a_replaced_tooltip_with_a_key_in_no_locale_shows_nothing_and_warns_once() {
    let (mut engine, root) = driven("tooltip-unknown", |_| Some("no.such"));
    for _ in 0..4 {
        engine.advance_live();
        assert!(drawn_texts(&engine, &root).is_empty());
    }
    assert_eq!(
        reported(&engine, code::STRING_MISSING),
        ["string_missing:no.such"]
    );
}

/// Spawns a keyed presentation tooltip on its first run, then steps it.
fn present(world: &mut World, ctx: &SystemCtx) {
    let found = world
        .query_ids::<(&UiTooltipView,)>()
        .map(|(id, _)| id)
        .next();
    let cursor = match found {
        Some(cursor) => cursor,
        None => hovered(world, World::spawn_presentation, keyed("hud.start")).1,
    };
    ui_tooltip_step(world, cursor, ctx.time);
}

/// The sim looks a string up from tick 3 on and keeps it in hashed state.
fn sim_reads(world: &mut World, _ctx: &SystemCtx) {
    let ticks = world.resource::<SimTicks>().map_or(0, |t| t.0) + 1;
    world.insert_resource(SimTicks(ticks));
    if ticks >= 3 {
        let text = localization::text(world, "hud.start");
        let ids: Vec<EntityId> = world.query_ids::<(&UiText,)>().map(|(id, _)| id).collect();
        for id in ids {
            world.get_mut::<UiText>(id).unwrap().unwrap().text = text.clone();
        }
    }
}

struct SimTicks(u64);

#[test]
fn a_presentation_tooltip_spawned_in_play_shows_its_string_and_follows_the_locale() {
    let root = root_with_tables("tooltip-presentation");
    let mut engine = game(&root)
        .presentation_system("present", present)
        .build()
        .unwrap();
    engine.load_inline_scene(CAMERA_SCENE).unwrap();
    for _ in 0..2 {
        engine.advance_live();
        assert_eq!(drawn_texts(&engine, &root), ["Start game"]);
    }
    localization::set_locale(engine.world_mut(), "fr");
    engine.advance_live();
    assert_eq!(drawn_texts(&engine, &root), ["Demarrer le jeu"]);
}

/// The first lookup of the session, which builds the string index, is a presentation system's: the
/// sim then reads the same string and hashes as it does without that system.
#[test]
fn a_presentation_lookup_changes_no_sim_result_or_hash() {
    let run = |name: &str, presented: bool| {
        let root = root_with_tables(name);
        let mut builder = game(&root).system("reads", sim_reads);
        if presented {
            builder = builder.presentation_system("present", present);
        }
        let mut engine = builder.build().unwrap();
        engine.load_inline_scene(CAMERA_SCENE).unwrap();
        let label = engine.world_mut().spawn();
        engine.world_mut().insert(label, UiText::default()).unwrap();
        let hashes: Vec<u64> = (0..5)
            .map(|_| {
                engine.advance_live();
                engine.world_hash().unwrap().as_u64()
            })
            .collect();
        (hashes, the_ui_text(&mut engine).text)
    };
    let without = run("tooltip-sim-alone", false);
    assert_eq!(without.1, "Start game");
    assert_eq!(run("tooltip-sim-presented", true), without);
}
