//! `UiScrollBar`: the gutter every layout consumer shares, the track and
//! thumb extract draws, where they sit in the draw order, and `ui_hit` and the pointer reading the
//! same rows.

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::ids::EntityId;
use ludion_core::time::{SimTime, TickRate};
use ludion_ecs::{SystemCtx, World};
use ludion_engine::components::{
    Anchor, UiClipShape, UiDraggable, UiEase, UiFocus, UiFocusGroup, UiFocusState, UiFocusable,
    UiGroup, UiLayout, UiLayoutDirection, UiList, UiListItem, UiPointerState, UiRect, UiScrollBar,
    UiTween, UiTweenField, UiTweenRepeat, UiTweenTrack, UiWorldAnchor,
};
use ludion_engine::ui::{
    UiFocusNav, UiPointer, UiPointerResult, ui_focus_step, ui_hit, ui_pointer_step, ui_scroll_by,
};
use ludion_engine::{Engine, extract_at};
use ludion_protocol::command::EngineRestoreParams;
use ludion_protocol::{Command, ResponseBody};
use ludion_renderer::{QualityParams, UiClip, UiInstance, UiShapeGeometry};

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

const HD: (u32, u32) = (1920, 1080);
/// Over the first row of a default scroller, clear of its gutter.
const OVER_ROWS: [f32; 2] = [150.0, 125.0];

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

fn now() -> SimTime {
    SimTime::from_ticks(0, TickRate::DEFAULT)
}

fn ui_at(engine: &Engine) -> Vec<UiInstance> {
    extract_at(
        engine.world(),
        HD,
        ludion_assets::AssetRoot::content(engine.project_root()),
        now(),
        QualityParams::FULL.particle_density,
    )
    .expect("extracts")
    .ui
}

/// One drawn rounded box: where it is, how it is coloured and clipped, and its place in the draw
/// order.
#[derive(Clone, Copy, Debug)]
struct Drawn {
    /// `[x, y, w, h]` in pixels, before the row's own rotation.
    px: [f32; 4],
    fill: [f32; 4],
    clip: UiClip,
    origin: [f32; 2],
    index: usize,
}

/// Every drawn rounded box (a bar's track then its thumb, bar after bar), in draw order.
fn boxes(ui: &[UiInstance]) -> Vec<Drawn> {
    ui.iter()
        .enumerate()
        .filter_map(|(index, row)| match row {
            UiInstance::Shape {
                origin_px,
                geometry: UiShapeGeometry::RoundedBox { half_size, .. },
                fill: Some(fill),
                clip,
                ..
            } => Some(Drawn {
                px: [
                    origin_px[0] - half_size[0],
                    origin_px[1] - half_size[1],
                    half_size[0] * 2.0,
                    half_size[1] * 2.0,
                ],
                fill: *fill,
                clip: *clip,
                origin: *origin_px,
                index,
            }),
            _ => None,
        })
        .collect()
}

fn rect_boxes(ui: &[UiInstance]) -> Vec<(usize, [f32; 4], UiClip)> {
    ui.iter()
        .enumerate()
        .filter_map(|(index, row)| match row {
            UiInstance::Rect { rect_px, clip, .. } => Some((index, *rect_px, *clip)),
            _ => None,
        })
        .collect()
}

struct Scroller {
    id: EntityId,
    rows: Vec<EntityId>,
}

/// A clipped column at `offset`, 200 × 100 with a default bar, a `fill_group` backdrop and `rows`
/// rows of 100 × 50: 150 of scroll at 5 rows, no gap.
fn scroller(
    engine: &mut Engine,
    offset: [f32; 2],
    rows: usize,
    parent: Option<EntityId>,
) -> Scroller {
    let id = spawn(
        engine,
        UiGroup {
            anchor: Anchor::TopLeft,
            offset,
            size: [200.0, 100.0],
            clip: UiClipShape::Rect,
            group: parent,
            ..UiGroup::default()
        },
    );
    add(engine, id, UiLayout::default());
    add(engine, id, UiScrollBar::default());
    spawn(
        engine,
        UiRect {
            fill_group: true,
            group: Some(id),
            ..UiRect::default()
        },
    );
    let rows = (0..rows).map(|_| row(engine, id, 0)).collect();
    Scroller { id, rows }
}

fn row(engine: &mut Engine, group: EntityId, order: i32) -> EntityId {
    spawn(
        engine,
        UiRect {
            size: [100.0, 50.0],
            order,
            group: Some(group),
            ..UiRect::default()
        },
    )
}

fn layout_of(engine: &Engine, id: EntityId) -> UiLayout {
    engine.world().get::<UiLayout>(id).unwrap().unwrap().clone()
}

fn set_scroll(engine: &mut Engine, id: EntityId, scroll: f32) {
    engine
        .world_mut()
        .get_mut::<UiLayout>(id)
        .unwrap()
        .unwrap()
        .scroll = scroll;
}

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 1e-3
}

/// The thumb's offset from the track top, and the track and thumb heights, of the only bar drawn.
fn thumb(engine: &Engine) -> (f32, f32, f32) {
    let drawn = boxes(&ui_at(engine));
    assert_eq!(drawn.len(), 2, "one bar is a track and a thumb: {drawn:?}");
    let (track, thumb) = (drawn[0].px, drawn[1].px);
    (thumb[1] - track[1], track[3], thumb[3])
}

/// The thumb follows `scroll` of 150: the offset is the track's slack times the fraction.
fn assert_thumb_at(engine: &Engine, scroll: f32) {
    let (offset, track, thumb) = thumb(engine);
    let expected = (track - thumb) * scroll / 150.0;
    assert!(
        near(offset, expected),
        "scroll {scroll}: offset {offset}, expected {expected}"
    );
}

fn ui_pointer(position: [f32; 2]) -> UiPointer {
    UiPointer {
        position,
        viewport: HD,
        ..UiPointer::default()
    }
}

fn wheel(position: [f32; 2], y: f32) -> UiPointer {
    UiPointer {
        wheel: [0.0, y],
        ..ui_pointer(position)
    }
}

fn centre(px: [f32; 4]) -> [f32; 2] {
    [px[0] + px[2] * 0.5, px[1] + px[3] * 0.5]
}

fn hit(engine: &Engine, id: EntityId, at: [f32; 2]) -> bool {
    ui_hit(engine.world(), id, HD, at, now())
}

#[test]
fn a_list_growing_into_overflow_keeps_its_rows_and_gains_a_bar() {
    let mut engine = engine();
    let s = scroller(&mut engine, [100.0, 100.0], 2, None);
    let before = ui_at(&engine);
    assert!(boxes(&before).is_empty(), "nothing overflows yet");
    let rects_before = rect_boxes(&before);
    assert_eq!(rects_before.len(), 3, "backdrop and two rows");

    for _ in 0..3 {
        row(&mut engine, s.id, 0);
    }
    let after = ui_at(&engine);
    assert_eq!(boxes(&after).len(), 2, "the bar appears");
    let rects_after = rect_boxes(&after);
    for (was, now) in rects_before.iter().zip(&rects_after) {
        assert_eq!(was.1, now.1, "an existing row did not move");
    }
}

