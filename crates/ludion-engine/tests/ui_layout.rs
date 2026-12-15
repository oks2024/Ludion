//! `UiLayout` in `check-scene` (`Plan/ui-panels.md` L7): a layout without a `UiGroup` is `L1617`, a
//! grid of zero columns is `L1623`.

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;

/// Every diagnostic `check-scene` reports for `components` on one entity, from the scene parse or the
/// engine pass.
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
fn a_layout_without_a_group_is_l1617() {
    let out = diagnostics("      UiLayout:\n        direction: row\n");
    assert_eq!(
        found(&out),
        [("L1617", "/entities/0/components/UiLayout".to_string())]
    );
    assert_eq!(out[0].code, code::UI_GROUP_IGNORED);
    assert!(out[0].message.contains("UiLayout"), "{}", out[0].message);
}

#[test]
fn a_layout_on_a_group_is_clean() {
    let out = diagnostics(
        "      UiGroup:\n        size:\n          - 300.0\n          - 200.0\n        clip: rect\n      UiLayout:\n        direction: grid\n        columns: 3\n        gap: 8.0\n        padding: 12.0\n        fit: height\n        scroll: 40.0\n",
    );
    assert!(out.is_empty(), "{:?}", found(&out));
}

#[test]
fn a_grid_of_zero_columns_is_l1623() {
    let out = diagnostics(
        "      UiGroup: {}\n      UiLayout:\n        direction: grid\n        columns: 0\n",
    );
    assert_eq!(
        found(&out),
        [(
            "L1623",
            "/entities/0/components/UiLayout/columns".to_string()
        )]
    );
}

const SPANNED: &str = "      UiSpan:\n        x:\n          - 24.0\n          - 320.0\n";

#[test]
fn a_span_without_a_group_is_l1617() {
    let out = diagnostics(SPANNED);
    assert_eq!(
        found(&out),
        [("L1617", "/entities/0/components/UiSpan".to_string())]
    );
}

#[test]
fn a_span_on_a_group_is_clean_and_a_fit_on_the_same_axis_is_l1617() {
    let out = diagnostics(&format!("      UiGroup: {{}}\n{SPANNED}"));
    assert!(out.is_empty(), "{:?}", found(&out));
    let out = diagnostics(&format!(
        "      UiGroup: {{}}\n      UiLayout:\n        fit: height\n{SPANNED}"
    ));
    assert!(out.is_empty(), "{:?}", found(&out));
    let out = diagnostics(&format!(
        "      UiGroup: {{}}\n      UiLayout:\n        fit: both\n{SPANNED}"
    ));
    assert_eq!(
        found(&out),
        [("L1617", "/entities/0/components/UiLayout/fit".to_string())]
    );
    assert!(out[0].message.contains("on x"), "{}", out[0].message);
}

#[test]
fn a_span_on_a_laid_out_child_is_l1617() {
    let out = diagnostics(&format!(
        "      UiGroup: {{}}\n      UiLayout: {{}}\n  - components:\n      UiGroup:\n        group:\n          index: 0\n          generation: 0\n{SPANNED}"
    ));
    assert_eq!(
        found(&out),
        [("L1617", "/entities/1/components/UiSpan".to_string())]
    );
    assert!(out[0].message.contains("slot"), "{}", out[0].message);
}

#[test]
fn a_negative_grow_is_l1623() {
    let out = diagnostics("      UiSlot:\n        grow: -1.0\n");
    assert_eq!(
        found(&out),
        [("L1623", "/entities/0/components/UiSlot/grow".to_string())]
    );
}

// --- extract and `ui_hit` (`Plan/ui-panels.md` L3–L6) ---

use ludion_components::ui::{UiClipShape, UiGroup};
use ludion_core::ids::EntityId;
use ludion_core::time::{SimTime, TickRate};
use ludion_engine::components::{
    Anchor, UiLayout, UiLayoutDirection, UiLayoutFit, UiRect, UiShape, UiShapeType, UiText,
};
use ludion_engine::ui::ui_hit;
use ludion_engine::{Engine, extract_at};
use ludion_renderer::{QualityParams, UiClip, UiClipBox, UiInstance};

