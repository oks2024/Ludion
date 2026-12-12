//! Drawing the tooltip: its box and text from the cursor's `UiTooltipView`, its place beside the
//! visible box of its element, the order it draws in, and how it blends. Pixels are asserted on what
//! extract emits.

use std::path::{Path, PathBuf};

use ludion_core::ids::EntityId;
use ludion_core::time::{SimTime, TickRate};
use ludion_ecs::{SystemCtx, World};
use ludion_engine::components::{
    Anchor, UiAnchorBehind, UiAnchorShow, UiClipShape, UiEase, UiFocus, UiFocusGroup, UiFocusState,
    UiFocusable, UiGroup, UiLayout, UiLayoutDirection, UiList, UiListItem, UiRadial, UiRadialItem,
    UiRect, UiScrollBar, UiShape, UiShapeType, UiStroke, UiText, UiTooltip, UiTooltipState,
    UiTooltipView, UiTween, UiTweenField, UiTweenRepeat, UiTweenTrack, UiWorldAnchor,
};
use ludion_engine::ui::{
    UiFocusNav, UiPointer, ui_focus_step, ui_pick, ui_pointer_step, ui_tooltip_step,
};
use ludion_engine::{
    Engine, Name, ScreenEffect, Transform, UiSlider, UiValue, extract_at, localization,
};
use ludion_renderer::{BlendData, QualityParams, RenderScene, UiInstance, UiShapeGeometry, blend};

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
  - name: target
    components:
      Transform:
        translation:
          - 0.0
          - 0.0
          - 0.0
";

const HD: (u32, u32) = (1920, 1080);
const GAP: f32 = 8.0;

fn engine() -> Engine {
    let mut engine = Engine::builder().build().expect("the game builds");
    engine.load_inline_scene(SCENE).expect("the scene loads");
    engine
}

fn spawn<C: ludion_ecs::Component>(engine: &mut Engine, component: C) -> EntityId {
    let id = engine.world_mut().spawn();
    engine.world_mut().insert(id, component).unwrap();
    id
}

fn add<C: ludion_ecs::Component>(engine: &mut Engine, id: EntityId, component: C) {
    engine.world_mut().insert(id, component).unwrap();
}

fn now(tick: u64) -> SimTime {
    SimTime::from_ticks(tick, TickRate::DEFAULT)
}

fn scene_of(engine: &Engine, viewport: (u32, u32), root: &Path) -> RenderScene {
    extract_at(
        engine.world(),
        viewport,
        ludion_assets::AssetRoot::content(root),
        now(0),
        QualityParams::FULL.particle_density,
    )
    .expect("extracts")
}

fn ui_in(engine: &Engine, viewport: (u32, u32)) -> Vec<UiInstance> {
    scene_of(engine, viewport, engine.project_root()).ui
}

fn tip(text: &str) -> UiTooltip {
    UiTooltip {
        text: text.into(),
        ..UiTooltip::default()
    }
}

fn rect(offset: [f32; 2], size: [f32; 2]) -> UiRect {
    UiRect {
        offset,
        size,
        ..UiRect::default()
    }
}

fn group(offset: [f32; 2], size: [f32; 2]) -> UiGroup {
    UiGroup {
        anchor: Anchor::TopLeft,
        offset,
        size,
        ..UiGroup::default()
    }
}

/// A rect with a tooltip.
fn element(engine: &mut Engine, offset: [f32; 2], size: [f32; 2], text: &str) -> EntityId {
    let id = spawn(engine, rect(offset, size));
    add(engine, id, tip(text));
    id
}

/// A cursor whose tooltip for `source` is up.
fn cursor(engine: &mut Engine, view: UiTooltipView, source: EntityId) -> EntityId {
    let id = spawn(engine, view);
    add(engine, id, shown(source));
    id
}

fn shown(source: EntityId) -> UiTooltipState {
    UiTooltipState {
        source: Some(source),
        shown: true,
        ..UiTooltipState::default()
    }
}

/// The rows the tooltip of the one `cursor` adds, on top of everything else.
#[track_caller]
fn tooltip_in(
    engine: &mut Engine,
    cursor: EntityId,
    viewport: (u32, u32),
    root: &Path,
) -> Vec<UiInstance> {
    let full = scene_of(engine, viewport, root).ui;
    let state = *engine
        .world()
        .get::<UiTooltipState>(cursor)
        .unwrap()
        .unwrap();
    add(
        engine,
        cursor,
        UiTooltipState {
            shown: false,
            ..state
        },
    );
    let base = scene_of(engine, viewport, root).ui;
    add(engine, cursor, state);
    assert_eq!(full[..base.len()], base[..], "the tooltip is drawn last");
    full[base.len()..].to_vec()
}

#[track_caller]
fn tooltip(engine: &mut Engine, cursor: EntityId) -> Vec<UiInstance> {
    let root = engine.project_root().to_path_buf();
    tooltip_in(engine, cursor, HD, &root)
}

/// The box of a tooltip's panel `[x, y, w, h]`, the outline's outer half included.
#[track_caller]
fn panel_of(rows: &[UiInstance]) -> [f32; 4] {
    match rows.first() {
        Some(UiInstance::Shape {
            origin_px,
            geometry: UiShapeGeometry::RoundedBox { half_size, .. },
            stroke,
            ..
        }) => {
            let out = stroke.map_or(0.0, |s| s.width_px * 0.5);
            [
                origin_px[0] - half_size[0] - out,
                origin_px[1] - half_size[1] - out,
                2.0 * (half_size[0] + out),
                2.0 * (half_size[1] + out),
            ]
        }
        other => panic!("no tooltip panel: {other:?}"),
    }
}