#[test]
fn the_gutter_is_reserved_before_the_content_overflows() {
    let mut engine = engine();
    let s = scroller(&mut engine, [100.0, 100.0], 0, None);
    // A right-anchored row sits at the slot's right edge: the box's 200 minus the 8 unit bar.
    spawn(
        &mut engine,
        UiRect {
            anchor: Anchor::TopRight,
            size: [100.0, 50.0],
            group: Some(s.id),
            ..UiRect::default()
        },
    );
    let ui = ui_at(&engine);
    assert!(boxes(&ui).is_empty(), "one row does not overflow");
    let rects = rect_boxes(&ui);
    assert_eq!(
        rects[0].1,
        [100.0, 100.0, 200.0, 100.0],
        "the backdrop covers the gutter too"
    );
    assert_eq!(rects[1].1, [192.0, 100.0, 100.0, 50.0]);
}

#[test]
fn every_scroll_writer_moves_the_thumb() {
    let mut engine = engine();
    let s = scroller(&mut engine, [100.0, 100.0], 5, None);
    add(&mut engine, s.id, UiFocusGroup::default());
    for &row in &s.rows {
        add(&mut engine, row, UiFocusable {});
    }
    let cursor = spawn(&mut engine, UiFocus::default());
    assert_thumb_at(&engine, 0.0);

    // The wheel.
    ui_pointer_step(engine.world_mut(), cursor, wheel(OVER_ROWS, -1.0), now());
    assert_eq!(layout_of(&engine, s.id).scroll, 40.0);
    assert_thumb_at(&engine, 40.0);

    // `ui_scroll_by`.
    assert_eq!(ui_scroll_by(engine.world_mut(), s.id, 10.0), 10.0);
    assert_thumb_at(&engine, 50.0);

    // A direct write.
    set_scroll(&mut engine, s.id, 150.0);
    assert_thumb_at(&engine, 150.0);
    let (offset, track, thumb) = thumb(&engine);
    assert!(
        near(offset + thumb, track),
        "at the end the thumb meets the track end"
    );

    // Pad focus: down to the third row scrolls the list to keep it in view.
    set_scroll(&mut engine, s.id, 0.0);
    let world = engine.world_mut();
    ui_pointer_step(world, cursor, ui_pointer(OVER_ROWS), now());
    for _ in 0..2 {
        for down in [true, false] {
            let nav = UiFocusNav {
                down,
                ..UiFocusNav::default()
            };
            ui_focus_step(world, cursor, nav, TickRate::DEFAULT);
            ui_pointer_step(world, cursor, ui_pointer(OVER_ROWS), now());
        }
    }
    let scroll = layout_of(&engine, s.id).scroll;
    assert!(scroll > 0.0, "the pad scrolled the list");
    assert_thumb_at(&engine, scroll);
}

/// The draw index of the first bar row, and of every rect.
fn bar_and_rects(ui: &[UiInstance]) -> (usize, Vec<usize>) {
    (
        boxes(ui)[0].index,
        rect_boxes(ui).iter().map(|r| r.0).collect(),
    )
}

#[test]
fn the_bar_draws_right_after_the_topmost_element_its_scroller_holds() {
    let mut engine = engine();
    let s = scroller(&mut engine, [100.0, 100.0], 5, None);
    // A row with a far greater order and a later id than any other.
    row(&mut engine, s.id, 7);
    // A panel above every row, outside the scroller.
    spawn(
        &mut engine,
        UiRect {
            offset: [700.0, 700.0],
            size: [50.0, 50.0],
            order: 10,
            ..UiRect::default()
        },
    );
    let ui = ui_at(&engine);
    let (bar, rects) = bar_and_rects(&ui);
    let (panel_index, rows) = rects.split_last().expect("rects");
    assert!(
        rows.iter().all(|&r| r < bar),
        "the bar is over every row, whatever its order or id"
    );
    assert!(
        bar < *panel_index,
        "a panel above the rows still covers the bar"
    );

    // A hidden child with a high order does not raise the bar over the panel.
    spawn(
        &mut engine,
        UiRect {
            size: [10.0, 10.0],
            order: 99,
            visible: false,
            group: Some(s.id),
            ..UiRect::default()
        },
    );
    let ui = ui_at(&engine);
    let (bar, rects) = bar_and_rects(&ui);
    assert!(bar < *rects.last().unwrap(), "{bar} {rects:?}");
}

#[test]
fn an_outer_bar_draws_over_an_inner_one_that_shares_its_topmost_row() {
    let mut engine = engine();
    let outer = scroller(&mut engine, [100.0, 100.0], 0, None);
    // An inner scroller the outer lays out as its first child, with the topmost row inside it.
    let inner = scroller(&mut engine, [0.0, 0.0], 5, Some(outer.id));
    engine
        .world_mut()
        .get_mut::<UiGroup>(inner.id)
        .unwrap()
        .unwrap()
        .size = [150.0, 100.0];
    row(&mut engine, inner.id, 3);
    for _ in 0..3 {
        row(&mut engine, outer.id, 0);
    }
    let drawn = boxes(&ui_at(&engine));
    assert_eq!(
        drawn.len(),
        4,
        "two bars, a track and a thumb each: {drawn:?}"
    );
    // The inner bar sits in the inner box (narrower: the outer's gutter), the outer one at the
    // outer box's edge, further right.
    let (first, second) = (drawn[0], drawn[2]);
    assert!(
        first.px[0] < second.px[0],
        "inner bar first, outer after it"
    );
    assert!(first.index < second.index);
}

#[test]
fn a_scaled_and_turned_group_is_hit_where_its_bar_is_drawn() {
    let mut engine = engine();
    let s = scroller(&mut engine, [100.0, 100.0], 5, None);
    {
        let group = engine
            .world_mut()
            .get_mut::<UiGroup>(s.id)
            .unwrap()
            .unwrap();
        group.scale = 2.0;
        group.rotation = 90.0;
    }
    let drawn = boxes(&ui_at(&engine));
    let (track, thumb) = (drawn[0], drawn[1]);
    assert!(hit(&engine, s.id, thumb.origin), "the thumb's drawn centre");
    assert!(hit(&engine, s.id, track.origin), "the track's drawn centre");
    // 60 pixels along the turned track's short axis is outside it.
    let beside = [track.origin[0], track.origin[1] + 60.0];
    assert!(!hit(&engine, s.id, beside));
    let far = [track.origin[0] - 400.0, track.origin[1]];
    assert!(!hit(&engine, s.id, far));
}

#[test]
fn clip_opacity_and_visibility_reach_the_bar() {
    let mut engine = engine();
    let s = scroller(&mut engine, [100.0, 100.0], 5, None);
    {
        let group = engine
            .world_mut()
            .get_mut::<UiGroup>(s.id)
            .unwrap()
            .unwrap();
        group.opacity = 0.5;
    }
    let ui = ui_at(&engine);
    let (backdrop_clip, drawn) = (rect_boxes(&ui)[0].2, boxes(&ui));
    assert_ne!(backdrop_clip, UiClip::NONE, "the group clips");
    assert_eq!(
        drawn[0].clip, backdrop_clip,
        "the bar takes the group's clip"
    );
    let defaults = UiScrollBar::default();
    assert!(near(drawn[0].fill[3], defaults.track_color[3] * 0.5));
    assert!(near(drawn[1].fill[3], defaults.thumb_color[3] * 0.5));

    let at = centre(drawn[1].px);
    assert!(hit(&engine, s.id, at));
    engine
        .world_mut()
        .get_mut::<UiGroup>(s.id)
        .unwrap()
        .unwrap()
        .visible = false;
    assert!(
        boxes(&ui_at(&engine)).is_empty(),
        "a hidden group draws no bar"
    );
    assert!(!hit(&engine, s.id, at));
}

