//! The mouse wheel over a `UiValue` that opted in with `wheel_steps`: each change commits at once,
//! a scroller under the pointer wins, and parts of a notch add up until something clears them.

use ludion_core::ids::EntityId;
use ludion_core::par;
use ludion_core::time::{SimTime, TickRate};
use ludion_ecs::{SystemCtx, World};
use ludion_engine::components::{
    Anchor, UiClipShape, UiFocus, UiFocusGroup, UiFocusState, UiFocusable, UiGroup, UiLayout,
    UiLayoutDirection, UiPointerState, UiRect, UiScrollBar, UiText,
};
use ludion_engine::ui::{
    UiFocusNav, UiFocusResult, UiPointer, UiPointerResult, ui_focus_step, ui_pick, ui_pointer_step,
    ui_scroll_by,
};
use ludion_engine::{Engine, UiSlider, UiValue};
use ludion_protocol::command::EngineRestoreParams;
use ludion_protocol::{Command, ResponseBody};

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
/// Over the lone slider's track, clear of the thumb of a value at 50.
const OVER: [f32; 2] = [150.0, 112.0];
/// The thumb centre of the lone slider at 50, and at 60.
const THUMB: [f32; 2] = [200.0, 112.0];
const THUMB_60: [f32; 2] = [218.4, 112.0];
/// The second row of a panel.
const OVER_SECOND: [f32; 2] = [150.0, 136.0];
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
        wheel_steps: 1,
        ..UiValue::default()
    }
}

fn slider_in(engine: &mut Engine, group: UiGroup, value: UiValue) -> EntityId {
    let id = spawn(engine, group);
    add(engine, id, value);
    add(engine, id, UiSlider::default());
    id
}

/// A 200 × 24 slider at `[100, 100]` and a cursor.
fn lone(value: UiValue) -> (Engine, EntityId, EntityId) {
    let mut engine = engine();
    let id = slider_in(&mut engine, group([100.0, 100.0], WIDE), value);
    let cursor = spawn(&mut engine, UiFocus::default());
    (engine, id, cursor)
}

