//! `UiSlider` under `ui_pointer_step`: a press takes the pointer until release, the value follows
//! it, the drag is reported live and committed once, and the keyboard and the mouse never both
//! report the same change.

use ludion_core::ids::EntityId;
use ludion_core::par;
use ludion_core::rng::DeterministicRng;
use ludion_core::time::{SimTime, TickRate};
use ludion_ecs::{SystemCtx, World};
use ludion_engine::components::{
    Anchor, Transform, UiClipShape, UiDraggable, UiDropTarget, UiEase, UiFocus, UiFocusGroup,
    UiFocusState, UiFocusable, UiGroup, UiLayout, UiList, UiPointerState, UiRect, UiScrollBar,
    UiText, UiTween, UiTweenField, UiTweenRepeat, UiTweenTrack, UiWorldAnchor,
};
use ludion_engine::ui::{
    UiFocusNav, UiFocusResult, UiPointer, UiPointerResult, ui_focus_step, ui_pick, ui_pointer_step,
};
use ludion_engine::{Engine, UiSlider, UiSliderDirection, UiValue, extract_at};
use ludion_protocol::command::EngineRestoreParams;
use ludion_protocol::{Command, ResponseBody};
use ludion_renderer::{QualityParams, UiInstance, UiShapeGeometry};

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
/// A canvas point with no UI element under it.
const NOWHERE: [f32; 2] = [1800.0, 900.0];

fn engine() -> Engine {
    let mut engine = Engine::builder().build().expect("boots");
    engine.load_inline_scene(SCENE).expect("the scene loads");
    engine
}

fn spawn<C: ludion_ecs::Component>(engine: &mut Engine, component: C) -> EntityId {
    let id = engine.world_mut().spawn();
    add(engine, id, component);
    id
}

fn add<C: ludion_ecs::Component>(engine: &mut Engine, id: EntityId, component: C) {
    engine.world_mut().insert(id, component).unwrap();
}

fn now() -> SimTime {
    SimTime::from_ticks(0, TickRate::DEFAULT)
}

fn group(offset: [f32; 2], size: [f32; 2]) -> UiGroup {
    UiGroup {
        anchor: Anchor::TopLeft,
        offset,
        size,
        ..UiGroup::default()
    }
}

fn at(value: f64) -> UiValue {
    UiValue {
        value,
        ..UiValue::default()
    }
}