/// Where the bar sits against the group's backdrop: the same box through `post` and `apply_group`.
fn assert_bar_sits_on_the_backdrop(engine: &Engine) {
    let ui = ui_at(engine);
    let backdrop = rect_boxes(&ui)[0].1;
    let track = boxes(&ui)[0].px;
    let scale = backdrop[2] / 200.0;
    assert!(
        near(track[0] + track[2], backdrop[0] + backdrop[2]),
        "right edge {track:?} {backdrop:?}"
    );
    assert!(
        near(track[1], backdrop[1]),
        "top edge {track:?} {backdrop:?}"
    );
    assert!(near(track[2], 8.0 * scale), "width {track:?} {backdrop:?}");
    assert!(near(track[3], backdrop[3]), "height {track:?} {backdrop:?}");
}

#[test]
fn a_tweened_group_scales_its_bar_once() {
    let mut engine = engine();
    let s = scroller(&mut engine, [100.0, 100.0], 5, None);
    add(
        &mut engine,
        s.id,
        UiTween {
            tracks: vec![UiTweenTrack {
                field: UiTweenField::Scale,
                from: vec![0.5],
                to: vec![0.5],
                start: 0,
                duration: 1.0,
                ease: UiEase::Linear,
                repeat: UiTweenRepeat::Once,
                clock: ludion_engine::components::UiClock::Real,
            }],
        },
    );
    assert_bar_sits_on_the_backdrop(&engine);
    let backdrop = rect_boxes(&ui_at(&engine))[0].1;
    assert!(
        near(backdrop[2], 100.0),
        "the group is drawn at half size: {backdrop:?}"
    );
}

#[test]
fn a_world_anchored_group_places_its_bar_once() {
    let mut engine = engine();
    let target = spawn(
        &mut engine,
        ludion_engine::components::Transform {
            translation: [1.0, 0.5, 0.0],
            ..ludion_engine::components::Transform::default()
        },
    );
    let s = scroller(&mut engine, [100.0, 100.0], 5, None);
    add(&mut engine, s.id, UiWorldAnchor::new(target));
    assert_bar_sits_on_the_backdrop(&engine);
    let backdrop = rect_boxes(&ui_at(&engine))[0].1;
    assert!(
        backdrop[0] > 600.0,
        "the anchor moved the group: {backdrop:?}"
    );
}

#[test]
fn the_bar_of_a_world_anchored_scroller_is_keyed_to_the_anchor_though_its_top_row_is_culled() {
    let mut engine = engine();
    let target = spawn(
        &mut engine,
        ludion_engine::components::Transform {
            translation: [1.0, 0.5, 0.0],
            ..ludion_engine::components::Transform::default()
        },
    );
    let s = scroller(&mut engine, [100.0, 100.0], 5, None);
    add(&mut engine, s.id, UiWorldAnchor::new(target));
    engine.advance_live();
    let (scene, data) = engine.extract_present_scene().expect("extracts");
    assert_eq!(
        data.ui.len(),
        scene.ui.len(),
        "keys are parallel to the rows"
    );
    let bars = boxes(&scene.ui);
    assert_eq!(bars.len(), 2);
    for bar in bars {
        assert_eq!(data.ui[bar.index], Some(s.id), "row {}", bar.index);
    }
}

/// Whether `p` is inside the rounded box `px` of corner `radius`.
fn inside_rounded(px: [f32; 4], radius: f32, p: [f32; 2]) -> bool {
    let (cx, cy) = (px[0] + px[2] * 0.5, px[1] + px[3] * 0.5);
    let (dx, dy) = (
        (p[0] - cx).abs() - (px[2] * 0.5 - radius),
        (p[1] - cy).abs() - (px[3] * 0.5 - radius),
    );
    let outside = (dx.max(0.0) * dx.max(0.0) + dy.max(0.0) * dy.max(0.0)).sqrt();
    outside + dx.max(dy).min(0.0) < radius
}

#[test]
fn ui_hit_on_the_scroller_is_inside_a_drawn_bar_row() {
    let mut engine = engine();
    let s = scroller(&mut engine, [100.0, 100.0], 5, None);
    set_scroll(&mut engine, s.id, 60.0);
    let drawn = boxes(&ui_at(&engine));
    let radius = UiScrollBar::default().corner_radius;
    let mut inside = 0;
    for ix in 0..60 {
        for iy in 0..45 {
            let p = [90.0 + ix as f32 * 5.0 + 0.37, 90.0 + iy as f32 * 5.0 + 0.61];
            let expected = drawn.iter().any(|d| inside_rounded(d.px, radius, p));
            assert_eq!(hit(&engine, s.id, p), expected, "at {p:?}");
            inside += usize::from(expected);
        }
    }
    assert!(inside > 0, "the lattice reaches the bar");
}

fn press(position: [f32; 2]) -> UiPointer {
    UiPointer {
        pressed: true,
        held: true,
        ..ui_pointer(position)
    }
}

fn release(position: [f32; 2]) -> UiPointer {
    UiPointer {
        released: true,
        ..ui_pointer(position)
    }
}

fn click(
    engine: &mut Engine,
    cursor: EntityId,
    at: [f32; 2],
) -> (UiPointerResult, UiPointerResult) {
    let down = ui_pointer_step(engine.world_mut(), cursor, press(at), now());
    let up = ui_pointer_step(engine.world_mut(), cursor, release(at), now());
    (down, up)
}

fn focused(engine: &Engine, cursor: EntityId) -> Option<EntityId> {
    engine
        .world()
        .get::<UiFocusState>(cursor)
        .unwrap()
        .and_then(|s| s.focused)
}

#[test]
fn a_press_and_release_on_the_bar_activates_and_focuses_nothing() {
    let mut engine = engine();
    let s = scroller(&mut engine, [100.0, 100.0], 5, None);
    add(&mut engine, s.id, UiFocusGroup::default());
    for &row in &s.rows {
        add(&mut engine, row, UiFocusable {});
    }
    let cursor = spawn(&mut engine, UiFocus::default());
    let drawn = boxes(&ui_at(&engine));
    let thumb = centre(drawn[1].px);

    // A row click activates its row (the control) and focuses it.
    let row_click = click(&mut engine, cursor, OVER_ROWS);
    assert_eq!(row_click.1.activation.map(|a| a.item), Some(s.rows[0]));
    assert_eq!(focused(&engine, cursor), Some(s.rows[0]));

    for at in [thumb, centre(drawn[0].px)] {
        let (down, up) = click(&mut engine, cursor, at);
        assert_eq!(down.hovered, Some(s.id), "the bar is the scroller entity");
        assert_eq!(down.item, None);
        assert!(down.consumed && up.consumed);
        assert_eq!(up.activation, None);
        assert_eq!(
            focused(&engine, cursor),
            Some(s.rows[0]),
            "focus is left alone"
        );
    }
}