fn focus_panel(engine: &mut Engine, offset: [f32; 2], size: [f32; 2]) -> EntityId {
    let id = spawn(engine, group(offset, size));
    add(engine, id, UiLayout::default());
    add(engine, id, UiFocusGroup::default());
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
    let panel = focus_panel(&mut engine, [100.0, 100.0], [240.0, 200.0]);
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

fn wheel(position: [f32; 2], wheel: [f32; 2]) -> UiPointer {
    UiPointer {
        wheel,
        ..pointer(position)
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

fn step(engine: &mut Engine, cursor: EntityId, pointer: UiPointer) -> UiPointerResult {
    ui_pointer_step(engine.world_mut(), cursor, pointer, now())
}

/// A tick of the vertical wheel over [`OVER`].
fn turn(engine: &mut Engine, cursor: EntityId, notches: f32) -> UiPointerResult {
    step(engine, cursor, wheel(OVER, [0.0, notches]))
}

const RIGHT: UiFocusNav = UiFocusNav {
    up: false,
    down: false,
    left: false,
    right: true,
    stick: [0.0, 0.0],
    next_group: false,
    prev_group: false,
    activate: false,
    back: false,
    coarse: false,
};
const IDLE: UiFocusNav = UiFocusNav {
    right: false,
    ..RIGHT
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

#[test]
fn a_notch_steps_and_commits_at_once() {
    let (mut engine, id, cursor) = lone(at(50.0));
    let up = turn(&mut engine, cursor, 1.0);
    assert_eq!(report(&up), Some((id, 51.0, true)));
    assert!(up.wheel_consumed);
    let after = state(&engine, cursor);
    assert_eq!((after.edited, after.edited_value), (None, None));
    assert!(after.wheel_consumed);
    assert_eq!(report(&turn(&mut engine, cursor, 0.0)), None);
    assert_eq!(
        report(&turn(&mut engine, cursor, -1.0)),
        Some((id, 50.0, true))
    );
    assert_eq!(
        report(&turn(&mut engine, cursor, 3.0)),
        Some((id, 53.0, true))
    );

    edit_value(&mut engine, id, |v| v.wheel_steps = 5);
    assert_eq!(
        report(&turn(&mut engine, cursor, -1.0)),
        Some((id, 48.0, true))
    );
    assert_eq!(
        report(&turn(&mut engine, cursor, 3.0)),
        Some((id, 63.0, true))
    );
}

#[test]
fn a_control_that_did_not_opt_in_leaves_the_wheel_alone() {
    let (mut engine, id, cursor) = lone(UiValue {
        value: 50.0,
        ..UiValue::default()
    });
    for notches in [1.0, -1.0, 0.5] {
        let result = turn(&mut engine, cursor, notches);
        assert_eq!(
            (report(&result), result.wheel_consumed),
            (None, false),
            "{notches}"
        );
    }
    assert_eq!(value(&engine, id), 50.0);
}

#[test]
fn an_end_and_a_control_that_cannot_move_take_the_wheel_and_keep_nothing() {
    let disabled = UiValue {
        enabled: false,
        ..at(50.0)
    };
    let locked = UiValue {
        max: 0.0,
        ..at(0.0)
    };
    for (control, notches) in [
        (at(100.0), 1.5),
        (at(0.0), -1.5),
        (disabled, 0.5),
        (locked, 0.5),
    ] {
        let before = control.value;
        let (mut engine, id, cursor) = lone(control);
        let result = turn(&mut engine, cursor, notches);
        assert!(result.wheel_consumed, "{notches}");
        assert_eq!(report(&result), None, "{notches}");
        assert_eq!(value(&engine, id), before);
        assert_eq!(state(&engine, cursor).wheel_rest, 0.0, "{notches}");
    }
}

#[test]
fn an_off_grid_value_steps_to_the_next_legal_one() {
    let off = UiValue {
        step: 10.0,
        ..at(12.5)
    };
    let (mut engine, id, cursor) = lone(off.clone());
    assert_eq!(
        report(&turn(&mut engine, cursor, 0.5)),
        None,
        "half a notch"
    );
    assert_eq!(value(&engine, id), 12.5);
    assert_eq!(
        report(&turn(&mut engine, cursor, 0.5)),
        Some((id, 20.0, true))
    );
    let (mut engine, id, cursor) = lone(off);
    assert_eq!(
        report(&turn(&mut engine, cursor, -1.0)),
        Some((id, 10.0, true))
    );
}

#[test]
fn coarse_takes_big_steps_and_the_horizontal_wheel() {
    let coarse = |notches: [f32; 2]| UiPointer {
        coarse: true,
        ..wheel(OVER, notches)
    };
    for (big_step, expected) in [(Some(5.0), 55.0), (None, 60.0)] {
        let control = UiValue {
            big_step,
            ..at(50.0)
        };
        for notches in [[0.0, 1.0], [1.0, 0.0]] {
            let (mut engine, id, cursor) = lone(control.clone());
            let result = step(&mut engine, cursor, coarse(notches));
            assert_eq!(report(&result), Some((id, expected, true)), "{notches:?}");
        }
    }

    let (mut engine, id, cursor) = lone(at(50.0));
    let both = step(&mut engine, cursor, coarse([-1.0, 1.0]));
    assert_eq!(report(&both), Some((id, 60.0, true)), "the vertical counts");
    let sideways = step(&mut engine, cursor, wheel(OVER, [1.0, 0.0]));
    assert_eq!((report(&sideways), value(&engine, id)), (None, 60.0));
    let odd = step(&mut engine, cursor, coarse([1.0, f32::NAN]));
    assert_eq!(report(&odd), Some((id, 70.0, true)));
}

#[test]
fn a_huge_turn_reaches_the_end_and_keeps_nothing() {
    let (mut engine, id, cursor) = lone(at(50.0));
    assert_eq!(
        report(&turn(&mut engine, cursor, 1e30)),
        Some((id, 100.0, true))
    );
    assert_eq!(state(&engine, cursor).wheel_rest, 0.0);
    assert_eq!(
        report(&turn(&mut engine, cursor, -f32::MAX)),
        Some((id, 0.0, true))
    );
    assert_eq!(state(&engine, cursor).wheel_rest, 0.0);
}

#[test]
fn parts_of_a_notch_add_up_over_ticks_with_or_without_idle_ones_between() {
    for (part, ticks) in [(0.1, 10), (1.0 / 12.0, 12)] {
        for idle in [false, true] {
            let (mut engine, id, cursor) = lone(at(50.0));
            for tick in 1..=ticks {
                let result = turn(&mut engine, cursor, part);
                assert!(result.wheel_consumed);
                let expected = (tick == ticks).then_some((id, 51.0, true));
                assert_eq!(report(&result), expected, "{part} tick {tick}, idle {idle}");
                if idle {
                    let rested = turn(&mut engine, cursor, 0.0);
                    assert_eq!((report(&rested), rested.wheel_consumed), (None, false));
                }
            }
            assert_eq!(state(&engine, cursor).wheel_rest, 0.0, "{part}");
        }
    }
}

/// Leaves three quarters of a notch on the lone slider at 50.
fn primed() -> (Engine, EntityId, EntityId) {
    let (mut engine, id, cursor) = lone(at(50.0));
    turn(&mut engine, cursor, 0.75);
    assert_eq!(state(&engine, cursor).wheel_rest, 0.75);
    (engine, id, cursor)
}

#[test]
fn the_rest_is_dropped_over_another_control_or_none() {
    let (mut engine, ids, cursor) = panel_of(&[at(50.0), at(50.0)]);
    turn(&mut engine, cursor, 0.75);
    let other = step(&mut engine, cursor, wheel(OVER_SECOND, [0.0, 0.5]));
    assert_eq!(report(&other), None, "the second control starts from 0");
    turn(&mut engine, cursor, 0.5);
    assert_eq!(
        (value(&engine, ids[0]), value(&engine, ids[1])),
        (50.0, 50.0)
    );

    let (mut engine, id, cursor) = primed();
    step(&mut engine, cursor, pointer(NOWHERE));
    assert_eq!(state(&engine, cursor).wheel_rest, 0.0);
    turn(&mut engine, cursor, 0.5);
    assert_eq!(value(&engine, id), 50.0);
}

#[test]
fn a_reversed_wheel_drops_the_rest_before_adding() {
    let (mut engine, id, cursor) = primed();
    turn(&mut engine, cursor, -0.5);
    assert_eq!(state(&engine, cursor).wheel_rest, -0.5);
    turn(&mut engine, cursor, -0.5);
    assert_eq!(value(&engine, id), 49.0);
}

#[test]
fn the_rest_is_dropped_at_the_end_it_is_pushed_to() {
    for (from, notches) in [(99.0, 1.5), (100.0, 0.75), (1.0, -1.5), (0.0, -0.75)] {
        let (mut engine, id, cursor) = lone(at(from));
        turn(&mut engine, cursor, notches);
        edit_value(&mut engine, id, |v| v.value = 50.0);
        turn(&mut engine, cursor, notches.signum() * 0.5);
        assert_eq!(value(&engine, id), 50.0, "from {from} by {notches}");
    }
}

#[test]
fn the_rest_is_dropped_while_the_control_cannot_move() {
    let breaks: [fn(&mut UiValue); 2] = [|v| v.enabled = false, |v| v.max = 0.0];
    for broken in breaks {
        for notches in [0.0, 0.1] {
            let (mut engine, id, cursor) = primed();
            edit_value(&mut engine, id, broken);
            turn(&mut engine, cursor, notches);
            assert_eq!(state(&engine, cursor).wheel_rest, 0.0, "{notches}");
            edit_value(&mut engine, id, |v| {
                (v.enabled, v.max, v.value) = (true, 100.0, 50.0);
            });
            turn(&mut engine, cursor, 0.5);
            assert_eq!(value(&engine, id), 50.0, "{notches}");
        }
    }
}

#[test]
fn the_rest_is_dropped_while_the_slider_is_held() {
    let (mut engine, id, cursor) = primed();
    step(&mut engine, cursor, press(THUMB));
    assert_eq!(state(&engine, cursor).grabbed_slider, Some(id));
    assert_eq!(state(&engine, cursor).wheel_rest, 0.0);
    step(&mut engine, cursor, release(THUMB));
    turn(&mut engine, cursor, 0.5);
    assert_eq!(value(&engine, id), 50.0);
}

/// A clipped group of `direction` at `[100, 100]` holding a focusable slider, then `rows` rows.
fn scrolled(direction: UiLayoutDirection, rows: usize) -> (Engine, EntityId, EntityId, EntityId) {
    let mut engine = engine();
    let list = spawn(
        &mut engine,
        UiGroup {
            clip: UiClipShape::Rect,
            ..group([100.0, 100.0], [200.0, 100.0])
        },
    );
    add(
        &mut engine,
        list,
        UiLayout {
            direction,
            ..UiLayout::default()
        },
    );
    let id = child(&mut engine, list, at(50.0));
    add_rows(&mut engine, list, rows);
    let cursor = spawn(&mut engine, UiFocus::default());
    (engine, list, id, cursor)
}

fn add_rows(engine: &mut Engine, list: EntityId, rows: usize) -> Vec<EntityId> {
    (0..rows)
        .map(|_| {
            spawn(
                engine,
                UiRect {
                    size: [100.0, 40.0],
                    group: Some(list),
                    ..UiRect::default()
                },
            )
        })
        .collect()
}

fn scroll(engine: &Engine, list: EntityId) -> f32 {
    engine
        .world()
        .get::<UiLayout>(list)
        .unwrap()
        .unwrap()
        .scroll
}

#[test]
fn a_scroller_under_the_pointer_keeps_the_wheel_even_at_its_end() {
    for direction in [UiLayoutDirection::Column, UiLayoutDirection::Row] {
        let (mut engine, list, id, cursor) = scrolled(direction, 5);
        let up = turn(&mut engine, cursor, 1.0);
        assert!(up.wheel_consumed, "at its start");
        assert_eq!((report(&up), scroll(&engine, list)), (None, 0.0));
        let down = turn(&mut engine, cursor, -0.5);
        assert!(down.wheel_consumed);
        assert_eq!(scroll(&engine, list), 20.0, "{direction:?}");
        assert_eq!(state(&engine, cursor).wheel_rest, 0.0);
        assert_eq!(value(&engine, id), 50.0);
        // The other axis is the scroller's too.
        let sideways = step(
            &mut engine,
            cursor,
            UiPointer {
                coarse: true,
                ..wheel(OVER, [1.0, 0.0])
            },
        );
        assert_eq!((report(&sideways), value(&engine, id)), (None, 50.0));
    }
}

#[test]
fn a_scroller_that_takes_the_wheel_drops_the_rest() {
    let (mut engine, list, id, cursor) = scrolled(UiLayoutDirection::Column, 0);
    let first = turn(&mut engine, cursor, 0.75);
    assert!(first.wheel_consumed, "a page that does not overflow");
    assert_eq!(state(&engine, cursor).wheel_rest, 0.75);
    let rows = add_rows(&mut engine, list, 5);
    turn(&mut engine, cursor, 0.75);
    assert_eq!(state(&engine, cursor).wheel_rest, 0.0);
    for row in rows {
        engine.world_mut().despawn(row).unwrap();
    }
    ui_scroll_by(engine.world_mut(), list, -1e9);
    engine
        .world_mut()
        .get_mut::<UiLayout>(list)
        .unwrap()
        .unwrap()
        .scroll = 0.0;
    turn(&mut engine, cursor, 0.5);
    assert_eq!(value(&engine, id), 50.0);
    assert_eq!(
        report(&turn(&mut engine, cursor, 0.5)),
        Some((id, 51.0, true))
    );
}

#[test]
fn the_nearest_control_answers_for_the_wheel() {
    let (mut engine, outer, cursor) = lone(at(50.0));
    let inner = slider_in(
        &mut engine,
        UiGroup {
            group: Some(outer),
            ..group([0.0, 0.0], WIDE)
        },
        UiValue {
            value: 50.0,
            ..UiValue::default()
        },
    );
    let result = turn(&mut engine, cursor, 1.0);
    assert_eq!((report(&result), result.wheel_consumed), (None, false));
    assert_eq!((value(&engine, outer), value(&engine, inner)), (50.0, 50.0));
    edit_value(&mut engine, inner, |v| v.wheel_steps = 1);
    let result = turn(&mut engine, cursor, 1.0);
    assert_eq!(report(&result), Some((inner, 51.0, true)));
}

#[test]
fn a_label_a_button_and_the_track_are_over_the_control_and_focus_stays() {
    let (mut engine, ids, cursor) = panel_of(&[at(50.0), at(50.0)]);
    let (a, b) = (ids[0], ids[1]);
    add(&mut engine, a, UiLayout::default());
    add(&mut engine, a, UiFocusGroup::default());
    let button = spawn(
        &mut engine,
        UiRect {
            size: [40.0, 24.0],
            group: Some(a),
            ..UiRect::default()
        },
    );
    add(&mut engine, button, UiFocusable {});
    let label = spawn(
        &mut engine,
        UiText {
            group: Some(a),
            order: 5,
            ..serde_json::from_value(serde_json::json!({ "text": "VOLUME" })).unwrap()
        },
    );

    let mut expected = 50.0;
    let points = [a, button, label].map(|over| (over, point_on(&engine, over)));
    for (over, position) in points {
        step(&mut engine, cursor, pointer(position));
        write_focused(&mut engine, cursor, b);
        let result = step(&mut engine, cursor, wheel(position, [0.0, 1.0]));
        assert_eq!(result.hovered, Some(over));
        expected += 1.0;
        assert_eq!(report(&result), Some((a, expected, true)), "{over:?}");
        assert_eq!(focus_state(&engine, cursor).focused, Some(b), "{over:?}");
    }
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
fn nothing_steps_while_a_thumb_is_held() {
    let (mut engine, id, cursor) = lone(at(50.0));
    step(&mut engine, cursor, press(THUMB));
    for pointer in [
        UiPointer {
            wheel: [0.0, 3.0],
            ..hold(THUMB)
        },
        UiPointer {
            wheel: [0.0, 3.0],
            ..release(THUMB)
        },
    ] {
        let result = step(&mut engine, cursor, pointer);
        assert!(result.wheel_consumed);
        assert_eq!((report(&result), value(&engine, id)), (None, 50.0));
    }

    let (mut engine, id, cursor) = lone(at(50.0));
    let list = spawn(
        &mut engine,
        UiGroup {
            clip: UiClipShape::Rect,
            ..group([900.0, 100.0], [200.0, 100.0])
        },
    );
    add(&mut engine, list, UiLayout::default());
    add(&mut engine, list, UiScrollBar::default());
    add_rows(&mut engine, list, 5);
    step(&mut engine, cursor, press([1096.0, 110.0]));
    assert!(state(&engine, cursor).thumb_grab.is_some(), "on the bar");
    let result = step(
        &mut engine,
        cursor,
        UiPointer {
            wheel: [0.0, 3.0],
            ..hold(OVER)
        },
    );
    assert!(result.wheel_consumed);
    assert_eq!((report(&result), value(&engine, id)), (None, 50.0));

    // A press on nothing is no grab.
    let (mut engine, id, cursor) = lone(at(50.0));
    step(&mut engine, cursor, press(NOWHERE));
    let result = step(
        &mut engine,
        cursor,
        UiPointer {
            wheel: [0.0, 1.0],
            ..hold(OVER)
        },
    );
    assert_eq!(report(&result), Some((id, 51.0, true)));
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
fn a_wheel_change_takes_over_an_open_keyboard_edit_and_spends_the_hold() {
    for order in ORDERS {
        let (mut engine, ids, cursor) = panel_of(&[at(50.0)]);
        let a = ids[0];
        assert_eq!(
            key_report(&keys(&mut engine, cursor, RIGHT)),
            Some((a, 51.0, false))
        );
        let turned = both(&mut engine, cursor, order, RIGHT, wheel(OVER, [0.0, 1.0]));
        assert_eq!(turned, (None, Some((a, 52.0, true))), "{order:?}");
        let keyed = focus_state(&engine, cursor);
        assert_eq!(
            (keyed.edited, keyed.edited_value, keyed.held_on),
            (None, None, None)
        );
        for _ in 0..40 {
            let held = both(&mut engine, cursor, order, RIGHT, pointer(OVER));
            assert_eq!(held, (None, None), "{order:?}");
        }
        assert_eq!(value(&engine, a), 52.0);
    }
}

#[test]
fn a_wheel_that_changes_nothing_leaves_the_keyboard_edit_to_commit() {
    for order in ORDERS {
        let (mut engine, ids, cursor) = panel_of(&[at(99.0)]);
        let a = ids[0];
        keys(&mut engine, cursor, RIGHT);
        let turned = both(&mut engine, cursor, order, RIGHT, wheel(OVER, [0.0, 1.0]));
        assert_eq!(turned, (None, None), "{order:?}");
        assert_eq!(focus_state(&engine, cursor).edited, Some(a));
        let let_go = both(&mut engine, cursor, order, IDLE, pointer(OVER));
        assert_eq!(let_go, (Some((a, 100.0, true)), None), "{order:?}");
    }
}

/// A drag of `a` to 60 that no release ends, over a panel of two.
fn abandoned() -> (Engine, EntityId, EntityId, EntityId) {
    let (mut engine, ids, cursor) = panel_of(&[at(50.0), at(50.0)]);
    step(&mut engine, cursor, press(THUMB));
    step(&mut engine, cursor, hold(THUMB_60));
    (engine, ids[0], ids[1], cursor)
}

#[test]
fn a_step_behind_another_controls_commit_is_taken_at_once_and_committed_next() {
    let (mut engine, a, b, cursor) = abandoned();
    let first = step(&mut engine, cursor, wheel(OVER_SECOND, [0.0, 1.0]));
    assert_eq!(report(&first), Some((a, 60.0, true)));
    assert_eq!(value(&engine, b), 51.0);
    let owned = state(&engine, cursor);
    assert_eq!((owned.edited, owned.edited_value), (Some(b), Some(50.0)));
    let next = step(&mut engine, cursor, pointer(OVER_SECOND));
    assert_eq!(report(&next), Some((b, 51.0, true)));
    assert_eq!(
        report(&step(&mut engine, cursor, pointer(OVER_SECOND))),
        None
    );

    let (mut engine, _, b, cursor) = abandoned();
    step(&mut engine, cursor, wheel(OVER_SECOND, [0.0, 1.0]));
    for expected in [52.0, 53.0, 54.0] {
        let turned = step(&mut engine, cursor, wheel(OVER_SECOND, [0.0, 1.0]));
        assert_eq!(report(&turned), Some((b, expected, true)));
    }
    assert_eq!(state(&engine, cursor).edited, None);
}

#[test]
fn the_wheel_over_the_abandoned_control_commits_once_with_the_final_value() {
    let (mut engine, a, _, cursor) = abandoned();
    let turned = step(&mut engine, cursor, wheel(OVER, [0.0, 1.0]));
    assert_eq!(report(&turned), Some((a, 61.0, true)));
    assert_eq!(state(&engine, cursor).edited, None);
    assert_eq!(report(&step(&mut engine, cursor, pointer(OVER))), None);
}

#[test]
fn an_edit_taken_from_the_keys_behind_a_commit_keeps_their_last_value() {
    let (mut engine, a, b, cursor) = abandoned();
    write_focused(&mut engine, cursor, b);
    assert_eq!(
        key_report(&keys(&mut engine, cursor, RIGHT)),
        Some((b, 51.0, false))
    );
    let turned = step(&mut engine, cursor, wheel(OVER_SECOND, [0.0, 1.0]));
    assert_eq!(report(&turned), Some((a, 60.0, true)));
    let owned = state(&engine, cursor);
    assert_eq!((owned.edited, owned.edited_value), (Some(b), Some(51.0)));
    assert_eq!(focus_state(&engine, cursor).edited, None);
    assert_eq!(keys(&mut engine, cursor, IDLE), UiFocusResult::default());
    let next = step(&mut engine, cursor, pointer(OVER_SECOND));
    assert_eq!(report(&next), Some((b, 52.0, true)));
}

/// A group holding a `UiRect` and a `UiValue`, with no `UiSlider`, at `[x, 100]`.
fn dial(world: &mut World, spawn: fn(&mut World) -> EntityId, x: f32) -> EntityId {
    let id = spawn(world);
    world.insert(id, group([x, 100.0], WIDE)).unwrap();
    world.insert(id, at(50.0)).unwrap();
    let face = spawn(world);
    let rect = UiRect {
        size: WIDE,
        group: Some(id),
        ..UiRect::default()
    };
    world.insert(face, rect).unwrap();
    id
}

#[test]
fn a_control_without_a_slider_or_a_layout_takes_the_wheel_of_its_own_kind() {
    let mut engine = engine();
    let world = engine.world_mut();
    let sim = dial(world, World::spawn, 100.0);
    let shown = dial(world, World::spawn_presentation, 500.0);
    let sim_cursor = world.spawn();
    world.insert(sim_cursor, UiFocus::default()).unwrap();
    let presentation = world.spawn_presentation();
    world.insert(presentation, UiFocus::default()).unwrap();
    assert_eq!(world.component_count::<UiLayout>(), 0);

    let over_sim = wheel(OVER, [0.0, 1.0]);
    let over_shown = wheel([550.0, 112.0], [0.0, 1.0]);
    let result = step(&mut engine, sim_cursor, over_sim);
    assert_eq!(report(&result), Some((sim, 51.0, true)));
    let result = step(&mut engine, presentation, over_shown);
    assert_eq!(report(&result), Some((shown, 51.0, true)));
    for (cursor, other) in [(sim_cursor, over_shown), (presentation, over_sim)] {
        let result = step(&mut engine, cursor, other);
        assert_eq!((report(&result), result.wheel_consumed), (None, false));
    }
    assert_eq!((value(&engine, sim), value(&engine, shown)), (51.0, 51.0));
}

struct Cursor(EntityId);

/// Three tenths of a notch each tick.
fn wheel_driver(world: &mut World, _: &SystemCtx) {
    let cursor = world.resource::<Cursor>().unwrap().0;
    ui_pointer_step(world, cursor, wheel(OVER, [0.0, 0.3]), now());
}

fn scripted_bare() -> Engine {
    let mut engine = Engine::builder()
        .system("wheel_driver", wheel_driver)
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
fn a_turning_wheel_replays_on_any_thread_count() {
    let whole = par::with_threads(1, || trace(&mut scripted(), 30));
    assert_eq!(whole, par::with_threads(1, || trace(&mut scripted(), 30)));
    assert_eq!(whole, par::with_threads(8, || trace(&mut scripted(), 30)));
    assert!(whole.windows(2).any(|w| w[0] != w[1]), "the wheel moves");
}

#[test]
fn a_restored_snapshot_keeps_the_rest() {
    let (mut engine, id, cursor) = lone(at(50.0));
    turn(&mut engine, cursor, 0.5);
    let snapshot = match engine.execute(Command::EngineSnapshot).unwrap().body {
        ResponseBody::Snapshot { snapshot } => snapshot,
        other => panic!("expected a snapshot, got {other:?}"),
    };
    let mut restored = self::engine();
    restored
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .expect("restores");
    assert_eq!(state(&restored, cursor).wheel_rest, 0.5);
    assert_eq!(
        report(&turn(&mut restored, cursor, 0.5)),
        Some((id, 51.0, true))
    );
}

#[test]
fn an_idle_mouse_over_a_control_with_a_rest_leaves_the_hash_still() {
    let (mut engine, _, cursor) = primed();
    turn(&mut engine, cursor, 0.0);
    let still = engine.world_hash().unwrap();
    for _ in 0..60 {
        turn(&mut engine, cursor, 0.0);
    }
    assert_eq!(engine.world_hash().unwrap(), still);
    assert_eq!(state(&engine, cursor).wheel_rest, 0.75);
}

#[test]
fn a_session_without_an_opted_in_control_writes_no_rest() {
    let (mut engine, _, cursor) = lone(UiValue {
        value: 50.0,
        ..UiValue::default()
    });
    for notches in [0.3, -0.3, 1.0, 0.0] {
        turn(&mut engine, cursor, notches);
        let written = serde_json::to_value(state(&engine, cursor)).unwrap();
        assert!(written.get("wheel_rest").is_none(), "{written}");
    }
}