const SCENE: &str = "\
format: 1
seed: 3
entities:
  - name: cam
    components:
      Transform:
        translation:
          - 0.0
          - 0.0
          - 10.0
      Camera: {}
";

fn engine() -> Engine {
    let mut engine = Engine::builder().build().expect("the game builds");
    engine.load_inline_scene(SCENE).expect("the scene loads");
    engine
}

fn spawn<C: ludion_ecs::Component>(engine: &mut Engine, component: C) -> EntityId {
    let id = engine.world_mut().spawn_presentation();
    engine.world_mut().insert(id, component).unwrap();
    id
}

fn add<C: ludion_ecs::Component>(engine: &mut Engine, id: EntityId, component: C) {
    engine.world_mut().insert(id, component).unwrap();
}

fn now() -> SimTime {
    SimTime::from_ticks(0, TickRate::DEFAULT)
}

fn ui_at(engine: &Engine, viewport: (u32, u32)) -> Vec<UiInstance> {
    extract_at(
        engine.world(),
        viewport,
        ludion_assets::AssetRoot::content(engine.project_root()),
        now(),
        QualityParams::FULL.particle_density,
    )
    .expect("extracts")
    .ui
}

/// Every drawn rect's `(rect_px, clip)`, in draw order.
fn rects(ui: &[UiInstance]) -> Vec<([f32; 4], UiClip)> {
    ui.iter()
        .filter_map(|instance| match instance {
            UiInstance::Rect { rect_px, clip, .. } => Some((*rect_px, *clip)),
            _ => None,
        })
        .collect()
}

fn hit(engine: &Engine, id: EntityId, viewport: (u32, u32), at: [f32; 2]) -> bool {
    ui_hit(engine.world(), id, viewport, at, now())
}

fn group(anchor: Anchor, offset: [f32; 2], parent: Option<EntityId>) -> UiGroup {
    UiGroup {
        anchor,
        offset,
        group: parent,
        ..UiGroup::default()
    }
}

fn laid(direction: UiLayoutDirection, gap: f32, padding: f32, fit: UiLayoutFit) -> UiLayout {
    UiLayout {
        direction,
        gap,
        padding,
        fit,
        ..UiLayout::default()
    }
}

fn rect(size: [f32; 2], parent: EntityId) -> UiRect {
    UiRect {
        size,
        group: Some(parent),
        ..UiRect::default()
    }
}

fn backdrop(parent: EntityId) -> UiRect {
    UiRect {
        fill_group: true,
        group: Some(parent),
        ..UiRect::default()
    }
}

/// The `[x, y, w, h]` of every drawn rect, in draw order: `(order, EntityId)`, so spawn order here.
fn boxes(ui: &[UiInstance]) -> Vec<[f32; 4]> {
    rects(ui).into_iter().map(|(rect, _)| rect).collect()
}

const WIDE: (u32, u32) = (2520, 1080);
const HD: (u32, u32) = (1920, 1080);

/// A 24-card grid at the top left and a five-button order menu at the bottom right.
struct Panels {
    backdrops: Vec<EntityId>,
    buttons: Vec<EntityId>,
}

fn panels(engine: &mut Engine) -> Panels {
    let grid = spawn(engine, group(Anchor::TopLeft, [24.0, 24.0], None));
    add(
        engine,
        grid,
        UiLayout {
            columns: 6,
            ..laid(UiLayoutDirection::Grid, 8.0, 12.0, UiLayoutFit::Both)
        },
    );
    let backdrops = (0..24)
        .map(|_| {
            let card = spawn(
                engine,
                UiGroup {
                    size: [140.0, 180.0],
                    ..group(Anchor::TopLeft, [0.0, 0.0], Some(grid))
                },
            );
            spawn(engine, backdrop(card))
        })
        .collect();
    let menu = spawn(engine, group(Anchor::BottomRight, [-24.0, -24.0], None));
    add(
        engine,
        menu,
        laid(UiLayoutDirection::Column, 4.0, 12.0, UiLayoutFit::Both),
    );
    let buttons = (0..5)
        .map(|_| spawn(engine, rect([280.0, 48.0], menu)))
        .collect();
    Panels { backdrops, buttons }
}