#[test]
fn a_press_on_the_bar_of_a_list_that_is_a_focus_item_activates_nothing() {
    let mut engine = engine();
    let outer = spawn(
        &mut engine,
        UiGroup {
            offset: [100.0, 100.0],
            size: [200.0, 100.0],
            ..UiGroup::default()
        },
    );
    add(&mut engine, outer, UiLayout::default());
    add(&mut engine, outer, UiFocusGroup::default());
    let s = scroller(&mut engine, [0.0, 0.0], 5, Some(outer));
    add(&mut engine, s.id, UiFocusable {});
    let cursor = spawn(&mut engine, UiFocus::default());
    let drawn = boxes(&ui_at(&engine));
    assert_eq!(drawn.len(), 2, "{drawn:?}");

    let row_click = click(&mut engine, cursor, OVER_ROWS);
    assert_eq!(
        row_click.1.activation.map(|a| a.item),
        Some(s.id),
        "a row of the list activates the list item (the control)"
    );
    let before = focused(&engine, cursor);
    let (down, up) = click(&mut engine, cursor, centre(drawn[1].px));
    assert_eq!(down.hovered, Some(s.id));
    assert_eq!((down.item, up.activation), (None, None));
    assert_eq!(focused(&engine, cursor), before);
}

#[test]
fn the_wheel_over_the_thumb_the_track_and_the_empty_gutter_scrolls() {
    let mut engine = engine();
    let s = scroller(&mut engine, [100.0, 100.0], 5, None);
    // A gap leaves empty gutter between the rows and the bar.
    engine
        .world_mut()
        .get_mut::<UiLayout>(s.id)
        .unwrap()
        .unwrap()
        .gap = 6.0;
    let cursor = spawn(&mut engine, UiFocus::default());
    let drawn = boxes(&ui_at(&engine));
    let (track, thumb) = (drawn[0].px, drawn[1].px);
    let gutter = [track[0] - 3.0, track[1] + 40.0];
    assert!(!hit(&engine, s.id, gutter), "the gap is not the bar");
    let mut scroll = 0.0;
    for at in [centre(thumb), [track[0] + 4.0, track[1] + 95.0], gutter] {
        let result = ui_pointer_step(engine.world_mut(), cursor, wheel(at, -1.0), now());
        assert!(result.wheel_consumed, "at {at:?}");
        let to = layout_of(&engine, s.id).scroll;
        assert!(to > scroll, "at {at:?}: {scroll} -> {to}");
        scroll = to;
    }
}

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
fn a_bar_needs_a_group_and_a_layout() {
    let at = "/entities/0/components/UiScrollBar".to_string();
    for components in [
        "      UiScrollBar: {}\n",
        "      UiGroup: {}\n      UiScrollBar: {}\n",
    ] {
        let out = diagnostics(components);
        assert_eq!(found(&out), [("L1617", at.clone())], "{components}");
        assert_eq!(out[0].code, code::UI_GROUP_IGNORED);
    }
    // A layout with no group is reported for itself as well.
    let out = diagnostics("      UiLayout: {}\n      UiScrollBar: {}\n");
    let layout = "/entities/0/components/UiLayout".to_string();
    assert_eq!(found(&out), [("L1617", layout), ("L1617", at.clone())]);
    let clean = diagnostics("      UiGroup: {}\n      UiLayout: {}\n      UiScrollBar: {}\n");
    assert!(clean.is_empty(), "{:?}", found(&clean));
}

#[test]
fn a_bad_bar_is_l1698_with_its_field_pointer() {
    let out = diagnostics(
        "      UiGroup: {}\n      UiLayout: {}\n      UiScrollBar:\n        width: 0.0\n        min_thumb: -1.0\n",
    );
    let base = "/entities/0/components/UiScrollBar";
    let expected = vec![
        ("L1698", format!("{base}/width")),
        ("L1698", format!("{base}/min_thumb")),
    ];
    assert_eq!(found(&out), expected);
    assert_eq!(out[0].code, code::UI_SCROLL_BAR_INVALID);
}

// Dragging the bar. The default scroller at [100, 100] is 200 × 100 with a track at x 292..300,
// y 100..200 and a 40 tall thumb of 60 travel: 150 of scroll.

/// On the thumb at scroll 0, 20 below its top.
const THUMB: [f32; 2] = [296.0, 120.0];

fn hold(position: [f32; 2]) -> UiPointer {
    UiPointer {
        held: true,
        ..ui_pointer(position)
    }
}

fn step(engine: &mut Engine, cursor: EntityId, pointer: UiPointer) -> UiPointerResult {
    ui_pointer_step(engine.world_mut(), cursor, pointer, now())
}

fn scroll_of(engine: &Engine, id: EntityId) -> f32 {
    layout_of(engine, id).scroll
}

fn state_of(engine: &Engine, cursor: EntityId) -> UiPointerState {
    *engine
        .world()
        .get::<UiPointerState>(cursor)
        .unwrap()
        .expect("a pointer state")
}

/// A scroller with focusable rows and a cursor.
fn focus_rig() -> (Engine, Scroller, EntityId) {
    let mut engine = engine();
    let s = scroller(&mut engine, [100.0, 100.0], 5, None);
    add(&mut engine, s.id, UiFocusGroup::default());
    for &row in &s.rows {
        add(&mut engine, row, UiFocusable {});
    }
    let cursor = spawn(&mut engine, UiFocus::default());
    (engine, s, cursor)
}

#[test]
fn dragging_the_thumb_of_a_column_follows_the_pointer_past_both_ends_and_back() {
    let mut engine = engine();
    let s = scroller(&mut engine, [100.0, 100.0], 5, None);
    let cursor = spawn(&mut engine, UiFocus::default());
    let before = layout_of(&engine, s.id);

    // A still press, and a still hold, write nothing.
    let down = step(&mut engine, cursor, press(THUMB));
    assert_eq!(down.hovered, Some(s.id));
    assert_eq!(layout_of(&engine, s.id), before);
    step(&mut engine, cursor, hold(THUMB));
    assert_eq!(layout_of(&engine, s.id), before);
    assert_eq!(state_of(&engine, cursor).thumb_grab, Some(20.0));

    // The pointer may leave the bar sideways: 60 of travel is 150 of scroll.
    step(&mut engine, cursor, hold([500.0, 150.0]));
    assert!(near(scroll_of(&engine, s.id), 75.0));
    assert_thumb_at(&engine, 75.0);
    step(&mut engine, cursor, hold([500.0, 900.0]));
    assert!(near(scroll_of(&engine, s.id), 150.0));
    step(&mut engine, cursor, hold([500.0, -300.0]));
    assert_eq!(scroll_of(&engine, s.id), 0.0);
    step(&mut engine, cursor, hold([296.0, 130.0]));
    assert!(near(scroll_of(&engine, s.id), 25.0));
    let up = step(&mut engine, cursor, release([296.0, 130.0]));
    assert!(near(scroll_of(&engine, s.id), 25.0));
    assert_eq!(up.activation, None);
    assert!(up.consumed);
    assert_eq!(state_of(&engine, cursor).thumb_grab, None);
    // A hold after the release is no drag.
    step(&mut engine, cursor, hold([500.0, 900.0]));
    assert!(near(scroll_of(&engine, s.id), 25.0));
}