/// `[l, t, r, b]` of one row, turned by its rotation and cut by its unrotated clips.
fn row_box(row: &UiInstance) -> Option<[f32; 4]> {
    let (local, rotation, clip) = match row {
        UiInstance::Rect {
            rect_px: r,
            rotation,
            clip,
            ..
        } => ([r[0], r[1], r[0] + r[2], r[1] + r[3]], rotation, clip),
        UiInstance::Shape {
            origin_px: o,
            geometry,
            stroke,
            rotation,
            clip,
            ..
        } => {
            let [l, t, r, b] = geometry.local_bounds(stroke.map_or(0.0, |s| s.width_px));
            ([o[0] + l, o[1] + t, o[0] + r, o[1] + b], rotation, clip)
        }
        UiInstance::Text {
            quads,
            rotation,
            clip,
            ..
        } => {
            let mut b = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
            for q in quads {
                b = [
                    b[0].min(q.pos[0]),
                    b[1].min(q.pos[1]),
                    b[2].max(q.pos[2]),
                    b[3].max(q.pos[3]),
                ];
            }
            (b, rotation, clip)
        }
        UiInstance::Polygon { .. } => panic!("no test draws a polygon"),
    };
    let [l, t, r, b] = local;
    let (sin, cos) = ludion_core::math::sin_cos(rotation.radians);
    let pivot = rotation.pivot_px;
    let mut out = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
    for [x, y] in [[l, t], [r, t], [r, b], [l, b]] {
        let [x, y] = if rotation.radians == 0.0 {
            [x, y]
        } else {
            let [dx, dy] = [x - pivot[0], y - pivot[1]];
            [
                pivot[0] + cos * dx - sin * dy,
                pivot[1] + sin * dx + cos * dy,
            ]
        };
        out = [out[0].min(x), out[1].min(y), out[2].max(x), out[3].max(y)];
    }
    for clip in clip.boxes.iter().flatten() {
        assert_eq!(clip.radians, 0.0, "no test rotates a clip");
        let [x, y, w, h] = clip.rect_px;
        out = [
            out[0].max(x),
            out[1].max(y),
            out[2].min(x + w),
            out[3].min(y + h),
        ];
    }
    (out[0] < out[2] && out[1] < out[3]).then_some(out)
}

/// `[x, y, w, h]` around every row, on a screen of `viewport`.
#[track_caller]
fn union_box(rows: &[UiInstance], viewport: (u32, u32)) -> [f32; 4] {
    let mut out = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
    for [l, t, r, b] in rows.iter().filter_map(row_box) {
        out = [out[0].min(l), out[1].min(t), out[2].max(r), out[3].max(b)];
    }
    let [l, t] = [out[0].max(0.0), out[1].max(0.0)];
    let [r, b] = [out[2].min(viewport.0 as f32), out[3].min(viewport.1 as f32)];
    assert!(l < r && t < b, "no element rows on screen");
    [l, t, r - l, b - t]
}

/// The tooltip `panel` sits `gap` above or below `source`, centred on it and on screen.
#[track_caller]
fn beside(panel: [f32; 4], source: [f32; 4], viewport: (u32, u32)) {
    let [x, y, w, h] = panel;
    let screen = [viewport.0 as f32, viewport.1 as f32];
    let gap = GAP * screen[1] / 1080.0;
    let centre = (source[0] + source[2] * 0.5 - w * 0.5)
        .min(screen[0] - w)
        .max(0.0);
    let above = source[1] - gap - h;
    let wanted = if above >= 0.0 {
        above
    } else {
        source[1] + source[3] + gap
    };
    assert!(
        (x - centre).abs() < 0.01 && (y - wanted).abs() < 0.01,
        "{panel:?} beside {source:?}"
    );
    assert!(
        x >= -0.01 && y >= -0.01 && x + w <= screen[0] + 0.01 && y + h <= screen[1] + 0.01,
        "{panel:?} off screen"
    );
}

/// Shows the tooltip of `source` and checks it against the box of the rows the world draws without
/// it, all of which are the element's.
#[track_caller]
fn beside_its_rows(engine: &mut Engine, source: EntityId) -> [f32; 4] {
    let rows = ui_in(engine, HD);
    let element = union_box(&rows, HD);
    let cursor = cursor(engine, UiTooltipView::default(), source);
    let panel = panel_of(&tooltip(engine, cursor));
    beside(panel, element, HD);
    element
}

#[track_caller]
fn draws_nothing(engine: &mut Engine, source: EntityId) {
    let base = ui_in(engine, HD);
    cursor(engine, UiTooltipView::default(), source);
    assert_eq!(ui_in(engine, HD), base);
}

// ---- style ----

fn styled() -> UiTooltipView {
    UiTooltipView {
        padding: 6.0,
        corner_radius: 3.0,
        size: 10.0,
        wrap_width: 30.0,
        color: [0.25, 0.5, 0.75, 1.0],
        background: [0.1, 0.2, 0.3, 0.4],
        stroke: Some(UiStroke {
            width: 2.0,
            color: [0.9, 0.8, 0.7, 0.6],
        }),
        ..UiTooltipView::default()
    }
}