#[test]
fn a_card_grid_and_an_order_menu_draw_and_hit_in_their_slots_at_16_9_and_21_9() {
    let mut engine = engine();
    let p = panels(&mut engine);
    for (viewport, button_x) in [(HD, 1604.0), (WIDE, 2204.0)] {
        let drawn = boxes(&ui_at(&engine, viewport));
        assert_eq!(drawn.len(), 29, "{viewport:?}");
        assert_eq!(drawn[0], [36.0, 36.0, 140.0, 180.0], "{viewport:?}");
        assert_eq!(drawn[23], [776.0, 600.0, 140.0, 180.0], "{viewport:?}");
        assert_eq!(drawn[28], [button_x, 996.0, 280.0, 48.0], "{viewport:?}");

        assert!(hit(&engine, p.backdrops[23], viewport, [846.0, 690.0]));
        assert!(!hit(&engine, p.backdrops[23], viewport, [772.0, 690.0]));
        assert!(!hit(&engine, p.backdrops[22], viewport, [772.0, 690.0]));
        assert!(hit(
            &engine,
            p.buttons[4],
            viewport,
            [button_x + 140.0, 1020.0]
        ));
        assert!(!hit(
            &engine,
            p.buttons[3],
            viewport,
            [button_x + 140.0, 1020.0]
        ));
    }
}

#[test]
fn a_fitted_group_pins_its_box_and_a_child_anchors_inside_its_slot() {
    let mut engine = engine();
    let g = spawn(&mut engine, group(Anchor::Center, [0.0, 0.0], None));
    add(
        &mut engine,
        g,
        laid(UiLayoutDirection::Column, 0.0, 10.0, UiLayoutFit::Both),
    );
    spawn(&mut engine, backdrop(g));
    spawn(&mut engine, rect([100.0, 20.0], g));
    spawn(
        &mut engine,
        UiRect {
            anchor: Anchor::TopRight,
            ..rect([60.0, 20.0], g)
        },
    );
    assert_eq!(
        boxes(&ui_at(&engine, HD)),
        [
            [900.0, 510.0, 120.0, 60.0],
            [910.0, 520.0, 100.0, 20.0],
            [950.0, 540.0, 60.0, 20.0]
        ]
    );
}

fn scrolled_list(engine: &mut Engine, clip: UiClipShape) -> (EntityId, Vec<EntityId>) {
    let g = spawn(
        engine,
        UiGroup {
            size: [300.0, 200.0],
            clip,
            ..group(Anchor::TopLeft, [0.0, 0.0], None)
        },
    );
    add(
        engine,
        g,
        UiLayout {
            scroll: 100.0,
            ..laid(UiLayoutDirection::Column, 10.0, 10.0, UiLayoutFit::None)
        },
    );
    let rows = (0..10)
        .map(|_| spawn(engine, rect([280.0, 40.0], g)))
        .collect();
    (g, rows)
}