#[test]
fn dragging_the_thumb_of_a_row_follows_the_pointer() {
    let mut engine = engine();
    let s = scroller(&mut engine, [100.0, 100.0], 5, None);
    engine
        .world_mut()
        .get_mut::<UiLayout>(s.id)
        .unwrap()
        .unwrap()
        .direction = UiLayoutDirection::Row;
    let cursor = spawn(&mut engine, UiFocus::default());
    // 500 of content in 200: an 80 long thumb of 120 travel and 300 of scroll, along the bottom.
    let drawn = boxes(&ui_at(&engine));
    let (track, thumb) = (drawn[0].px, drawn[1].px);
    assert!(near(track[2], 200.0) && near(thumb[2], 80.0), "{drawn:?}");
    let y = thumb[1] + 4.0;
    step(&mut engine, cursor, press([thumb[0] + 40.0, y]));
    step(&mut engine, cursor, hold([thumb[0] + 100.0, 700.0]));
    assert!(near(scroll_of(&engine, s.id), 150.0));
    step(&mut engine, cursor, hold([1000.0, y]));
    assert!(near(scroll_of(&engine, s.id), 300.0));
    step(&mut engine, cursor, hold([-50.0, y]));
    assert_eq!(scroll_of(&engine, s.id), 0.0);
    step(&mut engine, cursor, release([thumb[0] + 40.0 + 12.0, y]));
    assert!(near(scroll_of(&engine, s.id), 30.0));
}

#[test]
fn a_press_on_the_track_centres_the_thumb_and_continues_as_a_drag() {
    let mut engine = engine();
    let s = scroller(&mut engine, [100.0, 100.0], 5, None);
    let cursor = spawn(&mut engine, UiFocus::default());
    let centre_y = |engine: &Engine| {
        let drawn = boxes(&ui_at(engine));
        drawn[1].px[1] + drawn[1].px[3] * 0.5
    };

    step(&mut engine, cursor, press([296.0, 170.0]));
    assert!(near(scroll_of(&engine, s.id), 125.0));
    assert!(near(centre_y(&engine), 170.0), "centred under the pointer");
    assert_eq!(state_of(&engine, cursor).thumb_grab, Some(20.0));
    step(&mut engine, cursor, hold([296.0, 150.0]));
    assert!(near(scroll_of(&engine, s.id), 75.0));
    step(&mut engine, cursor, release([296.0, 150.0]));

    // Near the ends the thumb cannot centre and clamps.
    step(&mut engine, cursor, press([296.0, 198.0]));
    assert!(near(scroll_of(&engine, s.id), 150.0));
    step(&mut engine, cursor, release([296.0, 198.0]));
    step(&mut engine, cursor, press([296.0, 160.0]));
    step(&mut engine, cursor, release([296.0, 160.0]));
    step(&mut engine, cursor, press([296.0, 197.0]));
    step(&mut engine, cursor, release([296.0, 197.0]));
    step(&mut engine, cursor, press([296.0, 102.0]));
    assert_eq!(scroll_of(&engine, s.id), 0.0);
    step(&mut engine, cursor, release([296.0, 102.0]));

    // Press and release in one tick on the track still jumps.
    let both = UiPointer {
        pressed: true,
        released: true,
        ..ui_pointer([296.0, 170.0])
    };
    let result = step(&mut engine, cursor, both);
    assert!(near(scroll_of(&engine, s.id), 125.0));
    assert!(result.consumed && result.activation.is_none());
    assert_eq!(state_of(&engine, cursor).thumb_grab, None);
}

#[test]
fn a_drag_off_the_bar_over_rows_focuses_selects_and_activates_nothing() {
    let mut engine = engine();
    let s = scroller(&mut engine, [100.0, 100.0], 0, None);
    add(&mut engine, s.id, UiFocusGroup::default());
    let list = spawn(
        &mut engine,
        UiList {
            items: (0..12)
                .map(|i| UiListItem {
                    text: format!("ITEM {i}"),
                    ..UiListItem::default()
                })
                .collect(),
            group: Some(s.id),
            ..UiList::default()
        },
    );
    add(&mut engine, list, UiFocusable {});
    let cursor = spawn(&mut engine, UiFocus::default());
    let clicked = click(&mut engine, cursor, OVER_ROWS);
    assert_eq!(clicked.1.activation.map(|a| a.item), Some(list));
    let selected = |engine: &Engine| {
        engine
            .world()
            .get::<UiList>(list)
            .unwrap()
            .unwrap()
            .selected
    };
    let (focus, line) = (focused(&engine, cursor), selected(&engine));
    assert_eq!(focus, Some(list));
    let drawn = boxes(&ui_at(&engine));
    assert_eq!(drawn.len(), 2, "the list overflows: {drawn:?}");

    step(&mut engine, cursor, press(centre(drawn[1].px)));
    for y in [125.0, 150.0, 175.0, 190.0, 125.0] {
        let held = step(&mut engine, cursor, hold([150.0, y]));
        assert_eq!((held.item, held.activation, held.drag), (None, None, None));
        assert!(held.consumed);
        assert_eq!(focused(&engine, cursor), focus);
        assert_eq!(selected(&engine), line);
    }
    let up = step(&mut engine, cursor, release([150.0, 125.0]));
    assert_eq!((up.activation, up.drop), (None, None));
    assert!(up.hovered.is_some(), "hover still reports what is under it");
    assert_eq!((focused(&engine, cursor), selected(&engine)), (focus, line));
}

#[test]
fn a_drag_released_on_the_bars_own_focus_item_activates_nothing() {
    let mut engine = engine();
    let outer = spawn(
        &mut engine,
        UiGroup {
            offset: [100.0, 100.0],
            size: [200.0, 100.0],
            ..UiGroup::default()
        },
    );
    add(&mut engine, outer, UiLayout::default());
    add(&mut engine, outer, UiFocusGroup::default());
    let s = scroller(&mut engine, [0.0, 0.0], 5, Some(outer));
    add(&mut engine, s.id, UiFocusable {});
    let cursor = spawn(&mut engine, UiFocus::default());
    let drawn = boxes(&ui_at(&engine));
    step(&mut engine, cursor, press(centre(drawn[1].px)));
    step(&mut engine, cursor, hold(OVER_ROWS));
    let up = step(&mut engine, cursor, release(OVER_ROWS));
    assert_eq!(up.activation, None);
    assert_eq!(up.hovered, Some(s.rows[0]));
}

#[test]
fn pressing_the_bar_of_draggable_rows_starts_no_drag() {
    let (mut engine, s, cursor) = focus_rig();
    for &row in &s.rows {
        add(
            &mut engine,
            row,
            UiDraggable {
                payload: "row".to_string(),
                threshold: 8.0,
                ghost: None,
            },
        );
    }
    step(&mut engine, cursor, press(THUMB));
    for at in [[200.0, 140.0], [150.0, 160.0], [150.0, 700.0]] {
        let held = step(&mut engine, cursor, hold(at));
        assert_eq!(held.drag, None, "at {at:?}");
        assert!(!state_of(&engine, cursor).dragging);
    }
    let up = step(&mut engine, cursor, release([150.0, 700.0]));
    assert_eq!((up.drop, up.activation), (None, None));
    assert_eq!(focused(&engine, cursor), None);
}

/// The thumb's drawn centre at scroll 0 and the pixel vector it travels over the whole scroll.
fn thumb_run(engine: &mut Engine, id: EntityId) -> ([f32; 2], [f32; 2]) {
    let max = {
        set_scroll(engine, id, 1e9);
        let _ = ui_at(engine);
        let end = boxes(&ui_at(engine))[1].origin;
        set_scroll(engine, id, 0.0);
        end
    };
    let start = boxes(&ui_at(engine))[1].origin;
    (start, [max[0] - start[0], max[1] - start[1]])
}