#[test]
fn the_view_styles_the_box_and_the_wrapped_text() {
    let mut engine = engine();
    let source = element(&mut engine, [500.0, 500.0], [40.0, 40.0], "ab cd");
    let cursor = cursor(&mut engine, styled(), source);
    let rows = tooltip(&mut engine, cursor);
    // Two rows of two 10 px glyphs, 6 of padding and 1 of outline outside them.
    assert_eq!(panel_of(&rows), [503.0, 458.0, 34.0, 34.0]);
    match &rows[0] {
        UiInstance::Shape {
            geometry: UiShapeGeometry::RoundedBox { half_size, radius },
            fill,
            stroke,
            ..
        } => {
            assert_eq!((*half_size, *radius), ([16.0, 16.0], 3.0));
            assert_eq!(*fill, Some([0.1, 0.2, 0.3, 0.4]));
            let stroke = stroke.expect("an outline");
            assert_eq!((stroke.width_px, stroke.color), (2.0, [0.9, 0.8, 0.7, 0.6]));
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(rows.len(), 2);
    match &rows[1] {
        UiInstance::Text {
            color,
            text,
            quads,
            shadow,
            outline,
            ..
        } => {
            assert_eq!(*color, [0.25, 0.5, 0.75, 1.0]);
            assert_eq!(text, "ab cd");
            assert!(shadow.is_none() && outline.is_none());
            assert_eq!(quads.len(), 4);
            let [first, third] = [quads[0].pos, quads[2].pos];
            assert_eq!([first[0], first[1]], [510.0, 465.0]);
            assert_eq!([third[0], third[1]], [510.0, 475.0]);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_keyed_tooltip_shows_its_resolved_string() {
    let mut engine = engine();
    let source = element(&mut engine, [500.0, 500.0], [40.0, 40.0], "authored");
    add(
        &mut engine,
        source,
        UiTooltip {
            text: "authored".into(),
            key: Some("map".into()),
            resolved: Some("carte".into()),
            ..UiTooltip::default()
        },
    );
    let cursor = cursor(&mut engine, UiTooltipView::default(), source);
    let rows = tooltip(&mut engine, cursor);
    assert!(matches!(&rows[1], UiInstance::Text { text, .. } if text == "carte"));
}

#[test]
fn a_clear_background_draws_no_box_unless_it_has_an_outline() {
    let mut engine = engine();
    let source = element(&mut engine, [500.0, 500.0], [40.0, 40.0], "hello");
    let clear = UiTooltipView {
        background: [0.0; 4],
        ..UiTooltipView::default()
    };
    let cursor = cursor(&mut engine, clear.clone(), source);
    let rows = tooltip(&mut engine, cursor);
    assert_eq!(rows.len(), 1);
    assert!(matches!(rows[0], UiInstance::Text { .. }));
    add(
        &mut engine,
        cursor,
        UiTooltipView {
            stroke: Some(UiStroke {
                width: 1.0,
                color: [1.0; 4],
            }),
            ..clear
        },
    );
    let rows = tooltip(&mut engine, cursor);
    assert!(matches!(
        rows[0],
        UiInstance::Shape {
            fill: None,
            stroke: Some(_),
            ..
        }
    ));
}

fn face_root(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ludion-tooltip-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("fonts")).unwrap();
    std::fs::create_dir_all(dir.join("strings")).unwrap();
    let gallery = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/gallery/fonts");
    for file in [
        "inter.font.yaml",
        "inter.png",
        "silkscreen.font.yaml",
        "silkscreen.png",
    ] {
        std::fs::copy(gallery.join(file), dir.join("fonts").join(file)).unwrap();
    }
    std::fs::write(
        dir.join("fonts.yaml"),
        "format: 1\nkind: fonts\nfonts:\n  body: fonts/inter.font.yaml\n  default: \
         fonts/inter.font.yaml\nlocales:\n  fr:\n    body: fonts/silkscreen.font.yaml\n",
    )
    .unwrap();
    for locale in ["en", "fr"] {
        std::fs::write(
            dir.join(format!("strings/{locale}.yaml")),
            format!("format: 1\nkind: strings\nlocale: {locale}\nstrings:\n  map: Map\n"),
        )
        .unwrap();
    }
    dir
}

#[test]
fn the_locale_picks_the_face_of_the_tooltip() {
    let root = face_root("face");
    let mut engine = Engine::builder()
        .project_root(&root)
        .localization()
        .build()
        .expect("the tables are valid");
    engine.load_inline_scene(SCENE).expect("the scene loads");
    let source = element(&mut engine, [500.0, 500.0], [40.0, 40.0], "Map");
    let view = UiTooltipView {
        font: Some("body".into()),
        ..UiTooltipView::default()
    };
    let cursor = cursor(&mut engine, view, source);
    let sdf = |engine: &mut Engine| match &tooltip_in(engine, cursor, HD, &root)[1] {
        UiInstance::Text { font, .. } => font.expect("a table face is placed").sdf,
        other => panic!("{other:?}"),
    };
    assert!(sdf(&mut engine), "en uses the base SDF face");
    localization::set_locale(engine.world_mut(), "fr");
    assert!(!sdf(&mut engine), "fr uses the override's bitmap face");
}

// ---- extents ----

#[test]
fn every_extent_lays_the_tooltip_out_alike_and_keeps_it_on_screen() {
    let extents = [(1920, 1080), (2560, 1080), (320, 180), (1080, 1920)];
    let canvas = |viewport: (u32, u32)| {
        let ps = viewport.1 as f32 / 1080.0;
        move |v: [f32; 4]| v.map(|c| c / ps)
    };
    let places = [
        Anchor::TopLeft,
        Anchor::TopCenter,
        Anchor::TopRight,
        Anchor::CenterLeft,
        Anchor::Center,
        Anchor::CenterRight,
        Anchor::BottomLeft,
        Anchor::BottomCenter,
        Anchor::BottomRight,
    ];
    for anchor in places {
        let mut seen: Vec<([f32; 4], [f32; 4])> = Vec::new();
        for viewport in extents {
            let mut engine = engine();
            let source = spawn(
                &mut engine,
                UiRect {
                    anchor,
                    size: [40.0, 40.0],
                    ..UiRect::default()
                },
            );
            add(&mut engine, source, tip("a tooltip of some words"));
            let rows = ui_in(&engine, viewport);
            let element = union_box(&rows, viewport);
            let cursor = cursor(&mut engine, UiTooltipView::default(), source);
            let root = engine.project_root().to_path_buf();
            let panel = panel_of(&tooltip_in(&mut engine, cursor, viewport, &root));
            beside(panel, element, viewport);
            seen.push((canvas(viewport)(panel), canvas(viewport)(element)));
        }
        // The same size in canvas units everywhere, and the same place beside its element.
        let relative = |(panel, element): ([f32; 4], [f32; 4])| {
            [
                panel[0] - element[0],
                panel[1] - element[1],
                panel[2],
                panel[3],
            ]
        };
        for other in &seen[1..] {
            for i in 0..4 {
                let (a, b) = (relative(seen[0])[i], relative(*other)[i]);
                assert!((a - b).abs() < 0.01, "{anchor:?} {seen:?}");
            }
        }
    }
}

#[test]
fn text_wider_than_the_screen_wraps_to_it() {
    let mut engine = engine();
    let text = "word ".repeat(30);
    let source = element(&mut engine, [100.0, 500.0], [40.0, 40.0], &text);
    let view = UiTooltipView {
        wrap_width: 0.0,
        ..UiTooltipView::default()
    };
    let cursor = cursor(&mut engine, view, source);
    let narrow = (270, 1080);
    let root = engine.project_root().to_path_buf();
    let panel = panel_of(&tooltip_in(&mut engine, cursor, narrow, &root));
    assert!(
        panel[0] >= 0.0 && panel[2] <= 270.0 && panel[3] > 40.0,
        "{panel:?}"
    );
}

// ---- sources ----

#[test]
fn every_kind_of_element_has_its_tooltip_beside_its_rows() {
    let mut plain = engine();
    let source = element(&mut plain, [500.0, 500.0], [40.0, 40.0], "rect");
    beside_its_rows(&mut plain, source);

    let mut text = engine();
    let source = spawn(
        &mut text,
        UiText {
            offset: [500.0, 500.0],
            text: "label".into(),
            size: 30.0,
            ..UiText::default()
        },
    );
    add(&mut text, source, tip("text"));
    beside_its_rows(&mut text, source);

    let mut list = engine();
    let source = spawn(
        &mut list,
        UiList {
            offset: [500.0, 500.0],
            items: ["one", "two"].map(item).to_vec(),
            ..UiList::default()
        },
    );
    add(&mut list, source, tip("list"));
    beside_its_rows(&mut list, source);

    let mut shape = engine();
    let source = spawn(
        &mut shape,
        UiShape {
            anchor: Anchor::Center,
            shape: UiShapeType::Circle { radius: 50.0 },
            fill: Some([1.0; 4]),
            ..UiShape::default()
        },
    );
    add(&mut shape, source, tip("shape"));
    beside_its_rows(&mut shape, source);

    let mut radial = engine();
    let source = spawn(
        &mut radial,
        UiRadial {
            items: ["n", "s"]
                .map(|text| UiRadialItem {
                    text: text.into(),
                    ..UiRadialItem::default()
                })
                .to_vec(),
            ..UiRadial::default()
        },
    );
    add(&mut radial, source, tip("wheel"));
    beside_its_rows(&mut radial, source);
}

fn item(text: &str) -> UiListItem {
    UiListItem {
        text: text.into(),
        ..UiListItem::default()
    }
}

#[test]
fn a_slider_and_an_empty_group_use_the_group_box() {
    let mut slider = engine();
    let source = spawn(&mut slider, group([500.0, 500.0], [200.0, 24.0]));
    add(&mut slider, source, UiValue::default());
    add(&mut slider, source, UiSlider::default());
    add(&mut slider, source, tip("slider"));
    let cursor_id = cursor(&mut slider, UiTooltipView::default(), source);
    beside(
        panel_of(&tooltip(&mut slider, cursor_id)),
        [500.0, 500.0, 200.0, 24.0],
        HD,
    );

    let mut empty = engine();
    let source = spawn(&mut empty, group([500.0, 500.0], [200.0, 100.0]));
    add(&mut empty, source, tip("panel"));
    let cursor_id = cursor(&mut empty, UiTooltipView::default(), source);
    beside(
        panel_of(&tooltip(&mut empty, cursor_id)),
        [500.0, 500.0, 200.0, 100.0],
        HD,
    );

    // A group of no size is a point.
    let mut point = engine();
    let source = spawn(&mut point, group([500.0, 500.0], [0.0, 0.0]));
    add(&mut point, source, tip("point"));
    let cursor_id = cursor(&mut point, UiTooltipView::default(), source);
    beside(
        panel_of(&tooltip(&mut point, cursor_id)),
        [500.0, 500.0, 0.0, 0.0],
        HD,
    );
}

/// A clipped panel at `[500, 500]` of size 200 × 100, a row layout of four 100 × 40 rects
/// scrolled by `scroll`.
fn scrolled(engine: &mut Engine, scroll: f32) -> [EntityId; 4] {
    let mut shape = group([500.0, 500.0], [200.0, 100.0]);
    shape.clip = UiClipShape::Rect;
    let id = spawn(engine, shape);
    add(
        engine,
        id,
        UiLayout {
            direction: UiLayoutDirection::Row,
            scroll,
            ..UiLayout::default()
        },
    );
    [0, 1, 2, 3].map(|_| {
        spawn(
            engine,
            UiRect {
                group: Some(id),
                ..rect([0.0, 0.0], [100.0, 40.0])
            },
        )
    })
}

#[test]
fn a_laid_out_scrolled_element_is_measured_where_it_shows() {
    // Half of the first rect is scrolled out; the fourth is culled.
    let mut engine = engine();
    let [first, _, _, culled] = scrolled(&mut engine, 50.0);
    for id in [first, culled] {
        add(&mut engine, id, tip("row"));
    }
    let rows = ui_in(&engine, HD);
    let visible = union_box(&rows[..1], HD);
    assert_eq!(visible[2], 50.0, "{visible:?}");
    let cursor_id = cursor(&mut engine, UiTooltipView::default(), first);
    beside(panel_of(&tooltip(&mut engine, cursor_id)), visible, HD);
    add(&mut engine, cursor_id, shown(culled));
    assert!(tooltip(&mut engine, cursor_id).is_empty(), "culled");
}

fn boxes_drawn(engine: &Engine) -> usize {
    ui_in(engine, HD)
        .iter()
        .filter(|row| matches!(row, UiInstance::Shape { .. }))
        .count()
}

#[test]
fn a_scroll_bar_is_no_part_of_the_element_it_is_keyed_by() {
    // A bar draws under the id of the topmost element in its scroller: here the source.
    let mut engine = engine();
    let mut shape = group([500.0, 500.0], [200.0, 60.0]);
    shape.clip = UiClipShape::Rect;
    let scroller = spawn(&mut engine, shape);
    add(&mut engine, scroller, UiLayout::default());
    add(&mut engine, scroller, UiScrollBar::default());
    let children = [0, 1, 2, 3].map(|_| {
        spawn(
            &mut engine,
            UiRect {
                group: Some(scroller),
                ..rect([0.0, 0.0], [40.0, 40.0])
            },
        )
    });
    let source = children[1];
    add(&mut engine, source, tip("row"));
    // With the two rows below it gone, the source is the topmost.
    for &other in &children[2..] {
        let _ = engine.world_mut().despawn(other);
    }
    // The second row overflows the scroller, so a bar is drawn, and the clip cuts the row in half.
    assert_eq!(boxes_drawn(&engine), 2, "a track and a thumb");
    let cursor_id = cursor(&mut engine, UiTooltipView::default(), source);
    beside(
        panel_of(&tooltip(&mut engine, cursor_id)),
        [500.0, 540.0, 40.0, 20.0],
        HD,
    );
}

#[test]
fn a_clip_that_cuts_everything_draws_no_tooltip() {
    let mut engine = engine();
    let mut shape = group([500.0, 500.0], [100.0, 100.0]);
    shape.clip = UiClipShape::Rect;
    let panel = spawn(&mut engine, shape);
    let source = spawn(
        &mut engine,
        UiRect {
            group: Some(panel),
            ..rect([300.0, 0.0], [40.0, 40.0])
        },
    );
    add(&mut engine, source, tip("away"));
    draws_nothing(&mut engine, source);
}

fn still(field: UiTweenField, value: Vec<f32>) -> UiTween {
    UiTween {
        tracks: vec![UiTweenTrack {
            field,
            from: value.clone(),
            to: value,
            start: 0,
            duration: 0.0,
            ease: UiEase::Linear,
            repeat: UiTweenRepeat::Once,
            clock: ludion_engine::components::UiClock::Real,
        }],
    }
}

#[test]
fn a_scaled_rotated_or_tweened_element_is_measured_as_drawn() {
    let mut scaled = engine();
    let mut shape = group([500.0, 500.0], [100.0, 40.0]);
    shape.scale = 2.0;
    let panel = spawn(&mut scaled, shape);
    let source = spawn(
        &mut scaled,
        UiRect {
            group: Some(panel),
            ..rect([0.0, 0.0], [100.0, 40.0])
        },
    );
    add(&mut scaled, source, tip("scaled"));
    let element_box = beside_its_rows(&mut scaled, source);
    assert_eq!(element_box, [450.0, 480.0, 200.0, 80.0]);

    let mut rotated = engine();
    let source = spawn(
        &mut rotated,
        UiRect {
            rotation: 90.0,
            ..rect([500.0, 500.0], [100.0, 20.0])
        },
    );
    add(&mut rotated, source, tip("rotated"));
    let element_box = beside_its_rows(&mut rotated, source);
    assert!((element_box[2] - 20.0).abs() < 0.01, "{element_box:?}");

    let mut tweened = engine();
    let source = element(&mut tweened, [500.0, 500.0], [40.0, 40.0], "tweened");
    add(
        &mut tweened,
        source,
        still(UiTweenField::Offset, vec![100.0, 0.0]),
    );
    let element_box = beside_its_rows(&mut tweened, source);
    assert_eq!(element_box[0], 600.0);
}

fn anchored_to(engine: &Engine, behind: UiAnchorBehind, offset: [f32; 3]) -> UiWorldAnchor {
    let target = engine
        .world()
        .entities()
        .find(|&id| {
            engine
                .world()
                .get::<Name>(id)
                .ok()
                .flatten()
                .is_some_and(|name| name.0 == "target")
        })
        .expect("the scene has a target");
    UiWorldAnchor {
        show: UiAnchorShow::Always,
        behind,
        margin: 48.0,
        fade: None,
        world_offset: offset,
        ..UiWorldAnchor::new(target)
    }
}

#[test]
fn a_world_anchored_element_keeps_its_tooltip_where_it_draws() {
    for offset in [[1.0, 0.0, 0.0], [100.0, 0.0, 0.0]] {
        let mut engine = engine();
        let source = spawn(
            &mut engine,
            UiRect {
                anchor: Anchor::Center,
                size: [40.0, 20.0],
                ..UiRect::default()
            },
        );
        add(&mut engine, source, tip("marker"));
        let anchor = anchored_to(&engine, UiAnchorBehind::Clamp, offset);
        add(&mut engine, source, anchor);
        beside_its_rows(&mut engine, source);
    }
    let mut behind = engine();
    let source = element(&mut behind, [0.0, 0.0], [40.0, 20.0], "behind");
    let anchor = anchored_to(&behind, UiAnchorBehind::Hide, [0.0, 0.0, 100.0]);
    add(&mut behind, source, anchor);
    draws_nothing(&mut behind, source);
}

// ---- nothing drawn ----

#[test]
fn a_tooltip_is_drawn_only_for_an_element_that_is() {
    type Change = fn(&mut Engine, EntityId, EntityId);
    let changes: [(&str, Change); 9] = [
        ("dead", |e, source, _| {
            let _ = e.world_mut().despawn(source);
        }),
        ("hidden", |e, source, _| {
            add(
                e,
                source,
                UiRect {
                    visible: false,
                    ..rect([500.0, 500.0], [40.0, 40.0])
                },
            );
        }),
        ("in a hidden group", |e, _, panel| {
            add(
                e,
                panel,
                UiGroup {
                    visible: false,
                    ..group([0.0, 0.0], [900.0, 900.0])
                },
            );
        }),
        ("faded by a tween", |e, source, _| {
            add(e, source, still(UiTweenField::Opacity, vec![0.0]));
        }),
        ("faded by its group", |e, _, panel| {
            add(
                e,
                panel,
                UiGroup {
                    opacity: 0.0,
                    ..group([0.0, 0.0], [900.0, 900.0])
                },
            );
        }),
        ("the tooltip removed", |e, source, _| {
            e.world_mut().remove::<UiTooltip>(source).unwrap();
        }),
        ("no text", |e, source, _| add(e, source, tip(""))),
        ("not shown", |e, _, _| {
            let cursor = view_cursor(e);
            add(e, cursor, UiTooltipState::default());
        }),
        ("no view", |e, _, _| {
            let cursor = view_cursor(e);
            e.world_mut().remove::<UiTooltipView>(cursor).unwrap();
        }),
    ];
    for (what, change) in changes {
        let mut engine = engine();
        let panel = spawn(&mut engine, group([0.0, 0.0], [900.0, 900.0]));
        let source = spawn(
            &mut engine,
            UiRect {
                group: Some(panel),
                ..rect([500.0, 500.0], [40.0, 40.0])
            },
        );
        add(&mut engine, source, tip("there"));
        let cursor_id = cursor(&mut engine, UiTooltipView::default(), source);
        assert_eq!(tooltip(&mut engine, cursor_id).len(), 2, "{what}: before");
        change(&mut engine, source, panel);
        let with = ui_in(&engine, HD);
        assert!(
            !with
                .iter()
                .any(|row| matches!(row, UiInstance::Shape { .. })
                    || matches!(row, UiInstance::Text { text, .. } if text == "there")),
            "{what}"
        );
    }
}

fn view_cursor(engine: &mut Engine) -> EntityId {
    engine
        .world_mut()
        .query_ids::<(&UiTooltipView,)>()
        .map(|(id, _)| id)
        .next()
        .expect("a cursor")
}

#[test]
fn an_authored_alpha_of_zero_is_not_a_fade() {
    let mut engine = engine();
    let source = spawn(
        &mut engine,
        UiRect {
            color: [1.0, 1.0, 1.0, 0.0],
            ..rect([500.0, 500.0], [40.0, 40.0])
        },
    );
    add(&mut engine, source, tip("hotspot"));
    let cursor_id = cursor(&mut engine, UiTooltipView::default(), source);
    assert_eq!(tooltip(&mut engine, cursor_id).len(), 2);
}

#[test]
fn growing_text_changes_side_at_most_once_and_stays_on_screen() {
    let mut engine = engine();
    let source = element(&mut engine, [1880.0, 90.0], [40.0, 40.0], "a");
    let cursor_id = cursor(&mut engine, UiTooltipView::default(), source);
    let mut sides = Vec::new();
    let mut text = String::new();
    for i in 0..200 {
        text.push(if i % 7 == 6 { ' ' } else { 'a' });
        add(&mut engine, source, tip(&text));
        let [x, y, w, h] = panel_of(&tooltip(&mut engine, cursor_id));
        assert!(
            x >= 0.0 && y >= 0.0 && x + w <= 1920.0 && y + h <= 1080.0,
            "{i}: {x} {y} {w} {h}"
        );
        let above = y + h <= 90.0;
        if sides.last() != Some(&above) {
            sides.push(above);
        }
        assert_eq!(ui_in(&engine, HD), ui_in(&engine, HD));
    }
    assert_eq!(sides, [true, false]);
}

// ---- order ----

#[test]
fn a_tooltip_draws_over_every_element_and_the_scroll_bar() {
    let mut engine = engine();
    let source = element(&mut engine, [500.0, 500.0], [40.0, 40.0], "hello");
    spawn(
        &mut engine,
        UiRect {
            order: i32::MAX,
            ..rect([0.0, 0.0], [1920.0, 1080.0])
        },
    );
    let mut shape = group([400.0, 400.0], [200.0, 80.0]);
    shape.clip = UiClipShape::Rect;
    let bar = spawn(&mut engine, shape);
    add(&mut engine, bar, UiLayout::default());
    add(&mut engine, bar, UiScrollBar::default());
    for _ in 0..4 {
        spawn(
            &mut engine,
            UiRect {
                group: Some(bar),
                ..rect([0.0, 0.0], [100.0, 40.0])
            },
        );
    }
    let cursor_id = cursor(&mut engine, UiTooltipView::default(), source);
    // `tooltip` asserts that the tooltip's rows come last.
    assert_eq!(tooltip(&mut engine, cursor_id).len(), 2);
}

#[test]
fn a_presentation_cursor_draws_over_a_sim_cursor() {
    let mut engine = engine();
    let first = element(&mut engine, [500.0, 500.0], [40.0, 40.0], "sim");
    let id = engine.world_mut().spawn_presentation();
    add(&mut engine, id, rect([900.0, 500.0], [40.0, 40.0]));
    add(&mut engine, id, tip("presentation"));
    // Spawned first, drawn after: the order is the cursor's, not the insertion's.
    let over = engine.world_mut().spawn_presentation();
    add(&mut engine, over, UiTooltipView::default());
    add(&mut engine, over, shown(id));
    cursor(&mut engine, UiTooltipView::default(), first);
    let texts: Vec<String> = ui_in(&engine, HD)
        .into_iter()
        .filter_map(|row| match row {
            UiInstance::Text { text, .. } => Some(text),
            _ => None,
        })
        .collect();
    assert_eq!(texts, ["sim", "presentation"]);
}

#[test]
fn a_screen_effect_above_the_top_element_filters_tooltips_too() {
    for (order, above_tooltip) in [(5, false), (20, true)] {
        let mut engine = engine();
        let source = element(&mut engine, [500.0, 500.0], [40.0, 40.0], "hello");
        spawn(
            &mut engine,
            UiRect {
                order: 10,
                ..rect([0.0, 0.0], [40.0, 40.0])
            },
        );
        cursor(&mut engine, UiTooltipView::default(), source);
        spawn(
            &mut engine,
            ScreenEffect {
                order,
                preset: ludion_engine::components::ScreenEffectPreset::Crt,
                ..ScreenEffect::default()
            },
        );
        let scene = scene_of(&engine, HD, engine.project_root());
        assert_eq!(scene.ui.len(), 4);
        let start = scene.screen_effects[0].ui_start as usize;
        // The rows below the effect are the ones it filters; the tooltip's are the last two.
        let wanted = if above_tooltip { 4 } else { 1 };
        assert_eq!(start, wanted, "order {order}");
    }
}

#[test]
fn a_tooltip_takes_no_pointer() {
    let mut engine = engine();
    let under = spawn(&mut engine, rect([0.0, 0.0], [1920.0, 1080.0]));
    let source = element(&mut engine, [500.0, 500.0], [40.0, 40.0], "hello");
    let cursor_id = cursor(&mut engine, UiTooltipView::default(), source);
    let [x, y, w, h] = panel_of(&tooltip(&mut engine, cursor_id));
    let middle = [x + w * 0.5, y + h * 0.5];
    assert_eq!(ui_pick(engine.world(), HD, middle, now(0)), Some(under));
}

// ---- blend ----

fn slide_target(world: &mut World, _ctx: &SystemCtx) {
    let id = world
        .entities()
        .find(|&id| {
            world
                .get::<Name>(id)
                .ok()
                .flatten()
                .is_some_and(|name| name.0 == "target")
        })
        .expect("a target");
    world.get_mut::<Transform>(id).unwrap().unwrap().translation[0] += 1.0;
}

fn present(engine: &mut Engine) -> (RenderScene, BlendData) {
    engine.advance_live();
    engine.extract_present_scene().expect("the scene extracts")
}

fn origin(row: &UiInstance) -> [f32; 2] {
    match row {
        UiInstance::Shape { origin_px, .. } => *origin_px,
        UiInstance::Rect { rect_px, .. } => [rect_px[0], rect_px[1]],
        UiInstance::Text { quads, .. } => [quads[0].pos[0], quads[0].pos[1]],
        other => panic!("{other:?}"),
    }
}

struct Blended {
    /// How far each row moves between the newer tick and the middle of the step.
    moved: Vec<[f32; 2]>,
    next: RenderScene,
    data: BlendData,
}

/// Two ticks of a sliding target, with the tooltip `text` of a presentation entity `source` builds
/// and anchors to it.
fn blended(text: &str, offset: [f32; 3], source: impl FnOnce(&mut Engine, EntityId)) -> Blended {
    let mut engine = Engine::builder()
        .system("move", slide_target)
        .build()
        .expect("the game builds");
    engine.load_inline_scene(SCENE).expect("the scene loads");
    let element = engine.world_mut().spawn_presentation();
    source(&mut engine, element);
    add(&mut engine, element, tip(text));
    let anchor = anchored_to(&engine, UiAnchorBehind::Clamp, offset);
    add(&mut engine, element, anchor);
    let view = engine.world_mut().spawn_presentation();
    add(
        &mut engine,
        view,
        UiTooltipView {
            wrap_width: 0.0,
            ..UiTooltipView::default()
        },
    );
    add(&mut engine, view, shown(element));
    let (prev_scene, prev) = present(&mut engine);
    let (next, data) = present(&mut engine);
    let mid = blend(&prev_scene, &prev, &next, &data, 0.5);
    let moved = mid
        .ui
        .iter()
        .zip(&next.ui)
        .map(|(mid, next)| {
            let [a, b] = [origin(mid), origin(next)];
            [a[0] - b[0], a[1] - b[1]]
        })
        .collect();
    Blended { moved, next, data }
}

fn marker(size: [f32; 2]) -> impl FnOnce(&mut Engine, EntityId) {
    move |engine, id| {
        add(
            engine,
            id,
            UiRect {
                anchor: Anchor::Center,
                size,
                ..UiRect::default()
            },
        );
    }
}

#[test]
fn an_anchored_tooltip_moves_with_its_element_under_blending() {
    let b = blended("near", [0.0; 3], marker([40.0, 20.0]));
    let [element, panel] = [b.moved[0], b.moved[1]];
    assert!(element[0] != 0.0, "{element:?}");
    assert!(
        (element[0] - panel[0]).abs() < 1e-3,
        "{element:?} {panel:?}"
    );
    assert_eq!(b.data.ui.len(), b.next.ui.len());
}

#[test]
fn the_tooltip_of_an_anchored_group_with_no_rows_moves_with_its_anchor() {
    let same_size = blended("near", [0.0; 3], marker([40.0, 20.0]));
    let b = blended("near", [0.0; 3], |engine, id| {
        add(
            engine,
            id,
            UiGroup {
                anchor: Anchor::Center,
                size: [40.0, 20.0],
                ..UiGroup::default()
            },
        );
    });
    // The panel and the text are all there is.
    assert_eq!(b.next.ui.len(), 2);
    assert_eq!(b.data.ui.len(), b.next.ui.len());
    assert!(b.moved[0][0] != 0.0, "{:?}", b.moved);
    assert!((b.moved[0][0] - same_size.moved[1][0]).abs() < 1e-3);
}

#[test]
fn a_clamped_tooltip_stays_still_under_blending() {
    let b = blended(&"x".repeat(90), [0.0; 3], marker([40.0, 20.0]));
    assert!(b.moved[0][0] != 0.0, "{:?}", b.moved);
    assert_eq!(b.moved[1], [0.0, 0.0]);
    assert_eq!(b.data.ui.len(), b.next.ui.len());
}

#[test]
fn the_tooltip_of_an_element_cut_by_the_screen_stays_still_under_blending() {
    // Cut at the top, so the tooltip goes below it, centred with room on both sides.
    let b = blended("cut", [0.0, 3.0, 0.0], marker([40.0, 600.0]));
    let element = match &b.next.ui[0] {
        UiInstance::Rect { rect_px, .. } => *rect_px,
        other => panic!("{other:?}"),
    };
    let [x, y, w, _] = panel_of(&b.next.ui[1..]);
    assert!(element[1] < 0.0, "{element:?}");
    assert!(y > element[1] + element[3], "below {element:?}: {y}");
    assert!((x + w * 0.5 - element[0] - element[2] * 0.5).abs() < 0.01);
    assert!(b.moved[0][0] != 0.0, "{:?}", b.moved);
    assert_eq!(b.moved[1], [0.0, 0.0]);
}

#[test]
fn a_world_without_a_view_draws_as_if_it_had_no_tooltips() {
    let mut with = engine();
    element(&mut with, [500.0, 500.0], [40.0, 40.0], "hello");
    let mut without = engine();
    spawn(&mut without, rect([500.0, 500.0], [40.0, 40.0]));
    let root = with.project_root().to_path_buf();
    assert_eq!(scene_of(&with, HD, &root), scene_of(&without, HD, &root));
}

// ---- through the steps ----

/// What one tick does to a rig: the pointer, then the focus, then the tooltip.
struct Rig {
    engine: Engine,
    cursor: EntityId,
    tick: u64,
}

impl Rig {
    fn new(view: UiTooltipView) -> Rig {
        let mut engine = engine();
        let cursor = spawn(&mut engine, UiFocus::default());
        add(&mut engine, cursor, view);
        Rig {
            engine,
            cursor,
            tick: 0,
        }
    }

    fn step(&mut self, mouse: UiPointer, nav: UiFocusNav) {
        let (cursor, tick) = (self.cursor, self.tick);
        let world = self.engine.world_mut();
        ui_pointer_step(world, cursor, mouse, now(tick));
        ui_focus_step(world, cursor, nav, TickRate::DEFAULT);
        ui_tooltip_step(world, cursor, now(tick));
        self.tick += 1;
    }

    /// The panel box of the tooltip, when one is up.
    fn panel(&mut self) -> Option<[f32; 4]> {
        let state = self
            .engine
            .world()
            .get::<UiTooltipState>(self.cursor)
            .unwrap()
            .copied()
            .unwrap_or_default();
        if !state.shown {
            return None;
        }
        Some(panel_of(&tooltip(&mut self.engine, self.cursor)))
    }

    /// A focusable 40 × 40 button at `offset` in a panel of its own.
    fn button(&mut self, offset: [f32; 2]) -> EntityId {
        let panel = spawn(&mut self.engine, group(offset, [40.0, 40.0]));
        add(&mut self.engine, panel, UiFocusGroup::default());
        add(&mut self.engine, panel, UiLayout::default());
        let id = spawn(
            &mut self.engine,
            UiRect {
                group: Some(panel),
                ..rect([0.0, 0.0], [40.0, 40.0])
            },
        );
        add(&mut self.engine, id, UiFocusable {});
        add(
            &mut self.engine,
            id,
            tip("a button at the edge of the screen"),
        );
        id
    }
}

fn mouse(at: [f32; 2]) -> UiPointer {
    UiPointer {
        position: at,
        viewport: HD,
        ..UiPointer::default()
    }
}

#[test]
fn a_hovered_button_at_a_screen_edge_gets_a_tooltip_on_screen() {
    for (offset, at) in [
        ([1880.0, 500.0], [1900.0, 520.0]),
        ([600.0, 0.0], [620.0, 20.0]),
    ] {
        let mut rig = Rig::new(UiTooltipView::default());
        rig.button(offset);
        // The delay is 30 ticks.
        for _ in 0..30 {
            rig.step(mouse(at), UiFocusNav::default());
            assert_eq!(rig.panel(), None);
        }
        rig.step(mouse(at), UiFocusNav::default());
        let first = rig.panel().expect("up after the delay");
        let [x, y, w, h] = first;
        assert!(
            x >= 0.0 && y >= 0.0 && x + w <= 1920.0 && y + h <= 1080.0,
            "{first:?}"
        );
        let covers = |p: [f32; 2]| p[0] >= x && p[0] <= x + w && p[1] >= y && p[1] <= y + h;
        assert!(!covers(at), "{first:?}");
        assert!(
            y + h <= offset[1] || y >= offset[1] + 40.0,
            "{first:?} over the button"
        );
        for _ in 0..60 {
            rig.step(mouse(at), UiFocusNav::default());
            assert_eq!(rig.panel(), Some(first));
        }
        let mut press = mouse(at);
        press.pressed = true;
        press.held = true;
        rig.step(press, UiFocusNav::default());
        assert_eq!(rig.panel(), None);
    }
}

#[test]
fn a_focused_button_gets_its_tooltip_from_the_keys() {
    let mut rig = Rig::new(UiTooltipView::default());
    let id = rig.button([600.0, 500.0]);
    let away = [50.0, 900.0];
    let down = UiFocusNav {
        down: true,
        ..UiFocusNav::default()
    };
    rig.step(mouse(away), down);
    for _ in 0..60 {
        rig.step(mouse(away), UiFocusNav::default());
    }
    let focused = rig
        .engine
        .world()
        .get::<UiFocusState>(rig.cursor)
        .unwrap()
        .and_then(|state| state.focused);
    assert_eq!(focused, Some(id));
    let [_, y, _, h] = rig.panel().expect("up for the focus");
    assert!(y + h <= 500.0, "above the button");
}

#[test]
fn a_tooltip_over_a_screen_sized_element_leaves_the_pointer() {
    let mut rig = Rig::new(UiTooltipView::default());
    element(&mut rig.engine, [0.0, 0.0], [1920.0, 1080.0], "everywhere");
    let at = [960.0, 5.0];
    for _ in 0..31 {
        rig.step(mouse(at), UiFocusNav::default());
    }
    let [_, y, _, h] = rig.panel().expect("up");
    assert_eq!(y + h, 1080.0, "the other edge");
}

#[test]
fn a_tooltip_the_keys_raised_ignores_where_the_pointer_was_left() {
    let mut rig = Rig::new(UiTooltipView::default());
    element(&mut rig.engine, [0.0, 0.0], [1920.0, 1080.0], "everywhere");
    for _ in 0..31 {
        rig.step(mouse([960.0, 5.0]), UiFocusNav::default());
    }
    let [_, y, _, _] = rig.panel().expect("up");
    assert!(y > 0.0, "the pointer is recorded at the preferred edge");
    let mut state = *rig
        .engine
        .world()
        .get::<UiTooltipState>(rig.cursor)
        .unwrap()
        .unwrap();
    state.by_focus = true;
    add(&mut rig.engine, rig.cursor, state);
    let [_, y, _, _] = rig.panel().expect("up");
    assert_eq!(y, 0.0, "the preferred edge");
}

#[test]
fn extracting_leaves_the_world_hash_alone() {
    let run = |extract: bool| {
        let mut rig = Rig::new(UiTooltipView::default());
        rig.button([600.0, 500.0]);
        (0..40)
            .map(|_| {
                rig.step(mouse([620.0, 520.0]), UiFocusNav::default());
                if extract {
                    ui_in(&rig.engine, HD);
                }
                rig.engine.world_hash().unwrap().as_u64()
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(run(true), run(false));
}

struct Hover {
    cursor: EntityId,
    stepping: bool,
}

fn hover_system(world: &mut World, ctx: &SystemCtx) {
    let hover = world.resource::<Hover>().unwrap();
    if !hover.stepping {
        return;
    }
    let cursor = hover.cursor;
    ui_pointer_step(world, cursor, mouse([620.0, 520.0]), now(ctx.frame.0));
    ui_tooltip_step(world, cursor, now(ctx.frame.0));
}

#[test]
fn a_cursor_no_longer_stepped_draws_no_tooltip() {
    let mut engine = Engine::builder()
        .system("hover", hover_system)
        .build()
        .expect("the game builds");
    engine.load_inline_scene(SCENE).expect("the scene loads");
    element(&mut engine, [600.0, 500.0], [40.0, 40.0], "hello");
    let cursor = spawn(
        &mut engine,
        UiTooltipView {
            delay: 0.0,
            ..UiTooltipView::default()
        },
    );
    engine.world_mut().insert_resource(Hover {
        cursor,
        stepping: true,
    });
    let has_tooltip = |engine: &Engine| {
        ui_in(engine, HD)
            .iter()
            .any(|row| matches!(row, UiInstance::Text { .. }))
    };
    engine.advance_live();
    engine.advance_live();
    assert!(has_tooltip(&engine));
    engine.world_mut().resource_mut::<Hover>().unwrap().stepping = false;
    engine.advance_live();
    assert!(!has_tooltip(&engine));
}

#[test]
fn the_staged_gallery_scene_shows_both_its_tooltips() {
    let gallery = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/gallery");
    let text = std::fs::read_to_string(gallery.join("staged/ui-tooltip.yaml")).unwrap();
    let mut engine = Engine::builder().build().expect("the game builds");
    engine.load_inline_scene(&text).expect("the scene loads");
    let rows = ui_in(&engine, HD);
    let cursors: Vec<EntityId> = engine
        .world_mut()
        .query_ids::<(&UiTooltipView,)>()
        .map(|(id, _)| id)
        .collect();
    assert_eq!(cursors.len(), 2);
    for wanted in ["Delete the whole save", "A rotated, clipped card"] {
        assert!(
            rows.iter().any(
                |row| matches!(row, UiInstance::Text { text, .. } if text.starts_with(wanted))
            ),
            "{wanted}"
        );
    }
    for &id in &cursors {
        add(&mut engine, id, UiTooltipState::default());
    }
    let base = ui_in(&engine, HD).len();
    let panels: Vec<[f32; 4]> = (base..rows.len())
        .filter(|&i| matches!(rows[i], UiInstance::Shape { .. }))
        .map(|i| panel_of(&rows[i..]))
        .collect();
    assert_eq!(panels.len(), 2);
    for [x, y, w, h] in panels {
        assert!(x >= 0.0 && y >= 0.0 && x + w <= 1920.0 && y + h <= 1080.0);
    }
}