#[test]
fn a_scrolled_clipping_group_draws_and_hits_only_the_slots_in_view() {
    let mut engine = engine();
    let (g, rows) = scrolled_list(&mut engine, UiClipShape::Rect);
    let clip = UiClip {
        boxes: [
            Some(UiClipBox {
                rect_px: [0.0, 0.0, 300.0, 200.0],
                radius_px: 0.0,
                radians: 0.0,
            }),
            None,
        ],
    };
    assert_eq!(
        rects(&ui_at(&engine, HD)),
        [10.0, 60.0, 110.0, 160.0].map(|y| ([10.0, y, 280.0, 40.0], clip))
    );
    assert!(hit(&engine, rows[2], HD, [150.0, 30.0]));
    for at in [[150.0, 30.0], [150.0, -70.0], [150.0, 10.0]] {
        assert!(!hit(&engine, rows[0], HD, at), "{at:?}");
    }

    let mut open = engine.world().get::<UiGroup>(g).unwrap().unwrap().clone();
    open.clip = UiClipShape::None;
    add(&mut engine, g, open);
    let drawn = boxes(&ui_at(&engine, HD));
    assert_eq!(drawn.len(), 10);
    assert_eq!(drawn[0], [10.0, -90.0, 280.0, 40.0]);
    assert_eq!(drawn[9], [10.0, 360.0, 280.0, 40.0]);
}

#[test]
fn nested_fitted_groups_size_deepest_first() {
    let mut engine = engine();
    let outer = spawn(&mut engine, group(Anchor::TopLeft, [100.0, 100.0], None));
    add(
        &mut engine,
        outer,
        laid(UiLayoutDirection::Row, 4.0, 0.0, UiLayoutFit::Both),
    );
    spawn(&mut engine, backdrop(outer));
    for _ in 0..2 {
        let inner = spawn(&mut engine, group(Anchor::TopLeft, [0.0, 0.0], Some(outer)));
        add(
            &mut engine,
            inner,
            laid(UiLayoutDirection::Column, 0.0, 0.0, UiLayoutFit::Both),
        );
        spawn(&mut engine, backdrop(inner));
        spawn(&mut engine, rect([50.0, 10.0], inner));
        spawn(&mut engine, rect([50.0, 10.0], inner));
    }
    assert_eq!(
        boxes(&ui_at(&engine, HD)),
        [
            [100.0, 100.0, 104.0, 20.0],
            [100.0, 100.0, 50.0, 20.0],
            [100.0, 100.0, 50.0, 10.0],
            [100.0, 110.0, 50.0, 10.0],
            [154.0, 100.0, 50.0, 20.0],
            [154.0, 100.0, 50.0, 10.0],
            [154.0, 110.0, 50.0, 10.0]
        ]
    );
}

#[test]
fn children_that_draw_nothing_take_no_slot_and_order_is_ascending_entity_id() {
    let mut engine = engine();
    let g = spawn(&mut engine, group(Anchor::TopLeft, [0.0, 0.0], None));
    add(
        &mut engine,
        g,
        laid(UiLayoutDirection::Column, 5.0, 0.0, UiLayoutFit::Both),
    );
    let first = spawn(&mut engine, rect([10.0, 10.0], g));
    let hidden = spawn(
        &mut engine,
        UiGroup {
            visible: false,
            size: [40.0, 40.0],
            ..group(Anchor::TopLeft, [0.0, 0.0], Some(g))
        },
    );
    spawn(&mut engine, rect([40.0, 40.0], hidden));
    spawn(
        &mut engine,
        UiText {
            text: String::new(),
            size: 24.0,
            group: Some(g),
            ..UiText::default()
        },
    );
    let gone = spawn(&mut engine, rect([30.0, 30.0], g));
    engine.world_mut().despawn(gone).unwrap();
    let second = spawn(&mut engine, rect([20.0, 10.0], g));
    let third = spawn(&mut engine, rect([20.0, 10.0], g));
    assert!(first < second && second < third);
    assert_eq!(
        boxes(&ui_at(&engine, HD)),
        [
            [0.0, 0.0, 10.0, 10.0],
            [0.0, 15.0, 20.0, 10.0],
            [0.0, 30.0, 20.0, 10.0]
        ]
    );
}