fn drag_along_the_run(engine: &mut Engine, id: EntityId) {
    let cursor = spawn(engine, UiFocus::default());
    let (start, run) = thumb_run(engine, id);
    assert!(run[0].abs() + run[1].abs() > 10.0, "{run:?}");
    let on = |f: f32| [start[0] + run[0] * f, start[1] + run[1] * f];
    let down = step(engine, cursor, press(start));
    assert_eq!(down.hovered, Some(id));
    assert_eq!(scroll_of(engine, id), 0.0);
    for (f, scroll) in [(0.5, 75.0), (1.4, 150.0), (-0.4, 0.0), (0.2, 30.0)] {
        step(engine, cursor, hold(on(f)));
        assert!(near(scroll_of(engine, id), scroll), "at {f}");
    }
    step(engine, cursor, release(on(0.2)));
    assert!(near(scroll_of(engine, id), 30.0));
}

#[test]
fn a_scaled_and_turned_group_drags_along_its_drawn_track() {
    let mut engine = engine();
    let s = scroller(&mut engine, [100.0, 100.0], 5, None);
    let group = engine
        .world_mut()
        .get_mut::<UiGroup>(s.id)
        .unwrap()
        .unwrap();
    group.scale = 2.0;
    group.rotation = 90.0;
    drag_along_the_run(&mut engine, s.id);
}

#[test]
fn a_world_anchored_group_drags_along_its_drawn_track() {
    let mut engine = engine();
    let target = spawn(
        &mut engine,
        ludion_engine::components::Transform {
            translation: [1.0, 0.5, 0.0],
            ..ludion_engine::components::Transform::default()
        },
    );
    let s = scroller(&mut engine, [100.0, 100.0], 5, None);
    add(&mut engine, s.id, UiWorldAnchor::new(target));
    drag_along_the_run(&mut engine, s.id);
}

#[test]
fn an_inner_bar_inside_an_outer_scroller_with_a_bar_takes_the_press_drawn_on_top() {
    let mut engine = engine();
    let outer = scroller(&mut engine, [100.0, 100.0], 0, None);
    // The inner scroller fills the outer's box, so its bar sits right over the outer one's.
    let inner = scroller(&mut engine, [0.0, 0.0], 5, Some(outer.id));
    let more = row(&mut engine, outer.id, 0);
    add(
        &mut engine,
        more,
        UiRect {
            size: [100.0, 400.0],
            group: Some(outer.id),
            ..UiRect::default()
        },
    );
    let cursor = spawn(&mut engine, UiFocus::default());
    let drawn = boxes(&ui_at(&engine));
    assert_eq!(drawn.len(), 4, "two bars: {drawn:?}");
    // The outer bar draws over the inner one that shares its topmost row.
    let top = step(&mut engine, cursor, hold(centre(drawn[3].px))).hovered;
    let (list_a, list_b) = (scroll_of(&engine, inner.id), scroll_of(&engine, outer.id));
    assert_eq!((list_a, list_b), (0.0, 0.0));
    let owner = top.expect("the bar is under the pointer");
    let (grabbed, other) = if owner == outer.id {
        (outer.id, inner.id)
    } else {
        (inner.id, outer.id)
    };
    step(&mut engine, cursor, press(centre(drawn[3].px)));
    step(&mut engine, cursor, hold([500.0, 900.0]));
    assert!(
        scroll_of(&engine, grabbed) > 0.0,
        "the drawn-on-top bar moves"
    );
    assert_eq!(scroll_of(&engine, other), 0.0, "and only that list");
}

#[test]
fn a_bar_that_goes_away_while_held_moves_nothing_and_the_release_activates_nothing() {
    for gone in ["bar", "list", "hidden", "fits"] {
        let (mut engine, s, cursor) = focus_rig();
        step(&mut engine, cursor, press(THUMB));
        step(&mut engine, cursor, hold([296.0, 150.0]));
        let scroll = scroll_of(&engine, s.id);
        assert!(near(scroll, 75.0));
        match gone {
            "bar" => {
                engine
                    .world_mut()
                    .remove::<UiScrollBar>(s.id)
                    .expect("removes");
            }
            "list" => engine.world_mut().despawn(s.id).expect("despawns"),
            "hidden" => {
                engine
                    .world_mut()
                    .get_mut::<UiGroup>(s.id)
                    .unwrap()
                    .unwrap()
                    .visible = false;
            }
            _ => {
                for &row in &s.rows[2..] {
                    engine.world_mut().despawn(row).expect("despawns");
                }
            }
        }
        for at in [[296.0, 190.0], [150.0, 125.0]] {
            step(&mut engine, cursor, hold(at));
            if gone != "list" {
                assert!(
                    near(scroll_of(&engine, s.id), scroll) || gone == "fits",
                    "{gone}"
                );
            }
        }
        assert_eq!(state_of(&engine, cursor).thumb_grab, Some(20.0), "{gone}");
        let up = step(&mut engine, cursor, release([150.0, 125.0]));
        assert_eq!(up.activation, None, "{gone}");
        assert_eq!(state_of(&engine, cursor).thumb_grab, None, "{gone}");
        assert_eq!(focused(&engine, cursor), None, "{gone}");
    }
}

#[test]
fn a_bar_that_returns_continues_the_drag() {
    let (mut engine, s, cursor) = focus_rig();
    step(&mut engine, cursor, press(THUMB));
    engine
        .world_mut()
        .get_mut::<UiGroup>(s.id)
        .unwrap()
        .unwrap()
        .visible = false;
    step(&mut engine, cursor, hold([296.0, 150.0]));
    assert_eq!(scroll_of(&engine, s.id), 0.0);
    engine
        .world_mut()
        .get_mut::<UiGroup>(s.id)
        .unwrap()
        .unwrap()
        .visible = true;
    step(&mut engine, cursor, hold([296.0, 150.0]));
    assert!(near(scroll_of(&engine, s.id), 75.0));
}

#[test]
fn content_that_grows_while_held_keeps_the_thumb_under_the_pointer() {
    let (mut engine, s, cursor) = focus_rig();
    step(&mut engine, cursor, press(THUMB));
    for _ in 0..5 {
        row(&mut engine, s.id, 0);
    }
    step(&mut engine, cursor, hold([296.0, 150.0]));
    let thumb = boxes(&ui_at(&engine))[1].px;
    assert!(
        thumb[1] <= 150.0 && 150.0 <= thumb[1] + thumb[3],
        "the thumb {thumb:?} is under the pointer"
    );
}

#[test]
fn a_non_finite_position_moves_nothing() {
    let (mut engine, s, cursor) = focus_rig();
    step(&mut engine, cursor, press(THUMB));
    for at in [
        [f32::NAN, 150.0],
        [296.0, f32::NAN],
        [f32::INFINITY, f32::INFINITY],
    ] {
        step(&mut engine, cursor, hold(at));
        assert_eq!(scroll_of(&engine, s.id), 0.0, "{at:?}");
        assert_eq!(state_of(&engine, cursor).thumb_grab, Some(20.0), "{at:?}");
    }
    step(&mut engine, cursor, hold([296.0, 150.0]));
    assert!(near(scroll_of(&engine, s.id), 75.0));
}