fn slider_in(engine: &mut Engine, group: UiGroup, value: UiValue) -> EntityId {
    let direction = if group.size[1] > 100.0 {
        UiSliderDirection::Vertical
    } else {
        UiSliderDirection::Horizontal
    };
    let id = spawn(engine, group);
    add(engine, id, value);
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

/// A 200 × 24 slider at `[100, 100]`: 184 of travel, the thumb centre at `x(value)` on `0..100`.
fn lone(value: UiValue) -> (Engine, EntityId, EntityId) {
    let mut engine = engine();
    let id = slider_in(&mut engine, group([100.0, 100.0], WIDE), value);
    let cursor = spawn(&mut engine, UiFocus::default());
    (engine, id, cursor)
}

fn x(value: f64) -> f32 {
    (108.0 + 1.84 * value) as f32
}

/// The thumb centre of the slider in row `row` of [`lone`] or [`panel_of`].
fn on(value: f64, row: u32) -> [f32; 2] {
    [x(value), 112.0 + 24.0 * row as f32]
}

fn focus_panel(engine: &mut Engine, offset: [f32; 2], size: [f32; 2], order: i32) -> EntityId {
    let id = spawn(engine, group(offset, size));
    add(engine, id, UiLayout::default());
    add(engine, id, UiFocusGroup { order, last: None });
    id
}

fn child(engine: &mut Engine, panel: EntityId, value: UiValue) -> EntityId {
    let id = slider_in(
        engine,
        UiGroup {
            group: Some(panel),
            ..group([0.0, 0.0], WIDE)
        },
        value,
    );
    add(engine, id, UiFocusable {});
    id
}

/// A column of focusable sliders, one per value, 24 apart from `y` 100, and a cursor.
fn panel_of(values: &[UiValue]) -> (Engine, Vec<EntityId>, EntityId) {
    let mut engine = engine();
    let panel = focus_panel(&mut engine, [100.0, 100.0], [240.0, 200.0], 0);
    let ids = values
        .iter()
        .map(|value| child(&mut engine, panel, value.clone()))
        .collect();
    let cursor = spawn(&mut engine, UiFocus::default());
    (engine, ids, cursor)
}

fn pointer(position: [f32; 2]) -> UiPointer {
    UiPointer {
        position,
        viewport: HD,
        ..UiPointer::default()
    }
}

fn press(position: [f32; 2]) -> UiPointer {
    UiPointer {
        pressed: true,
        held: true,
        ..pointer(position)
    }
}

fn hold(position: [f32; 2]) -> UiPointer {
    UiPointer {
        held: true,
        ..pointer(position)
    }
}

fn release(position: [f32; 2]) -> UiPointer {
    UiPointer {
        released: true,
        ..pointer(position)
    }
}

/// The press and the release in one tick.
fn tap(position: [f32; 2]) -> UiPointer {
    UiPointer {
        pressed: true,
        released: true,
        ..pointer(position)
    }
}

fn step(engine: &mut Engine, cursor: EntityId, pointer: UiPointer) -> UiPointerResult {
    ui_pointer_step(engine.world_mut(), cursor, pointer, now())
}

const IDLE: UiFocusNav = UiFocusNav {
    up: false,
    down: false,
    left: false,
    right: false,
    stick: [0.0, 0.0],
    next_group: false,
    prev_group: false,
    activate: false,
    back: false,
    coarse: false,
};
const RIGHT: UiFocusNav = UiFocusNav {
    right: true,
    ..IDLE
};

fn keys(engine: &mut Engine, cursor: EntityId, nav: UiFocusNav) -> UiFocusResult {
    ui_focus_step(engine.world_mut(), cursor, nav, TickRate::DEFAULT)
}

type Report = Option<(EntityId, f64, bool)>;

fn report(result: &UiPointerResult) -> Report {
    result.value.map(|c| (c.item, c.value, c.committed))
}

fn key_report(result: &UiFocusResult) -> Report {
    result.value.map(|c| (c.item, c.value, c.committed))
}

fn value(engine: &Engine, id: EntityId) -> f64 {
    engine.world().get::<UiValue>(id).unwrap().unwrap().value
}

fn edit_value(engine: &mut Engine, id: EntityId, f: impl FnOnce(&mut UiValue)) {
    f(engine.world_mut().get_mut::<UiValue>(id).unwrap().unwrap());
}

fn state(engine: &Engine, cursor: EntityId) -> UiPointerState {
    engine
        .world()
        .get::<UiPointerState>(cursor)
        .unwrap()
        .copied()
        .unwrap_or_default()
}

fn focus_state(engine: &Engine, cursor: EntityId) -> UiFocusState {
    engine
        .world()
        .get::<UiFocusState>(cursor)
        .unwrap()
        .copied()
        .unwrap_or_default()
}

fn write_focused(engine: &mut Engine, cursor: EntityId, item: EntityId) {
    let mut written = focus_state(engine, cursor);
    written.focused = Some(item);
    add(engine, cursor, written);
}

/// The centres of every drawn thumb (the only opaque white rounded boxes), in draw order.
fn thumbs(engine: &Engine) -> Vec<[f32; 2]> {
    extract_at(
        engine.world(),
        HD,
        ludion_assets::AssetRoot::content(engine.project_root()),
        now(),
        QualityParams::FULL.particle_density,
    )
    .expect("extracts")
    .ui
    .iter()
    .filter_map(|row| match row {
        UiInstance::Shape {
            origin_px,
            geometry: UiShapeGeometry::RoundedBox { .. },
            fill: Some(fill),
            ..
        } if *fill == [1.0; 4] => Some(*origin_px),
        _ => None,
    })
    .collect()
}

fn thumb(engine: &Engine) -> [f32; 2] {
    thumbs(engine)[0]
}

/// The first point the pick finds `id` at.
fn point_on(engine: &Engine, id: EntityId) -> [f32; 2] {
    for y in (2..600).step_by(2) {
        for x in (2..800).step_by(2) {
            let position = [x as f32, y as f32];
            if ui_pick(engine.world(), HD, position, now()) == Some(id) {
                return position;
            }
        }
    }
    panic!("{id:?} is nowhere on screen");
}

#[test]
fn a_press_on_the_thumb_keeps_its_grab_and_the_value_follows_past_both_ends() {
    let (mut engine, id, cursor) = lone(at(50.0));
    let down = step(&mut engine, cursor, press([196.0, 108.0]));
    assert_eq!((report(&down), value(&engine, id)), (None, 50.0));
    assert!(down.consumed);
    assert_eq!(state(&engine, cursor).thumb_grab, Some(4.0));
    assert_eq!(state(&engine, cursor).grabbed_slider, Some(id));

    let moved = step(&mut engine, cursor, hold([214.4, 130.0]));
    assert_eq!(report(&moved), Some((id, 60.0, false)));
    assert_eq!(
        report(&step(&mut engine, cursor, hold([214.4, 130.0]))),
        None
    );
    // A value the game writes mid-drag is replaced.
    edit_value(&mut engine, id, |v| v.value = 10.0);
    step(&mut engine, cursor, hold([214.4, 130.0]));
    assert_eq!(value(&engine, id), 60.0);

    let far = step(&mut engine, cursor, hold([2000.0, 300.0]));
    assert_eq!(report(&far), Some((id, 100.0, false)));
    let back = step(&mut engine, cursor, hold([-500.0, 0.0]));
    assert_eq!(report(&back), Some((id, 0.0, false)));
    let up = step(&mut engine, cursor, release([-500.0, 0.0]));
    assert_eq!(report(&up), Some((id, 0.0, true)));
    assert_eq!((up.activation, up.consumed), (None, true));
    let after = state(&engine, cursor);
    assert_eq!(
        (
            after.edited,
            after.edited_value,
            after.thumb_grab,
            after.grabbed_slider
        ),
        (None, None, None, None)
    );
    assert_eq!(
        report(&step(&mut engine, cursor, pointer([0.0, 0.0]))),
        None
    );
}

#[test]
fn a_press_on_the_rest_centres_the_thumb_at_the_pointer_and_drags_on() {
    let fine = UiValue {
        step: 0.1,
        ..at(0.0)
    };
    let (mut engine, id, cursor) = lone(fine);
    step(&mut engine, cursor, press([150.0, 112.0]));
    assert!(
        (thumb(&engine)[0] - 150.0).abs() < 0.2,
        "{:?}",
        thumb(&engine)
    );
    step(&mut engine, cursor, hold([180.0, 112.0]));
    assert!(
        (thumb(&engine)[0] - 180.0).abs() < 0.2,
        "{:?}",
        thumb(&engine)
    );
    assert!(value(&engine, id) > 0.0);

    // A press above a thin thumb keeps its grab: only the position along the axis counts.
    let (mut engine, id, cursor) = lone(at(50.0));
    engine
        .world_mut()
        .get_mut::<UiSlider>(id)
        .unwrap()
        .unwrap()
        .thumb_size = [16.0, 4.0];
    let down = step(&mut engine, cursor, press([203.0, 102.0]));
    assert_eq!((report(&down), value(&engine, id)), (None, 50.0));
    step(&mut engine, cursor, hold([221.4, 102.0]));
    assert_eq!(value(&engine, id), 60.0);
}

#[test]
fn a_tap_commits_once_and_a_drag_back_to_the_start_still_commits() {
    let (mut engine, id, cursor) = lone(at(50.0));
    let tapped = step(&mut engine, cursor, tap([150.0, 112.0]));
    assert_eq!(report(&tapped), Some((id, 23.0, true)));
    let after = state(&engine, cursor);
    assert_eq!((after.edited, after.thumb_grab), (None, None));

    let still = step(&mut engine, cursor, tap(on(23.0, 0)));
    assert_eq!((report(&still), value(&engine, id)), (None, 23.0));

    step(&mut engine, cursor, press(on(23.0, 0)));
    step(&mut engine, cursor, hold([x(23.0) + 18.4, 112.0]));
    step(&mut engine, cursor, hold(on(23.0, 0)));
    let up = step(&mut engine, cursor, release(on(23.0, 0)));
    assert_eq!(report(&up), Some((id, 23.0, true)));
}

/// Drags the slider along where its thumb is drawn at 0 and at 100.
fn follows_the_drawn_thumb(mut engine: Engine, id: EntityId) {
    let cursor = spawn(&mut engine, UiFocus::default());
    edit_value(&mut engine, id, |v| v.value = 100.0);
    let end = thumb(&engine);
    edit_value(&mut engine, id, |v| v.value = 0.0);
    let start = thumb(&engine);
    let run = [end[0] - start[0], end[1] - start[1]];
    assert!(run[0].abs() + run[1].abs() > 10.0, "{run:?}");
    let along = |f: f32| [start[0] + run[0] * f, start[1] + run[1] * f];

    step(&mut engine, cursor, press(start));
    assert_eq!(value(&engine, id), 0.0);
    for (f, expected) in [(0.5, 50.0), (1.4, 100.0), (-0.4, 0.0), (0.2, 20.0)] {
        step(&mut engine, cursor, hold(along(f)));
        assert_eq!(value(&engine, id), expected, "at {f}");
    }
    step(&mut engine, cursor, release(along(0.2)));
    step(&mut engine, cursor, press(along(0.75)));
    assert_eq!(value(&engine, id), 75.0, "a press on the rest");
}

#[test]
fn the_drag_follows_the_drawn_thumb_of_any_placement() {
    let mut vertical = engine();
    let id = slider_in(&mut vertical, group([100.0, 100.0], TALL), at(0.0));
    follows_the_drawn_thumb(vertical, id);

    for rotation in [90.0, 30.0] {
        let mut turned = engine();
        let placed = UiGroup {
            scale: 2.0,
            rotation,
            ..group([300.0, 300.0], WIDE)
        };
        let id = slider_in(&mut turned, placed, at(0.0));
        follows_the_drawn_thumb(turned, id);
    }

    let mut tweened = engine();
    let id = slider_in(&mut tweened, group([100.0, 100.0], WIDE), at(0.0));
    add(
        &mut tweened,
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
    follows_the_drawn_thumb(tweened, id);

    let mut anchored = engine();
    let target = spawn(
        &mut anchored,
        Transform {
            translation: [1.0, 0.5, 0.0],
            ..Transform::default()
        },
    );
    let id = slider_in(&mut anchored, group([100.0, 100.0], WIDE), at(0.0));
    add(&mut anchored, id, UiWorldAnchor::new(target));
    follows_the_drawn_thumb(anchored, id);
}

#[test]
fn off_the_box_the_slider_keeps_the_pointer_and_nothing_else_reacts() {
    let (mut engine, ids, cursor) = panel_of(&[at(50.0)]);
    let other = focus_panel(&mut engine, [500.0, 100.0], [300.0, 400.0], 1);
    let button = spawn(
        &mut engine,
        UiRect {
            size: [100.0, 40.0],
            group: Some(other),
            ..UiRect::default()
        },
    );
    add(&mut engine, button, UiFocusable {});
    add(
        &mut engine,
        button,
        UiDraggable {
            payload: "x".to_string(),
            threshold: 8.0,
            ghost: None,
        },
    );
    add(
        &mut engine,
        button,
        UiDropTarget {
            accepts: vec!["x".to_string()],
        },
    );
    let list: UiList = serde_json::from_value(serde_json::json!({
        "items": [{ "text": "A" }, { "text": "B" }],
    }))
    .unwrap();
    let list = spawn(
        &mut engine,
        UiList {
            group: Some(other),
            ..list
        },
    );
    add(&mut engine, list, UiFocusable {});
    let scroller = spawn(
        &mut engine,
        UiGroup {
            clip: UiClipShape::Rect,
            ..group([900.0, 100.0], [200.0, 100.0])
        },
    );
    add(&mut engine, scroller, UiLayout::default());
    for _ in 0..5 {
        spawn(
            &mut engine,
            UiRect {
                size: [100.0, 50.0],
                group: Some(scroller),
                ..UiRect::default()
            },
        );
    }

    step(&mut engine, cursor, press(on(50.0, 0)));
    let focused = focus_state(&engine, cursor).focused;
    assert_eq!(focused, Some(ids[0]));
    let targets = [
        point_on(&engine, button),
        point_on(&engine, list),
        [950.0, 120.0],
        NOWHERE,
    ];
    for target in targets {
        let held = step(
            &mut engine,
            cursor,
            UiPointer {
                wheel: [0.0, -3.0],
                ..hold(target)
            },
        );
        assert_eq!(held.item, Some(ids[0]), "{target:?}");
        assert_eq!(state(&engine, cursor).item, Some(ids[0]));
        assert!(held.consumed && held.wheel_consumed, "{target:?}");
        assert_eq!((held.activation, held.drag, held.drop), (None, None, None));
        assert_eq!(held.value.map(|c| c.item), held.value.map(|_| ids[0]));
    }
    let over = point_on(&engine, button);
    let up = step(&mut engine, cursor, release(over));
    assert_eq!((up.activation, up.drag, up.drop), (None, None, None));
    assert_eq!(up.item, Some(ids[0]));
    assert_eq!(focus_state(&engine, cursor).focused, focused);
    assert_eq!(state(&engine, cursor).line, None);
    let scroll = engine.world().get::<UiLayout>(scroller).unwrap().unwrap();
    assert_eq!(scroll.scroll, 0.0);
    assert_eq!(
        engine
            .world()
            .get::<UiList>(list)
            .unwrap()
            .unwrap()
            .selected,
        0
    );
}

#[test]
fn a_release_over_the_slider_takes_no_focus_back() {
    let (mut engine, ids, cursor) = panel_of(&[at(50.0), at(50.0)]);
    step(&mut engine, cursor, press(on(50.0, 0)));
    write_focused(&mut engine, cursor, ids[1]);
    step(&mut engine, cursor, hold(on(60.0, 0)));
    step(&mut engine, cursor, release(on(60.0, 0)));
    step(&mut engine, cursor, pointer(on(60.0, 0)));
    assert_eq!(focus_state(&engine, cursor).focused, Some(ids[1]));
}

#[test]
fn a_slider_that_cannot_move_is_focused_consumed_and_never_activated() {
    let locked = UiValue {
        max: 0.0,
        ..at(0.0)
    };
    let disabled = UiValue {
        enabled: false,
        ..at(50.0)
    };
    let mut narrow = panel_of(&[at(50.0)]);
    let id = narrow.1[0];
    edit_group(&mut narrow.0, id, |g| g.size = [16.0, 24.0]);
    for (engine, ids, cursor) in [panel_of(&[locked]), panel_of(&[disabled]), narrow] {
        let (mut engine, id) = (engine, ids[0]);
        let before = value(&engine, id);
        let at = [104.0, 112.0];
        for pointer in [press(at), hold([110.0, 112.0]), release(at), tap(at)] {
            let result = step(&mut engine, cursor, pointer);
            assert!(result.consumed);
            assert_eq!((result.activation, result.value), (None, None));
        }
        assert_eq!(value(&engine, id), before);
        assert_eq!(focus_state(&engine, cursor).focused, Some(id));
    }
}

fn edit_group(engine: &mut Engine, id: EntityId, f: impl FnOnce(&mut UiGroup)) {
    f(engine.world_mut().get_mut::<UiGroup>(id).unwrap().unwrap());
}

#[test]
fn a_still_pointer_settles_on_any_range_and_an_off_grid_value_stays() {
    let huge = UiValue {
        max: 1e9,
        ..at(0.0)
    };
    let (mut engine, _, cursor) = lone(huge);
    step(&mut engine, cursor, press([131.3, 112.0]));
    step(&mut engine, cursor, hold([157.7, 112.0]));
    let still = engine.world_hash().unwrap();
    for _ in 0..60 {
        assert_eq!(
            report(&step(&mut engine, cursor, hold([157.7, 112.0]))),
            None
        );
    }
    assert_eq!(engine.world_hash().unwrap(), still);

    let off_grid = UiValue {
        step: 10.0,
        ..at(12.5)
    };
    let (mut engine, id, cursor) = lone(off_grid);
    step(&mut engine, cursor, press(on(12.5, 0)));
    let up = step(&mut engine, cursor, release(on(12.5, 0)));
    assert_eq!((report(&up), value(&engine, id)), (None, 12.5));
    step(&mut engine, cursor, press(on(12.5, 0)));
    let moved = step(&mut engine, cursor, hold([x(12.5) + 1.0, 112.0]));
    assert_eq!(report(&moved), Some((id, 10.0, false)));
}

/// A focusable slider with a `UiRect` child of `size` at `offset` in its group.
fn with_child(size: [f32; 2], offset: [f32; 2]) -> (Engine, EntityId, EntityId, EntityId) {
    let (mut engine, ids, cursor) = panel_of(&[at(50.0)]);
    let child = spawn(
        &mut engine,
        UiRect {
            size,
            offset,
            group: Some(ids[0]),
            ..UiRect::default()
        },
    );
    (engine, ids[0], child, cursor)
}

#[test]
fn a_label_or_an_icon_passes_the_press_to_the_slider() {
    let (mut engine, id, icon, cursor) = with_child([20.0, 20.0], [150.0, 0.0]);
    let label = spawn(
        &mut engine,
        UiText {
            group: Some(id),
            order: 5,
            ..serde_json::from_value(serde_json::json!({ "text": "VOLUME" })).unwrap()
        },
    );
    for child in [label, icon] {
        let position = point_on(&engine, child);
        let down = step(&mut engine, cursor, press(position));
        assert_eq!(down.hovered, Some(child));
        assert_eq!(down.item, Some(id));
        assert_eq!(state(&engine, cursor).grabbed_slider, Some(id));
        assert_eq!(down.value.map(|c| c.item), Some(id));
        let up = step(&mut engine, cursor, release(position));
        assert_eq!(up.activation, None);
        edit_value(&mut engine, id, |v| v.value = 50.0);
    }

    // The label may die mid-drag.
    let position = point_on(&engine, label);
    step(&mut engine, cursor, press(position));
    engine.world_mut().despawn(label).unwrap();
    let moved = step(&mut engine, cursor, hold(on(70.0, 0)));
    assert_eq!(moved.item, Some(id));
    assert_eq!(value(&engine, id), 70.0 - grab_of(position[0]));
    let up = step(&mut engine, cursor, release(on(70.0, 0)));
    assert_eq!(up.value.map(|c| c.committed), Some(true));
}

/// How far in values the grab of a press at `position` on a slider at 50 leaves the thumb off the
/// pointer: none unless the press was on the thumb.
fn grab_of(position: f32) -> f64 {
    let off = f64::from(position - x(50.0));
    if off.abs() <= 8.0 {
        (off / 1.84).round()
    } else {
        0.0
    }
}

#[test]
fn a_focus_item_in_the_group_keeps_its_press_and_a_draggable_one_drags() {
    for draggable in [false, true] {
        let (mut engine, id, button, cursor) = with_child([40.0, 24.0], [0.0, 0.0]);
        add(&mut engine, id, UiLayout::default());
        add(&mut engine, id, UiFocusGroup::default());
        add(&mut engine, button, UiFocusable {});
        if draggable {
            add(
                &mut engine,
                button,
                UiDraggable {
                    payload: "x".to_string(),
                    threshold: 8.0,
                    ghost: None,
                },
            );
        }
        let position = point_on(&engine, button);
        let down = step(&mut engine, cursor, press(position));
        assert_eq!(down.item, Some(button));
        let moved = step(&mut engine, cursor, hold([position[0] + 40.0, position[1]]));
        assert_eq!(moved.drag.is_some(), draggable);
        let up = step(&mut engine, cursor, release(position));
        assert_eq!(
            up.activation.map(|a| a.item),
            (!draggable).then_some(button)
        );
        assert_eq!(up.drop.is_some(), draggable);
        assert_eq!(value(&engine, id), 50.0);
    }
}

#[test]
fn a_draggable_slider_entity_drags_its_value_not_itself() {
    let (mut engine, ids, cursor) = panel_of(&[at(50.0)]);
    add(
        &mut engine,
        ids[0],
        UiDraggable {
            payload: "x".to_string(),
            threshold: 8.0,
            ghost: None,
        },
    );
    step(&mut engine, cursor, press(on(50.0, 0)));
    let moved = step(&mut engine, cursor, hold(on(70.0, 0)));
    assert_eq!(moved.drag, None);
    assert_eq!(value(&engine, ids[0]), 70.0);
    let up = step(&mut engine, cursor, release(on(70.0, 0)));
    assert_eq!((up.drop, up.activation), (None, None));
}

#[test]
fn a_caption_outside_the_box_is_an_ordinary_click_on_the_item() {
    let (mut engine, id, caption, cursor) = with_child([40.0, 20.0], [0.0, 40.0]);
    let position = point_on(&engine, caption);
    assert!(position[1] > 124.0);
    let down = step(&mut engine, cursor, press(position));
    assert_eq!((down.item, down.value), (Some(id), None));
    let up = step(&mut engine, cursor, release(position));
    assert_eq!(up.activation.map(|a| a.item), Some(id));
    assert_eq!(value(&engine, id), 50.0);
}

#[test]
fn a_bar_on_the_slider_entity_keeps_its_press() {
    let (mut engine, ids, cursor) = panel_of(&[at(50.0)]);
    let id = ids[0];
    edit_group(&mut engine, id, |g| {
        g.clip = UiClipShape::Rect;
        g.size = [200.0, 100.0];
    });
    add(&mut engine, id, UiLayout::default());
    add(&mut engine, id, UiScrollBar::default());
    for _ in 0..3 {
        spawn(
            &mut engine,
            UiRect {
                size: [40.0, 50.0],
                group: Some(id),
                ..UiRect::default()
            },
        );
    }
    step(&mut engine, cursor, press([296.0, 120.0]));
    step(&mut engine, cursor, hold([296.0, 140.0]));
    let scroll = engine.world().get::<UiLayout>(id).unwrap().unwrap().scroll;
    assert!(scroll > 0.0);
    assert_eq!(state(&engine, cursor).grabbed_slider, None);
    step(&mut engine, cursor, release([296.0, 140.0]));
    assert_eq!(value(&engine, id), 50.0);
    step(&mut engine, cursor, tap([x(80.0), 150.0]));
    assert_eq!(value(&engine, id), 80.0);
}

#[test]
fn a_range_that_changes_mid_drag_keeps_the_pointer_on_the_new_range_and_commits_once() {
    let (mut engine, id, cursor) = lone(at(50.0));
    step(&mut engine, cursor, press(on(50.0, 0)));
    step(&mut engine, cursor, hold(on(70.0, 0)));
    edit_value(&mut engine, id, |v| v.max = 50.0);
    let halved = step(&mut engine, cursor, hold(on(70.0, 0)));
    assert_eq!(report(&halved), Some((id, 35.0, false)));
    let up = step(&mut engine, cursor, release(on(70.0, 0)));
    assert_eq!(report(&up), Some((id, 35.0, true)));

    let (mut engine, id, cursor) = lone(at(50.0));
    step(&mut engine, cursor, press(on(50.0, 0)));
    step(&mut engine, cursor, hold(on(70.0, 0)));
    edit_value(&mut engine, id, |v| v.max = 40.0);
    let up = step(&mut engine, cursor, release(on(70.0, 0)));
    assert_eq!(report(&up), Some((id, 28.0, true)));

    let (mut engine, id, cursor) = lone(at(50.0));
    step(&mut engine, cursor, press(on(50.0, 0)));
    step(&mut engine, cursor, hold(on(70.0, 0)));
    edit_value(&mut engine, id, |v| v.max = 0.0);
    let locked = step(&mut engine, cursor, hold(on(70.0, 0)));
    assert_eq!(report(&locked), Some((id, 0.0, false)));
    let up = step(&mut engine, cursor, release(on(70.0, 0)));
    assert_eq!(report(&up), Some((id, 0.0, true)));
}

#[derive(Clone, Copy, Debug)]
enum Loss {
    Despawned,
    Hidden,
    Disabled,
    NoValue,
    NoGroup,
    NoSlider,
}

#[test]
fn a_control_that_can_no_longer_be_edited_is_dropped_and_the_release_consumed() {
    let losses = [
        Loss::Despawned,
        Loss::Hidden,
        Loss::Disabled,
        Loss::NoValue,
        Loss::NoGroup,
        Loss::NoSlider,
    ];
    for loss in losses {
        for released in [false, true] {
            let (mut engine, id, cursor) = lone(at(50.0));
            step(&mut engine, cursor, press(on(50.0, 0)));
            step(&mut engine, cursor, hold(on(60.0, 0)));
            let world = engine.world_mut();
            match loss {
                Loss::Despawned => world.despawn(id).unwrap(),
                Loss::Hidden => edit_group(&mut engine, id, |g| g.visible = false),
                Loss::Disabled => edit_value(&mut engine, id, |v| v.enabled = false),
                Loss::NoValue => drop(world.remove::<UiValue>(id).unwrap()),
                Loss::NoGroup => drop(world.remove::<UiGroup>(id).unwrap()),
                Loss::NoSlider => drop(world.remove::<UiSlider>(id).unwrap()),
            }
            let what = format!("{loss:?}, released {released}");
            let pointer = if released {
                release(on(80.0, 0))
            } else {
                hold(on(80.0, 0))
            };
            let result = step(&mut engine, cursor, pointer);
            assert_eq!((report(&result), result.activation), (None, None), "{what}");
            assert!(result.consumed, "{what}");
            let after = state(&engine, cursor);
            assert_eq!((after.edited, after.edited_value), (None, None), "{what}");
            assert_eq!(after.thumb_grab.is_some(), !released, "{what}");
            if !released {
                let up = step(&mut engine, cursor, release(on(80.0, 0)));
                assert_eq!((report(&up), up.activation), (None, None), "{what}");
                assert!(up.consumed, "{what}");
            }
            if !matches!(loss, Loss::Despawned | Loss::NoValue) {
                assert_eq!(value(&engine, id), 60.0, "{what}");
            }
        }
    }
}

#[test]
fn a_control_editable_again_under_the_same_press_is_dragged_on_as_a_new_edit() {
    let (mut engine, id, cursor) = lone(at(50.0));
    step(&mut engine, cursor, press(on(50.0, 0)));
    step(&mut engine, cursor, hold(on(60.0, 0)));
    edit_value(&mut engine, id, |v| v.enabled = false);
    assert_eq!(report(&step(&mut engine, cursor, hold(on(70.0, 0)))), None);
    assert_eq!(value(&engine, id), 60.0);
    edit_value(&mut engine, id, |v| v.enabled = true);
    let again = step(&mut engine, cursor, hold(on(80.0, 0)));
    assert_eq!(report(&again), Some((id, 80.0, false)));
    let up = step(&mut engine, cursor, release(on(80.0, 0)));
    assert_eq!(report(&up), Some((id, 80.0, true)));
}

#[derive(Clone, Copy, Debug)]
enum Order {
    KeysFirst,
    PointerFirst,
}

/// One tick of both steps in `order`; the reports of each, keys first.
fn both(
    engine: &mut Engine,
    cursor: EntityId,
    order: Order,
    nav: UiFocusNav,
    pointer: UiPointer,
) -> (Report, Report) {
    match order {
        Order::KeysFirst => {
            let k = keys(engine, cursor, nav);
            let p = step(engine, cursor, pointer);
            (key_report(&k), report(&p))
        }
        Order::PointerFirst => {
            let p = step(engine, cursor, pointer);
            let k = keys(engine, cursor, nav);
            (key_report(&k), report(&p))
        }
    }
}

const ORDERS: [Order; 2] = [Order::KeysFirst, Order::PointerFirst];

#[test]
fn a_press_takes_over_an_open_keyboard_edit_and_spends_the_hold() {
    for order in ORDERS {
        let (mut engine, ids, cursor) = panel_of(&[at(50.0)]);
        let a = ids[0];
        assert_eq!(
            key_report(&keys(&mut engine, cursor, RIGHT)),
            Some((a, 51.0, false))
        );
        let down = both(&mut engine, cursor, order, RIGHT, press(on(51.0, 0)));
        assert_eq!(down, (None, None), "{order:?}");
        let keyed = focus_state(&engine, cursor);
        assert_eq!(
            (keyed.edited, keyed.edited_value, keyed.held_on),
            (None, None, None)
        );
        let owned = state(&engine, cursor);
        assert_eq!((owned.edited, owned.edited_value), (Some(a), Some(51.0)));
        for _ in 0..40 {
            let held = both(&mut engine, cursor, order, RIGHT, hold(on(51.0, 0)));
            assert_eq!(held, (None, None), "{order:?}");
        }
        let up = both(&mut engine, cursor, order, RIGHT, release(on(51.0, 0)));
        assert_eq!(up, (None, Some((a, 51.0, true))), "{order:?}");
        for _ in 0..40 {
            assert_eq!(keys(&mut engine, cursor, RIGHT), UiFocusResult::default());
        }
        assert_eq!(value(&engine, a), 51.0);
    }
}

#[test]
fn a_direction_pressed_during_the_drag_never_steps_even_after_the_release() {
    for order in ORDERS {
        let (mut engine, ids, cursor) = panel_of(&[at(50.0)]);
        let a = ids[0];
        step(&mut engine, cursor, press(on(50.0, 0)));
        for _ in 0..5 {
            let held = both(&mut engine, cursor, order, RIGHT, hold(on(50.0, 0)));
            assert_eq!(held, (None, None), "{order:?}");
        }
        both(&mut engine, cursor, order, RIGHT, release(on(50.0, 0)));
        for _ in 0..40 {
            assert_eq!(keys(&mut engine, cursor, RIGHT), UiFocusResult::default());
        }
        assert_eq!(value(&engine, a), 50.0);
    }
}

#[test]
fn tab_during_a_drag_frees_the_keys_elsewhere_and_not_on_the_slider() {
    let (mut engine, ids, cursor) = panel_of(&[at(50.0)]);
    let other = focus_panel(&mut engine, [500.0, 100.0], [240.0, 100.0], 1);
    let c = child(&mut engine, other, at(10.0));
    let a = ids[0];
    step(&mut engine, cursor, press(on(50.0, 0)));
    let tab = UiFocusNav {
        next_group: true,
        ..IDLE
    };
    keys(&mut engine, cursor, tab);
    assert_eq!(focus_state(&engine, cursor).focused, Some(c));
    step(&mut engine, cursor, hold(on(60.0, 0)));
    assert_eq!(focus_state(&engine, cursor).focused, Some(c));
    assert_eq!(
        key_report(&keys(&mut engine, cursor, RIGHT)),
        Some((c, 11.0, false))
    );
    assert_eq!(
        key_report(&keys(&mut engine, cursor, IDLE)),
        Some((c, 11.0, true))
    );
    step(&mut engine, cursor, hold(on(60.0, 0)));
    keys(&mut engine, cursor, tab);
    assert_eq!(focus_state(&engine, cursor).focused, Some(a));
    step(&mut engine, cursor, hold(on(60.0, 0)));
    assert_eq!(keys(&mut engine, cursor, RIGHT), UiFocusResult::default());
    let up = step(&mut engine, cursor, release(on(60.0, 0)));
    assert_eq!(report(&up), Some((a, 60.0, true)));
}

#[test]
fn a_press_on_another_slider_leaves_the_keys_edit_to_commit_itself() {
    for order in ORDERS {
        let (mut engine, ids, cursor) = panel_of(&[at(50.0), at(50.0)]);
        let (a, b) = (ids[0], ids[1]);
        keys(&mut engine, cursor, RIGHT);
        let down = both(&mut engine, cursor, order, RIGHT, press(on(50.0, 1)));
        let commit = match order {
            Order::KeysFirst => both(&mut engine, cursor, order, RIGHT, hold(on(50.0, 1))).0,
            Order::PointerFirst => down.0,
        };
        assert_eq!(commit, Some((a, 51.0, true)), "{order:?}");
        for _ in 0..40 {
            let held = both(&mut engine, cursor, order, RIGHT, hold(on(50.0, 1)));
            assert_eq!(held, (None, None), "{order:?}");
        }
        step(&mut engine, cursor, hold(on(60.0, 1)));
        let up = step(&mut engine, cursor, release(on(60.0, 1)));
        assert_eq!(report(&up), Some((b, 60.0, true)), "{order:?}");
        assert_eq!(value(&engine, a), 51.0);
    }
}

#[test]
fn a_focus_write_mid_drag_leaves_the_drag_alone_and_each_edit_commits_once() {
    for order in ORDERS {
        let (mut engine, ids, cursor) = panel_of(&[at(50.0), at(50.0)]);
        let (a, b) = (ids[0], ids[1]);
        step(&mut engine, cursor, press(on(50.0, 0)));
        write_focused(&mut engine, cursor, b);
        let first = both(&mut engine, cursor, order, RIGHT, hold(on(60.0, 0)));
        assert_eq!(first, (Some((b, 51.0, false)), Some((a, 60.0, false))));
        let second = both(&mut engine, cursor, order, IDLE, hold(on(60.0, 0)));
        assert_eq!(second, (Some((b, 51.0, true)), None), "{order:?}");

        write_focused(&mut engine, cursor, a);
        let blocked = both(&mut engine, cursor, order, RIGHT, hold(on(60.0, 0)));
        assert_eq!(blocked, (None, None), "{order:?}");
        write_focused(&mut engine, cursor, b);
        let up = both(&mut engine, cursor, order, IDLE, release(on(60.0, 0)));
        assert_eq!(up, (None, Some((a, 60.0, true))), "{order:?}");
        step(&mut engine, cursor, pointer(on(60.0, 0)));
        assert_eq!(focus_state(&engine, cursor).focused, Some(b));
    }
}

/// An edit on `a` abandoned at 60, with a press on `b` at 80 to follow.
fn abandoned() -> (Engine, EntityId, EntityId, EntityId) {
    let (mut engine, ids, cursor) = panel_of(&[at(50.0), at(50.0)]);
    step(&mut engine, cursor, press(on(50.0, 0)));
    step(&mut engine, cursor, hold(on(60.0, 0)));
    (engine, ids[0], ids[1], cursor)
}

#[test]
fn an_abandoned_edit_commits_on_the_next_call() {
    let (mut engine, a, _, cursor) = abandoned();
    let next = step(&mut engine, cursor, pointer(on(60.0, 0)));
    assert_eq!(report(&next), Some((a, 60.0, true)));
    assert_eq!(
        report(&step(&mut engine, cursor, pointer(on(60.0, 0)))),
        None
    );
}

#[test]
fn a_new_press_commits_the_old_edit_and_moves_at_once_reporting_from_the_next_call() {
    let (mut engine, a, b, cursor) = abandoned();
    let pressed = step(&mut engine, cursor, press(on(80.0, 1)));
    assert_eq!(report(&pressed), Some((a, 60.0, true)));
    assert_eq!(value(&engine, b), 80.0);
    let next = step(&mut engine, cursor, hold(on(80.0, 1)));
    assert_eq!(report(&next), Some((b, 80.0, false)));
    let up = step(&mut engine, cursor, release(on(80.0, 1)));
    assert_eq!(report(&up), Some((b, 80.0, true)));

    let (mut engine, a, b, cursor) = abandoned();
    let tapped = step(&mut engine, cursor, tap(on(80.0, 1)));
    assert_eq!(report(&tapped), Some((a, 60.0, true)));
    assert_eq!(value(&engine, b), 80.0);
    let next = step(&mut engine, cursor, pointer(on(80.0, 1)));
    assert_eq!(report(&next), Some((b, 80.0, true)));
    assert_eq!(report(&step(&mut engine, cursor, pointer(NOWHERE))), None);

    let (mut engine, a, _, cursor) = abandoned();
    let pressed = step(&mut engine, cursor, press(on(80.0, 0)));
    assert_eq!(report(&pressed), Some((a, 60.0, true)));
    assert_eq!(value(&engine, a), 80.0);
    let next = step(&mut engine, cursor, hold(on(80.0, 0)));
    assert_eq!(report(&next), Some((a, 80.0, false)));
}

#[test]
fn a_snapshot_between_the_commit_and_the_next_call_keeps_the_new_edit() {
    let (mut engine, a, b, cursor) = abandoned();
    let pressed = step(&mut engine, cursor, press(on(80.0, 1)));
    assert_eq!(report(&pressed), Some((a, 60.0, true)));
    let snapshot = match engine.execute(Command::EngineSnapshot).unwrap().body {
        ResponseBody::Snapshot { snapshot } => snapshot,
        other => panic!("expected a snapshot, got {other:?}"),
    };
    let mut restored = self::engine();
    restored
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .expect("restores");
    let next = step(&mut restored, cursor, hold(on(80.0, 1)));
    assert_eq!(report(&next), Some((b, 80.0, false)));
}

#[test]
fn an_edit_of_the_keys_that_the_pointer_commits_is_not_committed_again() {
    for hold_on in [false, true] {
        let (mut engine, _, b, cursor) = abandoned();
        // The tap commits the other slider, so its own commit is left for the next call.
        step(&mut engine, cursor, tap(on(94.0, 1)));
        assert_eq!(
            key_report(&keys(&mut engine, cursor, RIGHT)),
            Some((b, 95.0, false))
        );
        let next = step(&mut engine, cursor, pointer(on(94.0, 1)));
        assert_eq!(report(&next), Some((b, 95.0, true)));
        if hold_on {
            let repeat = (0..60).find_map(|_| key_report(&keys(&mut engine, cursor, RIGHT)));
            assert_eq!(repeat, Some((b, 96.0, false)));
            assert_eq!(
                key_report(&keys(&mut engine, cursor, IDLE)),
                Some((b, 96.0, true))
            );
        } else {
            assert_eq!(keys(&mut engine, cursor, IDLE), UiFocusResult::default());
        }
    }
}

#[test]
fn the_keys_work_from_the_second_call_after_the_pointer_step_stops() {
    let (mut engine, a, _, cursor) = abandoned();
    assert_eq!(keys(&mut engine, cursor, IDLE), UiFocusResult::default());
    assert_eq!(focus_state(&engine, cursor).grabbed, None);
    assert_eq!(
        key_report(&keys(&mut engine, cursor, RIGHT)),
        Some((a, 61.0, false))
    );
    assert_eq!(
        key_report(&keys(&mut engine, cursor, IDLE)),
        Some((a, 61.0, true))
    );
    let resumed = step(&mut engine, cursor, pointer(on(61.0, 0)));
    assert_eq!(report(&resumed), Some((a, 61.0, true)));
    assert_eq!(
        report(&step(&mut engine, cursor, pointer(on(61.0, 0)))),
        None
    );
}

#[test]
fn a_drag_ends_normally_after_the_focus_step_stops() {
    let (mut engine, a, _, cursor) = abandoned();
    step(&mut engine, cursor, hold(on(70.0, 0)));
    assert_eq!(focus_state(&engine, cursor).grabbed, Some(a));
    let up = step(&mut engine, cursor, release(on(70.0, 0)));
    assert_eq!(report(&up), Some((a, 70.0, true)));
    assert_eq!(focus_state(&engine, cursor).grabbed, None);
}

#[test]
fn a_slider_scrolled_by_the_pad_is_followed_and_a_culled_one_keeps_its_edit() {
    let mut engine = engine();
    let panel = focus_panel(&mut engine, [100.0, 100.0], [200.0, 100.0], 0);
    edit_group(&mut engine, panel, |g| g.clip = UiClipShape::Rect);
    let id = child(&mut engine, panel, at(50.0));
    for _ in 0..4 {
        let row = spawn(
            &mut engine,
            UiRect {
                size: [200.0, 40.0],
                group: Some(panel),
                ..UiRect::default()
            },
        );
        add(&mut engine, row, UiFocusable {});
    }
    let cursor = spawn(&mut engine, UiFocus::default());
    step(&mut engine, cursor, press(on(50.0, 0)));
    step(&mut engine, cursor, hold(on(60.0, 0)));

    let down = UiFocusNav { down: true, ..IDLE };
    let pad_down = |engine: &mut Engine| {
        keys(engine, cursor, down);
        keys(engine, cursor, IDLE);
        engine
            .world()
            .get::<UiLayout>(panel)
            .unwrap()
            .unwrap()
            .scroll
    };
    pad_down(&mut engine);
    let partly = pad_down(&mut engine);
    assert!(partly > 0.0 && partly < 24.0, "{partly}");
    step(&mut engine, cursor, hold(on(70.0, 0)));
    assert_eq!(value(&engine, id), 70.0);

    let culled_at = pad_down(&mut engine);
    assert!(culled_at >= 24.0, "{culled_at}");
    let culled = step(&mut engine, cursor, hold(on(90.0, 0)));
    assert_eq!((report(&culled), value(&engine, id)), (None, 70.0));
    assert_eq!(state(&engine, cursor).edited, Some(id));
    let up = step(&mut engine, cursor, release(on(90.0, 0)));
    assert_eq!(report(&up), Some((id, 70.0, true)));
}

#[test]
fn each_cursor_drags_only_a_slider_of_its_own_kind() {
    let (mut engine, sim, sim_cursor) = lone(at(50.0));
    let world = engine.world_mut();
    let shown = world.spawn_presentation();
    world.insert(shown, group([100.0, 200.0], WIDE)).unwrap();
    world.insert(shown, at(50.0)).unwrap();
    world.insert(shown, UiSlider::default()).unwrap();
    let label = world.spawn_presentation();
    let rect = UiRect {
        size: [40.0, 24.0],
        group: Some(sim),
        ..UiRect::default()
    };
    world.insert(label, rect).unwrap();
    let presentation = world.spawn_presentation();
    world.insert(presentation, UiFocus::default()).unwrap();

    // A presentation label over a sim slider passes the press to no slider.
    let over_label = step(&mut engine, presentation, tap([110.0, 112.0]));
    assert_eq!((over_label.hovered, over_label.value), (Some(label), None));
    assert_eq!(value(&engine, sim), 50.0);

    let down = step(&mut engine, presentation, tap([x(80.0), 212.0]));
    assert_eq!(report(&down), Some((shown, 80.0, true)));
    // The sim cursor never sees the presentation label.
    let down = step(&mut engine, sim_cursor, tap([110.0, 112.0]));
    assert_eq!(report(&down), Some((sim, 1.0, true)));
}

struct Cursor(EntityId);

/// A drag of the thumb from frame 2 to frame 40, moving a tick at a time.
fn drag_driver(world: &mut World, ctx: &SystemCtx) {
    let cursor = world.resource::<Cursor>().unwrap().0;
    let frame = ctx.frame.0;
    let at = [x(50.0) + frame.min(30) as f32 * 2.0, 112.0];
    let pointer = match frame {
        2 => press(at),
        3..40 => hold(at),
        40 => release(at),
        _ => pointer(at),
    };
    ui_pointer_step(world, cursor, pointer, now());
}

fn scripted_bare() -> Engine {
    let mut engine = Engine::builder()
        .system("drag_driver", drag_driver)
        .build()
        .expect("boots");
    engine.load_inline_scene(SCENE).expect("the scene loads");
    engine
}

fn scripted() -> Engine {
    let mut engine = scripted_bare();
    slider_in(&mut engine, group([100.0, 100.0], WIDE), at(50.0));
    let cursor = spawn(&mut engine, UiFocus::default());
    engine.world_mut().insert_resource(Cursor(cursor));
    engine
}

fn trace(engine: &mut Engine, ticks: usize) -> Vec<u64> {
    (0..ticks)
        .map(|_| {
            engine.advance_live();
            engine.world_hash().unwrap().as_u64()
        })
        .collect()
}

#[test]
fn a_drag_replays_on_any_thread_count() {
    let whole = par::with_threads(1, || trace(&mut scripted(), 60));
    assert_eq!(whole, par::with_threads(1, || trace(&mut scripted(), 60)));
    assert_eq!(whole, par::with_threads(8, || trace(&mut scripted(), 60)));
    assert!(whole.windows(2).any(|w| w[0] != w[1]), "the drag moves");
}

#[test]
fn a_restore_mid_drag_continues_the_edit() {
    let whole = trace(&mut scripted(), 60);
    let mut first = scripted();
    let split = 20;
    assert_eq!(trace(&mut first, split), whole[..split]);
    let cursor = first.world().resource::<Cursor>().unwrap().0;
    let mid = state(&first, cursor);
    assert!(mid.edited_value.is_some(), "mid-edit: {mid:?}");
    let snapshot = match first.execute(Command::EngineSnapshot).unwrap().body {
        ResponseBody::Snapshot { snapshot } => snapshot,
        other => panic!("expected a snapshot, got {other:?}"),
    };
    let mut restored = scripted_bare();
    restored
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .expect("restores");
    restored.world_mut().insert_resource(Cursor(cursor));
    assert_eq!(trace(&mut restored, whole.len() - split), whole[split..]);
}

#[test]
fn a_session_without_a_slider_writes_none_of_the_new_fields() {
    let mut engine = engine();
    let panel = focus_panel(&mut engine, [100.0, 100.0], [240.0, 200.0], 0);
    let button = spawn(
        &mut engine,
        UiRect {
            size: [100.0, 24.0],
            group: Some(panel),
            ..UiRect::default()
        },
    );
    add(&mut engine, button, UiFocusable {});
    let cursor = spawn(&mut engine, UiFocus::default());
    for pointer in [
        press([110.0, 110.0]),
        hold([120.0, 110.0]),
        release([120.0, 110.0]),
    ] {
        step(&mut engine, cursor, pointer);
        keys(&mut engine, cursor, RIGHT);
        let pointed = serde_json::to_value(state(&engine, cursor)).unwrap();
        for field in ["grabbed_slider", "edited", "edited_value"] {
            assert!(pointed.get(field).is_none(), "{pointed}");
        }
        let focused = serde_json::to_value(focus_state(&engine, cursor)).unwrap();
        assert!(focused.get("grabbed").is_none(), "{focused}");
    }
}

const SEEDS: u64 = 300;

/// One random tick: the pointer, the keys and, now and then, a range or an `enabled` change.
fn random_tick(
    rng: &mut DeterministicRng,
    engine: &mut Engine,
    ids: &[EntityId],
    down: &mut bool,
) -> (UiPointer, UiFocusNav) {
    if rng.gen_range_u32(0..10) == 0 {
        let id = ids[rng.gen_range_usize(0..ids.len())];
        let max = f64::from(rng.gen_range_u32(0..11) * 10);
        edit_value(engine, id, |v| v.max = max);
    }
    if rng.gen_range_u32(0..16) == 0 {
        let id = ids[rng.gen_range_usize(0..ids.len())];
        edit_value(engine, id, |v| v.enabled = !v.enabled);
    }
    let flip = rng.gen_range_u32(0..4) == 0;
    let (pressed, released) = if flip && rng.gen_range_u32(0..6) == 0 {
        (true, true)
    } else {
        (flip && !*down, flip && *down)
    };
    *down = !released && (pressed || *down);
    let notches = [1.0, -1.0, 0.4, -0.3][rng.gen_range_usize(0..4)];
    let wheeled = rng.gen_range_u32(0..3) == 0;
    let pointer = UiPointer {
        pressed,
        released,
        held: *down,
        wheel: [0.0, if wheeled { notches } else { 0.0 }],
        coarse: rng.gen_range_u32(0..8) == 0,
        ..pointer([
            (90 + rng.gen_range_u32(0..230)) as f32,
            (100 + rng.gen_range_u32(0..80)) as f32,
        ])
    };
    let direction = rng.gen_range_u32(0..5);
    let nav = UiFocusNav {
        right: direction == 1,
        left: direction == 2,
        down: direction == 3,
        coarse: rng.gen_range_u32(0..8) == 0,
        ..IDLE
    };
    (pointer, nav)
}

#[test]
fn random_mouse_and_keys_commit_each_value_once_and_leave_no_edit_open() {
    for seed in 0..SEEDS {
        let mut rng = DeterministicRng::new(seed);
        let (mut engine, ids, cursor) = panel_of(&[
            UiValue {
                wheel_steps: 1,
                ..at(50.0)
            },
            UiValue {
                wheel_steps: 3,
                step: 5.0,
                ..at(50.0)
            },
            at(20.0),
        ]);
        let order = ORDERS[seed as usize % 2];
        let mut down = false;
        // Per control: the value last committed, until the value leaves it.
        let mut committed = [None::<f64>; 3];
        for tick in 0..70 {
            // The last ticks release everything: two calls of each step, and no edit stays open.
            let (pointer, nav) = match tick {
                68.. => (
                    UiPointer {
                        released: tick == 68 && down,
                        ..pointer(NOWHERE)
                    },
                    IDLE,
                ),
                _ => random_tick(&mut rng, &mut engine, &ids, &mut down),
            };
            let context = format!("seed {seed} tick {tick}");
            for call in 0..2 {
                let mut pressed = false;
                let result = if (call == 0) == matches!(order, Order::KeysFirst) {
                    key_report(&keys(&mut engine, cursor, nav))
                } else {
                    let pointed = step(&mut engine, cursor, pointer);
                    assert_eq!(pointed.activation, None, "{context}");
                    pressed = pointer.pressed;
                    report(&pointed)
                };
                // A press begins a new edit, which may commit the value the last one did.
                if pressed {
                    committed = [None; 3];
                }
                if let Some((id, value, true)) = result {
                    let i = ids.iter().position(|&c| c == id).unwrap();
                    assert_ne!(committed[i], Some(value), "{context}: control {i} again");
                    committed[i] = (!pressed).then_some(value);
                }
                for (i, &id) in ids.iter().enumerate() {
                    let control = engine.world().get::<UiValue>(id).unwrap().unwrap();
                    assert!(
                        control.value.is_finite()
                            && (control.min..=control.max).contains(&control.value),
                        "{context}: control {i} holds {} in {}..={}",
                        control.value,
                        control.min,
                        control.max
                    );
                    if committed[i] != Some(control.value) {
                        committed[i] = None;
                    }
                }
            }
        }
        let (pointed, focused) = (state(&engine, cursor), focus_state(&engine, cursor));
        assert_eq!(
            (pointed.edited, pointed.grabbed_slider, pointed.thumb_grab),
            (None, None, None),
            "seed {seed}"
        );
        assert_eq!(
            (focused.edited, focused.grabbed),
            (None, None),
            "seed {seed}"
        );
    }
}