#[test]
fn fill_group_rects_and_shapes_stay_on_the_group_box_and_texts_are_measured() {
    let scene = |layout: bool| {
        let mut engine = engine();
        let g = spawn(
            &mut engine,
            UiGroup {
                size: [200.0, 200.0],
                ..group(Anchor::TopLeft, [100.0, 100.0], None)
            },
        );
        if layout {
            add(
                &mut engine,
                g,
                laid(UiLayoutDirection::Column, 0.0, 20.0, UiLayoutFit::None),
            );
        }
        spawn(&mut engine, backdrop(g));
        spawn(&mut engine, rect([50.0, 50.0], g));
        spawn(
            &mut engine,
            UiShape {
                anchor: Anchor::BottomRight,
                offset: [-16.0, -16.0],
                group: Some(g),
                shape: UiShapeType::Circle { radius: 16.0 },
                fill: Some([1.0, 1.0, 1.0, 1.0]),
                ..UiShape::default()
            },
        );
        ui_at(&engine, HD)
    };
    let shapes = |ui: &[UiInstance]| -> Vec<UiInstance> {
        ui.iter()
            .filter(|instance| matches!(instance, UiInstance::Shape { .. }))
            .cloned()
            .collect()
    };
    let (laid_out, plain) = (scene(true), scene(false));
    assert_eq!(boxes(&laid_out)[0], [100.0, 100.0, 200.0, 200.0]);
    assert_eq!(boxes(&laid_out)[1], [120.0, 120.0, 50.0, 50.0]);
    assert_eq!(boxes(&plain)[1], [100.0, 100.0, 50.0, 50.0]);
    assert!(!shapes(&plain).is_empty());
    assert_eq!(shapes(&laid_out), shapes(&plain));

    let mut engine = engine();
    let g = spawn(&mut engine, group(Anchor::TopLeft, [0.0, 0.0], None));
    add(
        &mut engine,
        g,
        laid(UiLayoutDirection::Column, 0.0, 0.0, UiLayoutFit::Both),
    );
    spawn(&mut engine, backdrop(g));
    for text in ["AB", "ABCD"] {
        spawn(
            &mut engine,
            UiText {
                text: text.to_string(),
                size: 24.0,
                group: Some(g),
                ..UiText::default()
            },
        );
    }
    let ui = ui_at(&engine, HD);
    assert_eq!(boxes(&ui), [[0.0, 0.0, 96.0, 48.0]]);
    let tops: Vec<f32> = ui
        .iter()
        .filter_map(|instance| match instance {
            UiInstance::Text { quads, .. } => {
                Some(quads.iter().fold(f32::INFINITY, |top, q| top.min(q.pos[1])))
            }
            _ => None,
        })
        .collect();
    assert_eq!(tops, [0.0, 24.0]);
}

#[test]
fn without_a_layout_on_the_group_nothing_moves() {
    let mut engine = engine();
    let g = spawn(
        &mut engine,
        UiGroup {
            size: [300.0, 200.0],
            clip: UiClipShape::Rect,
            ..group(Anchor::Center, [10.0, -20.0], None)
        },
    );
    spawn(&mut engine, backdrop(g));
    spawn(&mut engine, rect([100.0, 20.0], g));
    spawn(
        &mut engine,
        UiText {
            text: "HELLO".to_string(),
            size: 24.0,
            anchor: Anchor::BottomRight,
            group: Some(g),
            ..UiText::default()
        },
    );
    let before = ui_at(&engine, HD);

    let other = spawn(&mut engine, group(Anchor::TopLeft, [0.0, 0.0], None));
    add(
        &mut engine,
        other,
        laid(UiLayoutDirection::Grid, 4.0, 4.0, UiLayoutFit::None),
    );
    assert_eq!(ui_at(&engine, HD), before);

    add(&mut engine, g, UiLayout::default());
    assert_ne!(ui_at(&engine, HD), before);
    engine.world_mut().remove::<UiLayout>(g).unwrap();
    assert_eq!(ui_at(&engine, HD), before);
}