#[test]
fn the_wheel_while_grabbed_scrolls_nothing_and_is_consumed() {
    let (mut engine, s, cursor) = focus_rig();
    step(&mut engine, cursor, press(THUMB));
    for at in [THUMB, [150.0, 120.0]] {
        let pointer = UiPointer {
            wheel: [0.0, -2.0],
            ..hold(at)
        };
        let result = step(&mut engine, cursor, pointer);
        assert!(result.wheel_consumed, "at {at:?}");
        assert!(state_of(&engine, cursor).wheel_consumed);
        let quiet = step(&mut engine, cursor, hold(at));
        assert!(!quiet.wheel_consumed);
    }
    assert_eq!(scroll_of(&engine, s.id), 0.0, "the wheel moved nothing");
    let release_with_wheel = UiPointer {
        wheel: [0.0, -2.0],
        ..release(THUMB)
    };
    assert!(step(&mut engine, cursor, release_with_wheel).wheel_consumed);
    assert_eq!(scroll_of(&engine, s.id), 0.0);
}

#[test]
fn the_drag_wins_over_a_pad_scroll_on_the_next_pointer_step() {
    let (mut engine, s, cursor) = focus_rig();
    step(&mut engine, cursor, ui_pointer(OVER_ROWS));
    step(&mut engine, cursor, press(THUMB));
    for _ in 0..3 {
        let nav = UiFocusNav {
            down: true,
            ..UiFocusNav::default()
        };
        ui_focus_step(engine.world_mut(), cursor, nav, TickRate::DEFAULT);
        ui_focus_step(
            engine.world_mut(),
            cursor,
            UiFocusNav::default(),
            TickRate::DEFAULT,
        );
    }
    assert!(scroll_of(&engine, s.id) > 0.0, "the pad scrolled the list");
    step(&mut engine, cursor, hold(THUMB));
    assert_eq!(
        scroll_of(&engine, s.id),
        0.0,
        "the drag put the thumb back under the pointer"
    );
}

#[test]
fn a_sim_cursor_ranking_a_sim_bar_ignores_presentation_rows() {
    let mut engine = engine();
    let s = scroller(&mut engine, [100.0, 100.0], 5, None);
    let cover = engine.world_mut().spawn_presentation();
    engine
        .world_mut()
        .insert(
            cover,
            UiRect {
                fill: true,
                order: 100,
                ..UiRect::default()
            },
        )
        .unwrap();
    let cursor = spawn(&mut engine, UiFocus::default());
    let down = step(&mut engine, cursor, press(THUMB));
    assert_eq!(down.hovered, Some(s.id));
    step(&mut engine, cursor, hold([296.0, 150.0]));
    assert!(near(scroll_of(&engine, s.id), 75.0));
}

#[test]
fn a_session_that_never_touches_a_bar_serialises_no_thumb_grab() {
    let (mut engine, s, cursor) = focus_rig();
    click(&mut engine, cursor, OVER_ROWS);
    let state = serde_json::to_value(state_of(&engine, cursor)).unwrap();
    assert!(state.get("thumb_grab").is_none(), "{state}");
    step(&mut engine, cursor, press(THUMB));
    let state = serde_json::to_value(state_of(&engine, cursor)).unwrap();
    assert_eq!(state["thumb_grab"], 20.0);
    step(&mut engine, cursor, release(THUMB));
    let state = serde_json::to_value(state_of(&engine, cursor)).unwrap();
    assert!(state.get("thumb_grab").is_none(), "{state}");
    assert_eq!(scroll_of(&engine, s.id), 0.0);
}

/// Drives every cursor from the frame number: a thumb press, a drag past both ends, a release and
/// a track click, every 40 frames.
fn bar_driver(world: &mut World, ctx: &SystemCtx) {
    let cursors: Vec<EntityId> = world.query_ids::<(&UiFocus,)>().map(|(id, _)| id).collect();
    let f = ctx.frame.0 % 40;
    let y = 120.0 + (f as f32 - 5.0) * 12.0 * if f < 15 { 1.0 } else { -1.0 };
    let pointer = UiPointer {
        position: if f == 5 {
            THUMB
        } else if (6..=25).contains(&f) {
            [250.0, y]
        } else {
            [296.0, 170.0]
        },
        viewport: HD,
        pressed: f == 5 || f == 30,
        held: (5..25).contains(&f) || f == 30,
        released: f == 25 || f == 31,
        ..UiPointer::default()
    };
    for cursor in cursors {
        ui_pointer_step(world, cursor, pointer, ctx.time);
    }
}

fn scripted_bare() -> Engine {
    let mut engine = Engine::builder()
        .system("bar_driver", bar_driver)
        .build()
        .expect("boots");
    engine.load_inline_scene(SCENE).expect("the scene loads");
    engine
}

fn scripted() -> Engine {
    let mut engine = scripted_bare();
    let s = scroller(&mut engine, [100.0, 100.0], 5, None);
    add(&mut engine, s.id, UiFocusGroup::default());
    spawn(&mut engine, UiFocus::default());
    engine
}

fn trace(engine: &mut Engine, n: u64) -> Vec<u64> {
    (0..n)
        .map(|_| {
            engine.advance_live();
            engine.world_hash().unwrap().as_u64()
        })
        .collect()
}

#[test]
fn a_bar_drag_has_the_same_hash_trace_on_rerun_and_at_1_and_8_threads() {
    let a = trace(&mut scripted(), 120);
    assert_eq!(a, trace(&mut scripted(), 120));
    assert!(a.windows(2).any(|w| w[0] != w[1]), "the script moves state");
    let one = ludion_core::par::with_threads(1, || trace(&mut scripted(), 120));
    let eight = ludion_core::par::with_threads(8, || trace(&mut scripted(), 120));
    assert_eq!(one, eight);
}

#[test]
fn a_snapshot_restore_taken_mid_drag_continues() {
    let whole = trace(&mut scripted(), 120);
    let mut first = scripted();
    let split = 12;
    assert_eq!(trace(&mut first, split as u64), whole[..split]);
    let grabbed = first
        .world_mut()
        .query_ids::<(&UiPointerState,)>()
        .map(|(_, (s,))| s.thumb_grab)
        .next()
        .expect("a cursor state");
    assert!(grabbed.is_some(), "the snapshot lands mid-drag");
    let snapshot = match first.execute(Command::EngineSnapshot).unwrap().body {
        ResponseBody::Snapshot { snapshot } => snapshot,
        other => panic!("expected a snapshot, got {other:?}"),
    };
    let mut restored = scripted_bare();
    restored
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .expect("restores");
    assert_eq!(
        trace(&mut restored, (whole.len() - split) as u64),
        whole[split..]
    );
}

/// The drawn thumb's centre in render pixels.
fn thumb_centre(engine: &Engine) -> [f32; 2] {
    centre(boxes(&ui_at(engine))[1].px)
}

/// A scroller of five rows 100000 tall: 1e-3 of thumb travel is several units of scroll.
fn long_scroller(engine: &mut Engine) -> Scroller {
    let id = scroller(engine, [100.0, 100.0], 0, None).id;
    let rows = (0..5)
        .map(|_| {
            spawn(
                engine,
                UiRect {
                    size: [100.0, 100_000.0],
                    group: Some(id),
                    ..UiRect::default()
                },
            )
        })
        .collect();
    Scroller { id, rows }
}

/// 500000 of content in a view of 100.
const LONG_MAX: f32 = 499_900.0;

