//! `UiSlider`: the track, fill and thumb extract draws from a `UiValue`, the box `ui_hit` and the
//! pointer read, its place in the draw order beside a scroll bar and the wheel, and its
//! diagnostics.

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::ids::EntityId;
use ludion_core::time::{SimTime, TickRate};
use ludion_engine::components::{
    Anchor, UiClipShape, UiEase, UiFocus, UiFocusGroup, UiFocusState, UiFocusable, UiGroup,
    UiLayout, UiRect, UiScrollBar, UiText, UiTween, UiTweenField, UiTweenRepeat, UiTweenTrack,
    UiWorldAnchor,
};
use ludion_engine::ui::{
    UiFocusNav, UiPointer, UiPointerResult, ui_focus_step, ui_hit, ui_pick, ui_pointer_step,
};
use ludion_engine::{Engine, UiSlider, UiSliderDirection, UiValue, extract_at};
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
const WIDE: [f32; 2] = [200.0, 24.0];
const TALL: [f32; 2] = [24.0, 200.0];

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

fn ui_in(engine: &Engine, viewport: (u32, u32)) -> Vec<UiInstance> {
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

fn ui_at(engine: &Engine) -> Vec<UiInstance> {
    ui_in(engine, HD)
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

/// Every drawn rounded box (a slider's track, fill and thumb, a bar's track and thumb), in draw
/// order.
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

fn drawn(engine: &Engine) -> Vec<Drawn> {
    boxes(&ui_at(engine))
}

/// The draw index of every rect and of every text row.
fn rects_and_texts(ui: &[UiInstance]) -> (Vec<usize>, Vec<usize>) {
    let at = |wanted: fn(&UiInstance) -> bool| {
        ui.iter()
            .enumerate()
            .filter_map(|(index, row)| wanted(row).then_some(index))
            .collect()
    };
    (
        at(|row| matches!(row, UiInstance::Rect { .. })),
        at(|row| matches!(row, UiInstance::Text { .. })),
    )
}

#[track_caller]
fn assert_px(rows: &[Drawn], expected: &[[f32; 4]]) {
    let found: Vec<[f32; 4]> = rows.iter().map(|r| r.px).collect();
    assert_eq!(found.len(), expected.len(), "{found:?}");
    for (a, b) in found.iter().zip(expected) {
        assert!(
            a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-3),
            "{found:?}, expected {expected:?}"
        );
    }
}

fn value(value: f64) -> UiValue {
    UiValue {
        value,
        ..UiValue::default()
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

/// A slider entity over `group` showing `at` of the default range.
fn slider(engine: &mut Engine, group: UiGroup, at: f64) -> EntityId {
    let direction = if group.size[1] > 100.0 {
        UiSliderDirection::Vertical
    } else {
        UiSliderDirection::Horizontal
    };
    let id = spawn(engine, group);
    add(engine, id, value(at));
    add(
        engine,
        id,
        UiSlider {
            direction,
            ..UiSlider::default()
        },
    );
    id
}

fn set_value(engine: &mut Engine, id: EntityId, at: f64) {
    engine
        .world_mut()
        .get_mut::<UiValue>(id)
        .unwrap()
        .unwrap()
        .value = at;
}

fn slider_of(engine: &mut Engine, id: EntityId) -> &mut UiSlider {
    engine.world_mut().get_mut::<UiSlider>(id).unwrap().unwrap()
}

fn centre(px: [f32; 4]) -> [f32; 2] {
    [px[0] + px[2] * 0.5, px[1] + px[3] * 0.5]
}

fn hit(engine: &Engine, id: EntityId, at: [f32; 2]) -> bool {
    ui_hit(engine.world(), id, HD, at, now())
}

fn pick(engine: &Engine, at: [f32; 2]) -> Option<EntityId> {
    ui_pick(engine.world(), HD, at, now())
}

fn ui_pointer(position: [f32; 2]) -> UiPointer {
    UiPointer {
        position,
        viewport: HD,
        ..UiPointer::default()
    }
}

fn step(engine: &mut Engine, cursor: EntityId, pointer: UiPointer) -> UiPointerResult {
    ui_pointer_step(engine.world_mut(), cursor, pointer, now())
}

fn click(
    engine: &mut Engine,
    cursor: EntityId,
    at: [f32; 2],
) -> (UiPointerResult, UiPointerResult) {
    let press = UiPointer {
        pressed: true,
        held: true,
        ..ui_pointer(at)
    };
    let release = UiPointer {
        released: true,
        ..ui_pointer(at)
    };
    let down = step(engine, cursor, press);
    let up = step(engine, cursor, release);
    (down, up)
}

#[test]
fn a_horizontal_slider_draws_its_value_along_the_box() {
    let mut engine = engine();
    let id = slider(&mut engine, group([100.0, 100.0], WIDE), 0.0);
    let track = [108.0, 108.0, 184.0, 8.0];
    assert_px(&drawn(&engine), &[track, [100.0, 104.0, 16.0, 16.0]]);
    set_value(&mut engine, id, 50.0);
    let fill = [108.0, 108.0, 92.0, 8.0];
    assert_px(&drawn(&engine), &[track, fill, [192.0, 104.0, 16.0, 16.0]]);
    set_value(&mut engine, id, 100.0);
    let fill = [108.0, 108.0, 184.0, 8.0];
    assert_px(&drawn(&engine), &[track, fill, [284.0, 104.0, 16.0, 16.0]]);
    let rows = drawn(&engine);
    let colors: Vec<[f32; 4]> = rows.iter().map(|r| r.fill).collect();
    assert_eq!(
        colors,
        [[0.0, 0.0, 0.0, 0.4], [1.0, 1.0, 1.0, 0.4], [1.0; 4]]
    );
}

#[test]
fn a_vertical_slider_has_its_minimum_at_the_bottom() {
    let mut engine = engine();
    let id = slider(&mut engine, group([100.0, 100.0], TALL), 0.0);
    let track = [108.0, 108.0, 8.0, 184.0];
    assert_px(&drawn(&engine), &[track, [104.0, 284.0, 16.0, 16.0]]);
    set_value(&mut engine, id, 50.0);
    let fill = [108.0, 200.0, 8.0, 92.0];
    assert_px(&drawn(&engine), &[track, fill, [104.0, 192.0, 16.0, 16.0]]);
    set_value(&mut engine, id, 100.0);
    let fill = [108.0, 108.0, 8.0, 184.0];
    assert_px(&drawn(&engine), &[track, fill, [104.0, 100.0, 16.0, 16.0]]);
}

#[test]
fn the_drawing_follows_the_exact_fraction_and_scales_with_the_viewport() {
    let mut engine = engine();
    let id = slider(&mut engine, group([100.0, 100.0], WIDE), 12.5);
    engine
        .world_mut()
        .get_mut::<UiValue>(id)
        .unwrap()
        .unwrap()
        .step = 10.0;
    let off_grid = [
        [108.0, 108.0, 184.0, 8.0],
        [108.0, 108.0, 23.0, 8.0],
        [123.0, 104.0, 16.0, 16.0],
    ];
    assert_px(&drawn(&engine), &off_grid);
    let small = boxes(&ui_in(&engine, (1280, 720)));
    assert_px(&small, &off_grid.map(|px| px.map(|v| v * 2.0 / 3.0)));

    set_value(&mut engine, id, -50.0);
    assert_px(
        &drawn(&engine),
        &[[108.0, 108.0, 184.0, 8.0], [100.0, 104.0, 16.0, 16.0]],
    );
    set_value(&mut engine, id, 500.0);
    assert_px(
        &drawn(&engine),
        &[
            [108.0, 108.0, 184.0, 8.0],
            [108.0, 108.0, 184.0, 8.0],
            [284.0, 104.0, 16.0, 16.0],
        ],
    );
}

#[test]
fn the_whole_group_box_is_hit_and_nothing_outside_it() {
    let mut engine = engine();
    let id = slider(&mut engine, group([100.0, 100.0], WIDE), 50.0);
    for inside in [
        [100.5, 100.5],
        [299.5, 100.5],
        [100.5, 123.5],
        [299.5, 123.5],
        // Off the thin track and off the thumb.
        [150.0, 102.0],
    ] {
        assert!(hit(&engine, id, inside), "{inside:?}");
        assert_eq!(pick(&engine, inside), Some(id), "{inside:?}");
    }
    for outside in [[99.5, 100.5], [300.5, 110.0], [200.0, 99.5], [200.0, 124.5]] {
        assert!(!hit(&engine, id, outside), "{outside:?}");
        assert_eq!(pick(&engine, outside), None, "{outside:?}");
    }
}

#[test]
fn a_scaled_and_turned_slider_is_hit_where_it_is_drawn() {
    for degrees in [90.0f32, 30.0] {
        let mut engine = engine();
        let turned = UiGroup {
            scale: 2.0,
            rotation: degrees,
            ..group([400.0, 400.0], WIDE)
        };
        let id = slider(&mut engine, turned, 50.0);
        let rows = drawn(&engine);
        assert_eq!(rows.len(), 3);
        for row in &rows {
            assert!(hit(&engine, id, row.origin), "{degrees}: {row:?}");
        }
        // The track is centred in the box: 400 long and 48 across once scaled.
        let middle = rows[0].origin;
        let (s, c) = ludion_core::math::sin_cos(degrees.to_radians());
        let at = |along: f32, across: f32| {
            [
                middle[0] + c * along - s * across,
                middle[1] + s * along + c * across,
            ]
        };
        for (along, across, expected) in [
            (190.0, 0.0, true),
            (-190.0, 0.0, true),
            (210.0, 0.0, false),
            (0.0, 20.0, true),
            (0.0, 30.0, false),
            (0.0, -30.0, false),
        ] {
            assert_eq!(
                hit(&engine, id, at(along, across)),
                expected,
                "{degrees}: ({along}, {across})"
            );
        }
    }
}

/// The slider at `id`, over a backdrop on the same group, draws its track centred on the backdrop
/// and is hit there.
#[track_caller]
fn assert_on_backdrop(engine: &Engine, id: EntityId) -> ([f32; 4], Vec<Drawn>) {
    let ui = ui_at(engine);
    let backdrop = ui
        .iter()
        .find_map(|row| match row {
            UiInstance::Rect { rect_px, .. } => Some(*rect_px),
            _ => None,
        })
        .expect("a backdrop");
    let rows = boxes(&ui);
    assert_eq!(rows.len(), 3);
    let (a, b) = (rows[0].origin, centre(backdrop));
    assert!(
        (a[0] - b[0]).abs() < 1e-3 && (a[1] - b[1]).abs() < 1e-3,
        "track {a:?}, backdrop {b:?}"
    );
    assert!(hit(engine, id, rows[2].origin));
    (backdrop, rows)
}

fn backdrop(engine: &mut Engine, group: EntityId) -> EntityId {
    spawn(
        engine,
        UiRect {
            fill_group: true,
            order: -1,
            group: Some(group),
            ..UiRect::default()
        },
    )
}

#[test]
fn a_tween_an_anchor_and_an_opacity_apply_once() {
    let mut scaled = engine();
    let id = slider(&mut scaled, group([100.0, 100.0], WIDE), 50.0);
    backdrop(&mut scaled, id);
    add(
        &mut scaled,
        id,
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
    let (under, rows) = assert_on_backdrop(&scaled, id);
    assert!((under[2] - 100.0).abs() < 1e-3, "{under:?}");
    assert!((rows[0].px[2] - 92.0).abs() < 1e-3, "{rows:?}");
    assert!((rows[2].px[2] - 8.0).abs() < 1e-3, "{rows:?}");

    let mut anchored = engine();
    let target = spawn(
        &mut anchored,
        ludion_engine::components::Transform {
            translation: [1.0, 0.5, 0.0],
            ..ludion_engine::components::Transform::default()
        },
    );
    let id = slider(&mut anchored, group([100.0, 100.0], WIDE), 50.0);
    backdrop(&mut anchored, id);
    add(&mut anchored, id, UiWorldAnchor::new(target));
    let (under, _) = assert_on_backdrop(&anchored, id);
    assert!(under[0] > 600.0, "the anchor moved the group: {under:?}");

    let mut faded = engine();
    let half = UiGroup {
        opacity: 0.5,
        ..group([100.0, 100.0], WIDE)
    };
    let id = slider(&mut faded, half, 50.0);
    let alphas: Vec<f32> = drawn(&faded).iter().map(|r| r.fill[3]).collect();
    assert_eq!(alphas, [0.2, 0.2, 0.5]);
    assert!(hit(&faded, id, [200.0, 112.0]));
}

#[test]
fn a_parent_clip_cuts_both_the_drawing_and_the_hit() {
    let mut engine = engine();
    let parent = spawn(
        &mut engine,
        UiGroup {
            clip: UiClipShape::Rect,
            ..group([100.0, 100.0], [150.0, 100.0])
        },
    );
    let child = UiGroup {
        group: Some(parent),
        ..group([0.0, 0.0], WIDE)
    };
    let id = slider(&mut engine, child, 100.0);
    let rows = drawn(&engine);
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().all(|r| r.clip != UiClip::NONE), "{rows:?}");
    assert!(hit(&engine, id, [200.0, 112.0]));
    // The thumb is drawn at 284..300, past the clip's edge at 250.
    assert!(!hit(&engine, id, [292.0, 112.0]));
    assert!(!hit(&engine, id, [260.0, 112.0]));
}

/// A clipped column of `count` slider groups of `size`, `gap` apart, with a scroll bar.
fn scroller_of_sliders(
    engine: &mut Engine,
    count: usize,
    size: [f32; 2],
    gap: f32,
    order: i32,
) -> (EntityId, Vec<EntityId>) {
    let list = spawn(
        engine,
        UiGroup {
            clip: UiClipShape::Rect,
            ..group([100.0, 100.0], [200.0, 100.0])
        },
    );
    add(
        engine,
        list,
        UiLayout {
            gap,
            ..UiLayout::default()
        },
    );
    add(engine, list, UiScrollBar::default());
    let sliders = (0..count)
        .map(|_| {
            let child = UiGroup {
                group: Some(list),
                ..group([0.0, 0.0], size)
            };
            let id = slider(engine, child, 50.0);
            slider_of(engine, id).order = order;
            id
        })
        .collect();
    (list, sliders)
}

/// The scroll bar's track among `rows`: 8 wide on the trailing edge of the 200 × 100 scroller.
fn bar_track(rows: &[Drawn]) -> Drawn {
    *rows
        .iter()
        .find(|r| r.px == [292.0, 100.0, 8.0, 100.0])
        .unwrap_or_else(|| panic!("no bar in {rows:?}"))
}

#[test]
fn nothing_draws_or_hits_while_culled_hidden_or_without_a_value() {
    let mut culled = engine();
    let (_, sliders) = scroller_of_sliders(&mut culled, 5, [180.0, 50.0], 0.0, 0);
    // Two sliders show, each with three parts, then the bar.
    assert_eq!(drawn(&culled).len(), 2 * 3 + 2);
    assert!(hit(&culled, sliders[1], [150.0, 175.0]));
    assert!(!hit(&culled, sliders[4], [150.0, 325.0]));
    assert_eq!(pick(&culled, [150.0, 325.0]), None);

    let mut hidden = engine();
    let invisible = UiGroup {
        visible: false,
        ..group([100.0, 100.0], WIDE)
    };
    let own = slider(&mut hidden, invisible, 50.0);
    let parent = spawn(
        &mut hidden,
        UiGroup {
            visible: false,
            ..group([100.0, 300.0], WIDE)
        },
    );
    let child = UiGroup {
        group: Some(parent),
        ..group([0.0, 0.0], WIDE)
    };
    let under = slider(&mut hidden, child, 50.0);
    let bare = spawn(&mut hidden, group([100.0, 500.0], WIDE));
    add(&mut hidden, bare, UiSlider::default());
    assert!(drawn(&hidden).is_empty(), "{:?}", drawn(&hidden));
    for (id, at) in [
        (own, [200.0, 112.0]),
        (under, [200.0, 312.0]),
        (bare, [200.0, 512.0]),
    ] {
        assert!(!hit(&hidden, id, at), "{at:?}");
        assert_eq!(pick(&hidden, at), None, "{at:?}");
    }
}

#[test]
fn degenerate_and_broken_numbers_stay_finite_and_inside_the_box() {
    #[track_caller]
    fn check(edit: impl FnOnce(&mut UiSlider, &mut UiValue)) -> Vec<Drawn> {
        let mut engine = engine();
        let id = slider(&mut engine, group([100.0, 100.0], WIDE), 50.0);
        let mut live = slider_of(&mut engine, id).clone();
        let mut range = value(50.0);
        edit(&mut live, &mut range);
        add(&mut engine, id, live);
        add(&mut engine, id, range);
        let rows = drawn(&engine);
        for row in &rows {
            assert!(
                row.px.iter().chain(&row.fill).all(|v| v.is_finite()),
                "{row:?}"
            );
            let [x, y, w, h] = row.px;
            assert!(
                x >= 99.999 && y >= 99.999 && x + w <= 300.001 && y + h <= 124.001,
                "{row:?}"
            );
        }
        hit(&engine, id, [200.0, 112.0]);
        rows
    }

    let big = check(|s, _| s.thumb_size = [500.0, 500.0]);
    assert_px(&big, &[[100.0, 100.0, 200.0, 24.0]]);
    let no_thumb = check(|s, _| s.thumb_size = [0.0, 0.0]);
    assert_px(
        &no_thumb,
        &[[100.0, 108.0, 200.0, 8.0], [100.0, 108.0, 100.0, 8.0]],
    );
    let no_track = check(|s, _| s.track_width = 0.0);
    assert_px(&no_track, &[[192.0, 104.0, 16.0, 16.0]]);
    let empty_range = check(|_, v| v.max = v.min);
    assert_px(
        &empty_range,
        &[[108.0, 108.0, 184.0, 8.0], [100.0, 104.0, 16.0, 16.0]],
    );

    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        check(|s, _| s.track_width = bad);
        check(|s, _| s.thumb_size = [bad, bad]);
        check(|s, _| s.corner_radius = bad);
        check(|s, _| {
            s.track_color = [bad; 4];
            s.fill_color = [bad; 4];
            s.thumb_color = [bad; 4];
        });
        check(|s, v| {
            s.disabled_opacity = bad;
            v.enabled = false;
        });
        let wide = f64::from(bad);
        check(|_, v| v.value = wide);
        check(|_, v| v.min = wide);
        check(|_, v| v.max = wide);
        check(|_, v| v.step = wide);
    }

    let mut engine = engine();
    let id = slider(&mut engine, group([100.0, 100.0], [0.0, 0.0]), 50.0);
    assert!(drawn(&engine).is_empty());
    assert!(!hit(&engine, id, [100.0, 100.0]));
}

#[test]
fn a_disabled_or_locked_slider_is_faded_and_still_hit() {
    let mut engine = engine();
    let id = slider(&mut engine, group([100.0, 100.0], WIDE), 50.0);
    let alphas =
        |engine: &Engine| -> Vec<f32> { drawn(engine).iter().map(|r| r.fill[3]).collect() };
    assert_eq!(alphas(&engine), [0.4, 0.4, 1.0]);

    engine
        .world_mut()
        .get_mut::<UiValue>(id)
        .unwrap()
        .unwrap()
        .enabled = false;
    assert_eq!(alphas(&engine), [0.4 * 0.4, 0.4 * 0.4, 0.4]);
    assert!(hit(&engine, id, [200.0, 112.0]));

    let locked = UiValue {
        max: 0.0,
        ..value(0.0)
    };
    add(&mut engine, id, locked);
    assert_eq!(alphas(&engine), [0.4 * 0.4, 0.4]);
    assert_eq!(pick(&engine, [200.0, 112.0]), Some(id));
}

#[test]
fn a_label_draws_over_the_slider_and_a_lower_order_backdrop_under_it() {
    let mut engine = engine();
    let id = slider(&mut engine, group([100.0, 100.0], WIDE), 50.0);
    spawn(
        &mut engine,
        UiText {
            group: Some(id),
            ..serde_json::from_value(serde_json::json!({ "text": "50" })).unwrap()
        },
    );
    backdrop(&mut engine, id);
    let ui = ui_at(&engine);
    let parts: Vec<usize> = boxes(&ui).iter().map(|r| r.index).collect();
    let (rects, texts) = rects_and_texts(&ui);
    assert_eq!(parts.len(), 3);
    assert!(rects[0] < parts[0], "{rects:?} {parts:?}");
    assert!(texts[0] > parts[2], "{texts:?} {parts:?}");
}

#[test]
fn a_column_of_sliders_is_laid_out_clicked_and_focused_and_never_activated() {
    let mut engine = engine();
    let panel = spawn(&mut engine, group([100.0, 100.0], [240.0, 200.0]));
    add(&mut engine, panel, UiLayout::default());
    add(&mut engine, panel, UiFocusGroup::default());
    let sliders: Vec<EntityId> = (0..2)
        .map(|_| {
            let child = UiGroup {
                group: Some(panel),
                ..group([0.0, 0.0], WIDE)
            };
            let id = slider(&mut engine, child, 50.0);
            add(&mut engine, id, UiFocusable {});
            id
        })
        .collect();
    let label = spawn(
        &mut engine,
        UiRect {
            size: [40.0, 20.0],
            group: Some(sliders[0]),
            ..UiRect::default()
        },
    );
    let cursor = spawn(&mut engine, UiFocus::default());
    let thumbs: Vec<[f32; 2]> = drawn(&engine)
        .chunks(3)
        .map(|parts| parts[2].origin)
        .collect();
    assert_eq!(thumbs, [[200.0, 112.0], [200.0, 136.0]]);

    let focused = |engine: &Engine| {
        engine
            .world()
            .get::<UiFocusState>(cursor)
            .unwrap()
            .and_then(|s| s.focused)
    };
    for (i, &id) in sliders.iter().enumerate() {
        let (down, up) = click(&mut engine, cursor, thumbs[i]);
        assert_eq!((down.hovered, down.item), (Some(id), Some(id)));
        assert_eq!((up.activation, up.value), (None, None), "a still thumb");
        assert_eq!(focused(&engine), Some(id));
    }
    // The label passes the press to its slider, which centres the thumb there.
    let (down, up) = click(&mut engine, cursor, [110.0, 110.0]);
    assert_eq!((down.hovered, down.item), (Some(label), Some(sliders[0])));
    assert_eq!((down.activation, up.activation), (None, None));
    let report = |r: &UiPointerResult| r.value.map(|c| (c.item, c.value, c.committed));
    assert_eq!(report(&down), Some((sliders[0], 1.0, false)));
    assert_eq!(report(&up), Some((sliders[0], 1.0, true)));

    for (nav, expected) in [
        (
            UiFocusNav {
                down: true,
                ..UiFocusNav::default()
            },
            sliders[1],
        ),
        (
            UiFocusNav {
                up: true,
                ..UiFocusNav::default()
            },
            sliders[0],
        ),
    ] {
        ui_focus_step(engine.world_mut(), cursor, nav, TickRate::DEFAULT);
        assert_eq!(focused(&engine), Some(expected));
        ui_focus_step(
            engine.world_mut(),
            cursor,
            UiFocusNav::default(),
            TickRate::DEFAULT,
        );
    }
    for (id, expected) in sliders.into_iter().zip([1.0, 50.0]) {
        let after = engine.world().get::<UiValue>(id).unwrap().unwrap();
        assert_eq!(*after, value(expected));
    }
}

#[test]
fn each_cursor_picks_the_slider_of_its_own_kind() {
    let mut engine = engine();
    let sim = slider(&mut engine, group([100.0, 100.0], WIDE), 50.0);
    let world = engine.world_mut();
    let shown = world.spawn_presentation();
    world.insert(shown, group([100.0, 200.0], WIDE)).unwrap();
    world.insert(shown, value(50.0)).unwrap();
    world.insert(shown, UiSlider::default()).unwrap();
    let presentation_cursor = world.spawn_presentation();
    world
        .insert(presentation_cursor, UiFocus::default())
        .unwrap();
    let sim_cursor = spawn(&mut engine, UiFocus::default());

    for (cursor, own, own_at, other_at) in [
        (sim_cursor, sim, [200.0, 112.0], [200.0, 212.0]),
        (presentation_cursor, shown, [200.0, 212.0], [200.0, 112.0]),
    ] {
        let over = step(&mut engine, cursor, ui_pointer(own_at));
        assert_eq!(over.hovered, Some(own));
        let other = step(&mut engine, cursor, ui_pointer(other_at));
        assert_eq!(other.hovered, None);
    }
}

#[test]
fn a_bar_draws_over_the_sliders_of_its_list() {
    let mut engine = engine();
    let (_, sliders) = scroller_of_sliders(&mut engine, 5, [180.0, 30.0], 20.0, 5);
    let rows = drawn(&engine);
    let track = bar_track(&rows);
    // Two bar rows after every slider row.
    assert_eq!(track.index, rows[rows.len() - 2].index, "{rows:?}");
    assert!(hit(&engine, sliders[0], [150.0, 115.0]));
}

#[test]
fn the_wheel_scrolls_a_list_of_sliders_from_the_gap_between_two() {
    let mut engine = engine();
    let (list, sliders) = scroller_of_sliders(&mut engine, 5, [180.0, 30.0], 20.0, 0);
    let cursor = spawn(&mut engine, UiFocus::default());
    let gap = [150.0, 140.0];
    for &id in &sliders {
        assert!(!hit(&engine, id, gap), "a gap between two sliders");
    }
    let turn = UiPointer {
        wheel: [0.0, -1.0],
        ..ui_pointer(gap)
    };
    let result = step(&mut engine, cursor, turn);
    assert!(result.wheel_consumed);
    let layout = engine.world().get::<UiLayout>(list).unwrap().unwrap();
    assert!(layout.scroll > 0.0, "{}", layout.scroll);
}

#[test]
fn a_bar_on_a_sliders_own_entity_draws_over_the_slider() {
    let mut engine = engine();
    let own = UiGroup {
        clip: UiClipShape::Rect,
        ..group([100.0, 100.0], [200.0, 100.0])
    };
    let id = slider(&mut engine, own, 50.0);
    slider_of(&mut engine, id).order = 5;
    add(&mut engine, id, UiLayout::default());
    add(&mut engine, id, UiScrollBar::default());
    for _ in 0..4 {
        spawn(
            &mut engine,
            UiRect {
                size: [100.0, 50.0],
                group: Some(id),
                ..UiRect::default()
            },
        );
    }
    let rows = drawn(&engine);
    assert_eq!(rows.len(), 5, "{rows:?}");
    assert_eq!(bar_track(&rows).index, rows[3].index, "{rows:?}");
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
fn a_slider_needs_a_group_and_a_value() {
    let at = |component: &str| format!("/entities/0/components/{component}");
    for (components, missing) in [
        ("      UiSlider: {}\n", "no `UiGroup` and no `UiValue`"),
        ("      UiGroup: {}\n      UiSlider: {}\n", "no `UiValue`"),
    ] {
        let out = diagnostics(components);
        assert_eq!(found(&out), [("L1617", at("UiSlider"))], "{components}");
        assert_eq!(out[0].code, code::UI_GROUP_IGNORED);
        assert!(out[0].message.ends_with(missing), "{}", out[0].message);
    }
    // A value with no group is reported for itself as well.
    let out = diagnostics("      UiValue: {}\n      UiSlider: {}\n");
    assert_eq!(
        found(&out),
        [("L1617", at("UiValue")), ("L1617", at("UiSlider"))]
    );
    assert!(
        out[1].message.ends_with("no `UiGroup`"),
        "{}",
        out[1].message
    );
}

#[test]
fn a_bad_slider_is_l1699_with_its_field_pointer() {
    let out = diagnostics(
        "      UiGroup: {}\n      UiValue: {}\n      UiSlider:\n        track_width: -1.0\n        disabled_opacity: 2.0\n",
    );
    let base = "/entities/0/components/UiSlider";
    let expected = vec![
        ("L1699", format!("{base}/track_width")),
        ("L1699", format!("{base}/disabled_opacity")),
    ];
    assert_eq!(found(&out), expected);
    assert_eq!(out[0].code, code::UI_VALUE_INVALID);
}

/// The YAML examples of the `UiValue` and `UiSlider` doc comments.
#[test]
fn the_documented_scenes_are_clean() {
    let value = "      UiGroup:
        anchor: top_left
        offset:
          - 24.0
          - 24.0
        size:
          - 320.0
          - 40.0
      UiValue:
        min: 0.0
        max: 1.0
        step: 0.1
        big_step: 0.5
        value: 0.7
";
    let slider = "      UiGroup:
        anchor: top_left
        offset:
          - 24.0
          - 80.0
        size:
          - 24.0
          - 200.0
      UiValue:
        value: 60.0
      UiSlider:
        direction: vertical
        thumb_size:
          - 8.0
          - 24.0
";
    for components in [value, slider] {
        let out = diagnostics(components);
        assert!(out.is_empty(), "{:?}", found(&out));
    }
}