/// A project with the gallery's Inter face as `body`, as `font_draw.rs` builds one.
fn font_project() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("ludion-ui-layout-fonts-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("fonts")).unwrap();
    let gallery =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/gallery/fonts");
    for file in ["inter.font.yaml", "inter.png"] {
        std::fs::copy(gallery.join(file), dir.join("fonts").join(file)).unwrap();
    }
    std::fs::write(
        dir.join("fonts.yaml"),
        "format: 1\nkind: fonts\nfonts:\n  body: fonts/inter.font.yaml\n",
    )
    .unwrap();
    dir
}

#[test]
fn a_text_child_is_measured_with_the_face_extract_draws_it_in() {
    let dir = font_project();
    let mut engine = engine();
    let g = spawn(&mut engine, group(Anchor::TopLeft, [0.0, 0.0], None));
    add(
        &mut engine,
        g,
        laid(UiLayoutDirection::Column, 0.0, 0.0, UiLayoutFit::Both),
    );
    spawn(&mut engine, backdrop(g));
    let text = |words: &str| UiText {
        text: words.to_string(),
        size: 48.0,
        font: Some("body".to_string()),
        group: Some(g),
        ..UiText::default()
    };
    for words in ["Hamburg", "Wi"] {
        spawn(&mut engine, text(words));
    }
    // Without the engine's library resource, extract loads the fonts from the root it is given.
    engine
        .world_mut()
        .remove_resource::<ludion_engine::FontLibrary>();
    let ui = extract_at(
        engine.world(),
        HD,
        ludion_assets::AssetRoot::content(&dir),
        now(),
        QualityParams::FULL.particle_density,
    )
    .expect("extracts")
    .ui;

    let library = ludion_engine::FontLibrary::load(ludion_assets::AssetRoot::content(&dir));
    let block = |words: &str| {
        let r =
            ludion_engine::ui::resolve_ui_text(library.face(Some("body"), None), &text(words), HD);
        [r[2], r[3]]
    };
    let (first, second) = (block("Hamburg"), block("Wi"));
    let embedded = ludion_engine::ui::resolve_ui_text(
        ludion_engine::ui::FontFace::embedded(),
        &text("Hamburg"),
        HD,
    );
    assert_ne!(
        [embedded[2], embedded[3]],
        first,
        "the project face must differ from the embedded one"
    );
    assert_eq!(
        boxes(&ui),
        [[0.0, 0.0, first[0].max(second[0]), first[1] + second[1]]]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// --- `UiSlot` order and a child naming two groups (`Plan/ui-panels.md` L6) ---

use ludion_engine::components::UiSlot;

/// A fitted, gapless column at the top left.
fn column(engine: &mut Engine) -> EntityId {
    let g = spawn(engine, group(Anchor::TopLeft, [0.0, 0.0], None));
    add(
        engine,
        g,
        laid(UiLayoutDirection::Column, 0.0, 0.0, UiLayoutFit::Both),
    );
    g
}

/// Five 10-high cards, 10, 20, … 50 wide; each with `UiSlot { order: i }` when `slotted`.
fn cards(engine: &mut Engine, g: EntityId, slotted: bool) -> Vec<EntityId> {
    (0..5)
        .map(|i| {
            let card = spawn(engine, rect([10.0 * (i + 1) as f32, 10.0], g));
            if slotted {
                add(
                    engine,
                    card,
                    UiSlot {
                        order: i,
                        grow: 0.0,
                    },
                );
            }
            card
        })
        .collect()
}

#[test]
fn a_card_spawned_after_a_despawn_takes_the_freed_id_unless_a_slot_orders_it() {
    let mut unslotted = engine();
    let g = column(&mut unslotted);
    let deck = cards(&mut unslotted, g, false);
    unslotted.world_mut().despawn(deck[2]).unwrap();
    let new = spawn(&mut unslotted, rect([99.0, 10.0], g));
    assert_eq!(new.index, deck[2].index, "freed indices are reused");
    assert_eq!(
        boxes(&ui_at(&unslotted, HD)),
        [
            [0.0, 0.0, 10.0, 10.0],
            [0.0, 10.0, 20.0, 10.0],
            [0.0, 20.0, 99.0, 10.0],
            [0.0, 30.0, 40.0, 10.0],
            [0.0, 40.0, 50.0, 10.0],
        ]
    );

    let mut engine = engine();
    let g = column(&mut engine);
    let deck = cards(&mut engine, g, true);
    engine.world_mut().despawn(deck[2]).unwrap();
    let new = spawn(&mut engine, rect([99.0, 10.0], g));
    add(
        &mut engine,
        new,
        UiSlot {
            order: 10,
            grow: 0.0,
        },
    );
    assert_eq!(new.index, deck[2].index);
    assert_eq!(
        boxes(&ui_at(&engine, HD)),
        [
            [0.0, 0.0, 10.0, 10.0],
            [0.0, 10.0, 20.0, 10.0],
            [0.0, 40.0, 99.0, 10.0],
            [0.0, 20.0, 40.0, 10.0],
            [0.0, 30.0, 50.0, 10.0],
        ],
        "draw order stays by id; the slot order puts the new card last"
    );
    assert!(hit(&engine, new, HD, [50.0, 45.0]));
    assert!(!hit(&engine, new, HD, [50.0, 25.0]));
}

#[test]
fn equal_slot_orders_fall_back_to_ascending_entity_id() {
    let mut engine = engine();
    let g = column(&mut engine);
    let a = spawn(&mut engine, rect([10.0, 10.0], g));
    add(
        &mut engine,
        a,
        UiSlot {
            order: 5,
            grow: 0.0,
        },
    );
    let b = spawn(&mut engine, rect([20.0, 10.0], g));
    add(
        &mut engine,
        b,
        UiSlot {
            order: 5,
            grow: 0.0,
        },
    );
    let first = spawn(&mut engine, rect([30.0, 10.0], g));
    add(
        &mut engine,
        first,
        UiSlot {
            order: -1,
            grow: 0.0,
        },
    );
    let unslotted = spawn(&mut engine, rect([40.0, 10.0], g));
    assert!(a < b && b < first && first < unslotted);
    assert_eq!(
        boxes(&ui_at(&engine, HD)),
        [
            [0.0, 20.0, 10.0, 10.0],
            [0.0, 30.0, 20.0, 10.0],
            [0.0, 0.0, 30.0, 10.0],
            [0.0, 10.0, 40.0, 10.0],
        ]
    );
}

#[test]
fn a_fill_group_rect_for_one_group_does_not_drop_its_text_from_another_groups_layout() {
    let mut engine = engine();
    let a = spawn(
        &mut engine,
        UiGroup {
            size: [300.0, 300.0],
            ..group(Anchor::TopLeft, [500.0, 500.0], None)
        },
    );
    let b = spawn(&mut engine, group(Anchor::TopLeft, [100.0, 100.0], None));
    add(
        &mut engine,
        b,
        laid(UiLayoutDirection::Column, 6.0, 0.0, UiLayoutFit::Both),
    );
    let both = spawn(&mut engine, backdrop(a));
    add(
        &mut engine,
        both,
        UiText {
            text: "AB".to_string(),
            size: 24.0,
            group: Some(b),
            ..UiText::default()
        },
    );
    spawn(&mut engine, rect([10.0, 10.0], b));
    let ui = ui_at(&engine, HD);
    assert_eq!(
        boxes(&ui),
        [[500.0, 500.0, 300.0, 300.0], [100.0, 130.0, 10.0, 10.0]],
        "the backdrop fills A; the rect sits under the text's 24-high slot in B"
    );
    let tops: Vec<f32> = ui
        .iter()
        .filter_map(|instance| match instance {
            UiInstance::Text { quads, .. } => {
                Some(quads.iter().fold(f32::INFINITY, |top, q| top.min(q.pos[1])))
            }
            _ => None,
        })
        .collect();
    assert_eq!(tops, [100.0]);
}