#[test]
fn a_drag_past_either_end_reaches_it_on_a_list_too_long_for_the_thumb_to_resolve() {
    for (stored, past, end) in [(LONG_MAX - 3.0, 900.0, LONG_MAX), (3.0, -300.0, 0.0)] {
        let mut engine = engine();
        let s = long_scroller(&mut engine);
        let cursor = spawn(&mut engine, UiFocus::default());
        set_scroll(&mut engine, s.id, stored);
        let grab = thumb_centre(&engine);
        step(&mut engine, cursor, press(grab));
        assert_eq!(
            scroll_of(&engine, s.id),
            stored,
            "a still press writes nothing"
        );
        step(&mut engine, cursor, hold([500.0, past]));
        assert_eq!(scroll_of(&engine, s.id), end);
    }
}

#[test]
fn a_still_press_at_either_end_writes_nothing() {
    for end in [0.0, LONG_MAX] {
        let mut engine = engine();
        let s = long_scroller(&mut engine);
        let cursor = spawn(&mut engine, UiFocus::default());
        set_scroll(&mut engine, s.id, end);
        let grab = thumb_centre(&engine);
        step(&mut engine, cursor, press(grab));
        step(&mut engine, cursor, hold(grab));
        assert_eq!(scroll_of(&engine, s.id), end);
    }
}

#[test]
fn a_thumb_with_no_travel_scrolls_nothing() {
    let mut engine = engine();
    let s = scroller(&mut engine, [100.0, 100.0], 0, None);
    add(&mut engine, s.id, UiFocusGroup::default());
    for _ in 0..10 {
        let id = spawn(
            &mut engine,
            UiRect {
                size: [100.0, 40.0],
                group: Some(s.id),
                ..UiRect::default()
            },
        );
        add(&mut engine, id, UiFocusable {});
    }
    engine
        .world_mut()
        .get_mut::<UiScrollBar>(s.id)
        .unwrap()
        .unwrap()
        .min_thumb = 500.0;
    set_scroll(&mut engine, s.id, 30.0);
    let cursor = spawn(&mut engine, UiFocus::default());
    let (_, track, thumb) = thumb(&engine);
    assert_eq!(track, thumb, "the thumb fills the track");

    let at = [296.0, 150.0];
    for pointer in [
        press(at),
        hold(at),
        hold([296.0, 900.0]),
        hold([296.0, -300.0]),
        release([296.0, -300.0]),
    ] {
        let result = step(&mut engine, cursor, pointer);
        assert_eq!(scroll_of(&engine, s.id), 30.0, "{pointer:?}");
        assert_eq!(result.activation, None, "{pointer:?}");
        assert_eq!(focused(&engine, cursor), None, "{pointer:?}");
    }
}

fn pad_down() -> UiFocusNav {
    UiFocusNav {
        down: true,
        ..UiFocusNav::default()
    }
}

/// Pad presses until a focus step reports it scrolled the list; the rig's mouse rests over row 0.
fn pad_scroll(engine: &mut Engine, cursor: EntityId, s: &Scroller) {
    for _ in 0..8 {
        ui_focus_step(engine.world_mut(), cursor, pad_down(), TickRate::DEFAULT);
        if engine
            .world()
            .get::<UiFocusState>(cursor)
            .unwrap()
            .is_some_and(|f| f.scrolled)
        {
            assert!(scroll_of(engine, s.id) > 0.0);
            return;
        }
        ui_focus_step(
            engine.world_mut(),
            cursor,
            UiFocusNav::default(),
            TickRate::DEFAULT,
        );
    }
    panic!("the pad never scrolled");
}

fn scrolled_flag(engine: &Engine, cursor: EntityId) -> bool {
    engine
        .world()
        .get::<UiFocusState>(cursor)
        .unwrap()
        .is_some_and(|f| f.scrolled)
}

/// Moves the mouse down the list to the first row other than the one under `OVER_ROWS`, returning it.
fn row_other_than_under_rest(engine: &mut Engine, cursor: EntityId) -> EntityId {
    let rest = step(engine, cursor, ui_pointer(OVER_ROWS)).item;
    [115.0, 140.0, 165.0, 190.0]
        .into_iter()
        .find_map(|y| {
            step(engine, cursor, ui_pointer([150.0, y]))
                .item
                .filter(|&item| Some(item) != rest)
        })
        .expect("another row under the mouse")
}

#[test]
fn a_pad_scroll_that_only_pointer_steps_follow_does_not_stick() {
    let (mut engine, s, cursor) = focus_rig();
    step(&mut engine, cursor, ui_pointer(OVER_ROWS));
    pad_scroll(&mut engine, cursor, &s);
    let pad_focus = focused(&engine, cursor);
    assert!(scrolled_flag(&engine, cursor));

    // The first pointer step reads the flag and keeps the pad's focus under the resting mouse.
    step(&mut engine, cursor, ui_pointer(OVER_ROWS));
    assert!(
        !scrolled_flag(&engine, cursor),
        "the pointer step cleared it"
    );
    assert_eq!(focused(&engine, cursor), pad_focus);

    // The next tick, a mouse moved to another row takes focus.
    let item = row_other_than_under_rest(&mut engine, cursor);
    assert_eq!(focused(&engine, cursor), Some(item));
}

#[test]
fn either_call_order_keeps_the_pads_focus_under_a_resting_mouse() {
    for pointer_first in [false, true] {
        let (mut engine, s, cursor) = focus_rig();
        step(&mut engine, cursor, ui_pointer(OVER_ROWS));
        for _ in 0..4 {
            for nav in [pad_down(), UiFocusNav::default()] {
                if pointer_first {
                    step(&mut engine, cursor, ui_pointer(OVER_ROWS));
                }
                ui_focus_step(engine.world_mut(), cursor, nav, TickRate::DEFAULT);
                if !pointer_first {
                    step(&mut engine, cursor, ui_pointer(OVER_ROWS));
                }
            }
        }
        assert!(
            scroll_of(&engine, s.id) > 0.0,
            "pointer_first {pointer_first}"
        );
        assert_ne!(
            focused(&engine, cursor),
            Some(s.rows[0]),
            "pointer_first {pointer_first}: the mouse took focus back"
        );
    }
}

/// Pad presses for the first frames, then pointer steps alone.
fn pad_then_pointer_driver(world: &mut World, ctx: &SystemCtx) {
    let cursors: Vec<EntityId> = world.query_ids::<(&UiFocus,)>().map(|(id, _)| id).collect();
    let f = ctx.frame.0;
    let y = if f > 30 { 190.0 } else { 125.0 };
    for cursor in cursors {
        if f <= 20 {
            let nav = UiFocusNav {
                down: f.is_multiple_of(2),
                ..UiFocusNav::default()
            };
            ui_focus_step(world, cursor, nav, ctx.time.rate());
        }
        ui_pointer_step(world, cursor, ui_pointer([150.0, y]), ctx.time);
    }
}

fn pad_then_pointer() -> Engine {
    let mut engine = Engine::builder()
        .system("pad_then_pointer", pad_then_pointer_driver)
        .build()
        .expect("boots");
    engine.load_inline_scene(SCENE).expect("the scene loads");
    let s = scroller(&mut engine, [100.0, 100.0], 5, None);
    add(&mut engine, s.id, UiFocusGroup::default());
    for &row in &s.rows {
        add(&mut engine, row, UiFocusable {});
    }
    spawn(&mut engine, UiFocus::default());
    engine
}

#[test]
fn a_pad_scroll_followed_by_pointer_steps_repeats_its_hash_trace() {
    let a = trace(&mut pad_then_pointer(), 60);
    assert_eq!(a, trace(&mut pad_then_pointer(), 60));
    assert!(a.windows(2).any(|w| w[0] != w[1]));
}
