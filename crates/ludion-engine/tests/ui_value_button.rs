//! `UiValueStep` under both UI steps: a press holds the button and repeats, `activate` steps once,
//! and every change is committed exactly once, by one of them.

use std::path::Path;

use ludion_core::diagnostics::Diagnostic;
use ludion_core::ids::EntityId;
use ludion_core::par;
use ludion_core::rng::DeterministicRng;
use ludion_core::time::{SimTime, TickRate};
use ludion_ecs::{SystemCtx, World};
use ludion_engine::components::{
    Anchor, UiDraggable, UiFocus, UiFocusGroup, UiFocusState, UiFocusable, UiGroup, UiLayout,
    UiList, UiPointerState, UiRect,
};
use ludion_engine::ui::{
    UiFocusNav, UiFocusResult, UiPointer, UiPointerResult, ui_focus_step, ui_pick, ui_pointer_step,
};
use ludion_engine::{Engine, UiSlider, UiValue, UiValueStep};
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
const SMALL: [f32; 2] = [40.0, 24.0];
/// The top-left of the loose minus and plus buttons of [`stepper`].
const MINUS_AT: [f32; 2] = [100.0, 200.0];
const PLUS_AT: [f32; 2] = [200.0, 200.0];
const MINUS: [f32; 2] = [120.0, 212.0];
const PLUS: [f32; 2] = [220.0, 212.0];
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

fn rect(offset: [f32; 2], size: [f32; 2], group: Option<EntityId>) -> UiRect {
    UiRect {
        offset,
        size,
        group,
        ..UiRect::default()
    }
}

fn at(value: f64) -> UiValue {
    UiValue {
        value,
        ..UiValue::default()
    }
}

fn stepping(target: EntityId, steps: i32) -> UiValueStep {
    UiValueStep {
        target,
        steps,
        big: false,
    }
}

/// A control with no drawn part.
fn control(engine: &mut Engine, value: UiValue) -> EntityId {
    let id = spawn(engine, group([100.0, 400.0], WIDE));
    add(engine, id, value);
    id
}

/// A loose button, a 40 × 24 rect with its top-left at `offset`.
fn button(engine: &mut Engine, offset: [f32; 2], target: EntityId, steps: i32) -> EntityId {
    let id = spawn(engine, rect(offset, SMALL, None));
    add(engine, id, stepping(target, steps));
    id
}

struct Stepper {
    engine: Engine,
    target: EntityId,
    plus: EntityId,
    cursor: EntityId,
}

fn stepper(value: UiValue) -> Stepper {
    let mut engine = engine();
    let target = control(&mut engine, value);
    button(&mut engine, MINUS_AT, target, -1);
    let plus = button(&mut engine, PLUS_AT, target, 1);
    let cursor = spawn(&mut engine, UiFocus::default());
    Stepper {
        engine,
        target,
        plus,
        cursor,
    }
}

fn focus_panel(engine: &mut Engine, offset: [f32; 2], size: [f32; 2], order: i32) -> EntityId {
    let id = spawn(engine, group(offset, size));
    add(engine, id, UiLayout::default());
    add(engine, id, UiFocusGroup { order, last: None });
    id
}

/// A focusable control in `panel`.
fn item(engine: &mut Engine, panel: EntityId, value: UiValue) -> EntityId {
    let id = spawn(
        engine,
        UiGroup {
            group: Some(panel),
            ..group([0.0, 0.0], WIDE)
        },
    );
    add(engine, id, value);
    add(engine, id, UiFocusable {});
    id
}

/// A focusable slider in `panel`.
fn slider_item(engine: &mut Engine, panel: EntityId, value: UiValue) -> EntityId {
    let id = item(engine, panel, value);
    add(engine, id, UiSlider::default());
    id
}

/// A focusable button in `panel`.
fn focus_button(engine: &mut Engine, panel: EntityId, target: EntityId, steps: i32) -> EntityId {
    let id = spawn(engine, rect([0.0, 0.0], SMALL, Some(panel)));
    add(engine, id, stepping(target, steps));
    add(engine, id, UiFocusable {});
    id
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
const ACTIVATE: UiFocusNav = UiFocusNav {
    activate: true,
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

fn edit_button(engine: &mut Engine, id: EntityId, f: impl FnOnce(&mut UiValueStep)) {
    f(engine
        .world_mut()
        .get_mut::<UiValueStep>(id)
        .unwrap()
        .unwrap());
}

fn edit_group(engine: &mut Engine, id: EntityId, f: impl FnOnce(&mut UiGroup)) {
    f(engine.world_mut().get_mut::<UiGroup>(id).unwrap().unwrap());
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

/// The first point the pick finds `id` at.
fn point_on(engine: &Engine, id: EntityId) -> [f32; 2] {
    for y in (2..600).step_by(2) {
        for x in (2..900).step_by(2) {
            let position = [x as f32, y as f32];
            if ui_pick(engine.world(), HD, position, now()) == Some(id) {
                return position;
            }
        }
    }
    panic!("{id:?} is nowhere on screen");
}

/// The thumb centre of a 200 × 24 slider whose box starts at `[100, 100]`, on `0..100`.
fn on(value: f64) -> [f32; 2] {
    [(108.0 + 1.84 * value) as f32, 112.0]
}

/// Holds at `position` for `calls` calls and returns what each reported, numbered from 1.
fn held_reports(
    engine: &mut Engine,
    cursor: EntityId,
    position: [f32; 2],
    calls: u32,
) -> Vec<(u32, (EntityId, f64, bool))> {
    (1..=calls)
        .filter_map(|call| {
            let result = step(engine, cursor, hold(position));
            assert!(result.consumed, "call {call}");
            assert_eq!(result.activation, None, "call {call}");
            report(&result).map(|r| (call, r))
        })
        .collect()
}

#[test]
fn a_held_button_repeats_on_the_ticks_the_keys_use_and_commits_once() {
    for focused_cursor in [true, false] {
        let mut s = stepper(at(50.0));
        let (engine, t) = (&mut s.engine, s.target);
        let cursor = if focused_cursor {
            s.cursor
        } else {
            engine.world_mut().spawn()
        };
        let down = step(engine, cursor, press(PLUS));
        assert_eq!(report(&down), Some((t, 51.0, false)));
        assert!(down.consumed);
        assert_eq!(state(engine, cursor).step_button, Some(s.plus));
        assert_eq!(
            held_reports(engine, cursor, PLUS, 39),
            [
                (24, (t, 52.0, false)),
                (30, (t, 53.0, false)),
                (36, (t, 54.0, false))
            ]
        );
        let up = step(engine, cursor, release(PLUS));
        assert_eq!(report(&up), Some((t, 54.0, true)));
        assert_eq!((up.activation, up.consumed), (None, true));
        let after = state(engine, cursor);
        assert_eq!(
            (after.step_button, after.step_ticks, after.edited),
            (None, 0, None)
        );
        assert_eq!(report(&step(engine, cursor, pointer(PLUS))), None);
    }
}

#[test]
fn the_repeat_times_are_the_cursors_own() {
    let mut s = stepper(at(50.0));
    add(
        &mut s.engine,
        s.cursor,
        UiFocus {
            repeat_delay: 0.1,
            repeat_interval: 0.05,
            ..UiFocus::default()
        },
    );
    step(&mut s.engine, s.cursor, press(PLUS));
    let calls: Vec<u32> = held_reports(&mut s.engine, s.cursor, PLUS, 13)
        .into_iter()
        .map(|(call, _)| call)
        .collect();
    assert_eq!(calls, [6, 9, 12]);
}

#[test]
fn a_tap_steps_and_commits_once() {
    let mut s = stepper(at(50.0));
    let tapped = step(&mut s.engine, s.cursor, tap(MINUS));
    assert_eq!(report(&tapped), Some((s.target, 49.0, true)));
    let after = state(&s.engine, s.cursor);
    assert_eq!(
        (after.step_button, after.step_ticks, after.edited),
        (None, 0, None)
    );
    assert_eq!(report(&step(&mut s.engine, s.cursor, pointer(MINUS))), None);
}

#[test]
fn off_the_button_nothing_steps_and_the_repeat_clock_stands_still() {
    let mut s = stepper(at(50.0));
    let (engine, cursor, t) = (&mut s.engine, s.cursor, s.target);
    step(engine, cursor, press(PLUS));
    assert_eq!(held_reports(engine, cursor, PLUS, 10), []);
    assert_eq!(held_reports(engine, cursor, NOWHERE, 100), []);
    assert_eq!(state(engine, cursor).step_ticks, 10);
    // 14 ticks of the delay were left.
    assert_eq!(
        held_reports(engine, cursor, PLUS, 14),
        [(14, (t, 52.0, false))]
    );
    assert_eq!(held_reports(engine, cursor, PLUS, 2), []);
    assert_eq!(held_reports(engine, cursor, NOWHERE, 100), []);
    assert_eq!(
        held_reports(engine, cursor, PLUS, 4),
        [(4, (t, 53.0, false))]
    );
    let up = step(engine, cursor, release(NOWHERE));
    assert_eq!(report(&up), Some((t, 53.0, true)));
    assert_eq!((up.activation, up.consumed), (None, true));
}

#[test]
fn an_overlay_over_the_button_counts_as_away() {
    let mut s = stepper(at(50.0));
    let (engine, cursor, t) = (&mut s.engine, s.cursor, s.target);
    step(engine, cursor, press(PLUS));
    let overlay = spawn(
        engine,
        UiRect {
            order: 10,
            ..rect([190.0, 190.0], [80.0, 40.0], None)
        },
    );
    assert_eq!(held_reports(engine, cursor, PLUS, 60), []);
    assert_eq!(state(engine, cursor).step_ticks, 0);
    engine.world_mut().despawn(overlay).unwrap();
    assert_eq!(
        held_reports(engine, cursor, PLUS, 24),
        [(24, (t, 52.0, false))]
    );
}

#[test]
fn steps_big_and_coarse_decide_the_distance() {
    for (steps, big, coarse, expected) in [
        (-1, false, false, 49.0),
        (5, false, false, 55.0),
        (1, true, false, 60.0),
        (1, false, true, 60.0),
        (1, true, true, 60.0),
        (-2, true, false, 30.0),
    ] {
        let mut s = stepper(at(50.0));
        edit_button(&mut s.engine, s.plus, |b| (b.steps, b.big) = (steps, big));
        let tapped = step(
            &mut s.engine,
            s.cursor,
            UiPointer {
                coarse,
                ..tap(PLUS)
            },
        );
        assert_eq!(
            report(&tapped),
            Some((s.target, expected, true)),
            "{steps} {big} {coarse}"
        );
    }

    // A live 0 does nothing, and the press is still the button's.
    let mut s = stepper(at(50.0));
    edit_button(&mut s.engine, s.plus, |b| b.steps = 0);
    assert_eq!(report(&step(&mut s.engine, s.cursor, press(PLUS))), None);
    assert_eq!(state(&s.engine, s.cursor).step_button, Some(s.plus));
    assert_eq!(held_reports(&mut s.engine, s.cursor, PLUS, 40), []);
    let up = step(&mut s.engine, s.cursor, release(PLUS));
    assert_eq!((report(&up), value(&s.engine, s.target)), (None, 50.0));
}

#[test]
fn coarse_is_read_at_every_step_of_a_hold() {
    let mut s = stepper(at(50.0));
    let (engine, cursor, t) = (&mut s.engine, s.cursor, s.target);
    step(engine, cursor, press(PLUS));
    assert_eq!(held_reports(engine, cursor, PLUS, 23), []);
    let big = step(
        engine,
        cursor,
        UiPointer {
            coarse: true,
            ..hold(PLUS)
        },
    );
    assert_eq!(report(&big), Some((t, 61.0, false)));
    assert_eq!(
        held_reports(engine, cursor, PLUS, 6),
        [(6, (t, 62.0, false))]
    );
}

#[test]
fn an_off_grid_value_steps_to_the_next_legal_one() {
    for (position, expected) in [(PLUS, 20.0), (MINUS, 10.0)] {
        let mut s = stepper(UiValue {
            step: 10.0,
            ..at(12.5)
        });
        let tapped = step(&mut s.engine, s.cursor, tap(position));
        assert_eq!(report(&tapped), Some((s.target, expected, true)));
    }
}

#[test]
fn a_hold_stays_at_an_end_and_goes_on_when_the_range_grows() {
    let mut s = stepper(at(99.0));
    let (engine, cursor, t) = (&mut s.engine, s.cursor, s.target);
    let down = step(engine, cursor, press(PLUS));
    assert_eq!(report(&down), Some((t, 100.0, false)));
    assert_eq!(held_reports(engine, cursor, PLUS, 27), []);
    edit_value(engine, t, |v| v.max = 200.0);
    assert_eq!(
        held_reports(engine, cursor, PLUS, 3),
        [(3, (t, 101.0, false))]
    );
    let up = step(engine, cursor, release(PLUS));
    assert_eq!(report(&up), Some((t, 101.0, true)));

    // A press that changes nothing reports nothing.
    let mut s = stepper(at(100.0));
    assert_eq!(report(&step(&mut s.engine, s.cursor, press(PLUS))), None);
    assert_eq!(held_reports(&mut s.engine, s.cursor, PLUS, 40), []);
    assert_eq!(report(&step(&mut s.engine, s.cursor, release(PLUS))), None);
}

#[test]
fn a_range_lowered_mid_hold_previews_the_clamp_and_commits_once() {
    let mut s = stepper(at(50.0));
    let (engine, cursor, t) = (&mut s.engine, s.cursor, s.target);
    step(engine, cursor, press(PLUS));
    edit_value(engine, t, |v| v.max = 40.0);
    let clamped = step(engine, cursor, hold(PLUS));
    assert_eq!(report(&clamped), Some((t, 40.0, false)));
    let up = step(engine, cursor, release(PLUS));
    assert_eq!(report(&up), Some((t, 40.0, true)));
    assert_eq!(report(&step(engine, cursor, pointer(PLUS))), None);
}

#[derive(Clone, Copy, Debug)]
enum Stuck {
    Disabled,
    Locked,
    Dead,
    NoValue,
    NoGroup,
    OtherKind,
}

const STUCK: [Stuck; 6] = [
    Stuck::Disabled,
    Stuck::Locked,
    Stuck::Dead,
    Stuck::NoValue,
    Stuck::NoGroup,
    Stuck::OtherKind,
];

/// Makes `target` one a button cannot step, and returns what the button should now name.
fn stick(engine: &mut Engine, target: EntityId, stuck: Stuck) -> EntityId {
    match stuck {
        Stuck::Disabled => edit_value(engine, target, |v| v.enabled = false),
        Stuck::Locked => edit_value(engine, target, |v| v.max = v.min),
        Stuck::Dead => engine.world_mut().despawn(target).unwrap(),
        Stuck::NoValue => drop(engine.world_mut().remove::<UiValue>(target).unwrap()),
        Stuck::NoGroup => drop(engine.world_mut().remove::<UiGroup>(target).unwrap()),
        Stuck::OtherKind => {
            let world = engine.world_mut();
            let shown = world.spawn_presentation();
            world.insert(shown, group([100.0, 500.0], WIDE)).unwrap();
            world.insert(shown, at(50.0)).unwrap();
            return shown;
        }
    }
    target
}

#[test]
fn a_button_that_cannot_step_is_captured_consumed_and_never_activated() {
    for stuck in STUCK {
        let mut s = stepper(at(50.0));
        let (engine, cursor) = (&mut s.engine, s.cursor);
        let named = stick(engine, s.target, stuck);
        edit_button(engine, s.plus, |b| b.target = named);
        for pointer in [press(PLUS), hold(PLUS), release(PLUS), tap(PLUS)] {
            let result = step(engine, cursor, pointer);
            assert!(result.consumed, "{stuck:?}");
            assert_eq!((result.activation, result.value), (None, None), "{stuck:?}");
            if pointer.held {
                assert_eq!(state(engine, cursor).step_button, Some(s.plus), "{stuck:?}");
            }
        }

        let mut engine = engine_with_focus_button(stuck);
        let pressed = keys(&mut engine.0, engine.1, ACTIVATE);
        assert_eq!(pressed, UiFocusResult::default(), "{stuck:?}");
    }
}

/// A focusable button on a control that cannot be stepped, and a cursor.
fn engine_with_focus_button(stuck: Stuck) -> (Engine, EntityId) {
    let mut engine = engine();
    let target = control(&mut engine, at(50.0));
    let panel = focus_panel(&mut engine, [500.0, 100.0], [240.0, 100.0], 0);
    let named = stick(&mut engine, target, stuck);
    focus_button(&mut engine, panel, named, 1);
    let cursor = spawn(&mut engine, UiFocus::default());
    (engine, cursor)
}

#[derive(Clone, Copy, Debug)]
enum Loss {
    Hidden,
    Despawned,
    Disabled,
}

#[test]
fn a_target_lost_mid_hold_is_dropped_unreported() {
    for loss in [Loss::Hidden, Loss::Despawned, Loss::Disabled] {
        let mut s = stepper(at(50.0));
        let (engine, cursor, t) = (&mut s.engine, s.cursor, s.target);
        step(engine, cursor, press(PLUS));
        match loss {
            Loss::Hidden => edit_group(engine, t, |g| g.visible = false),
            Loss::Despawned => engine.world_mut().despawn(t).unwrap(),
            Loss::Disabled => edit_value(engine, t, |v| v.enabled = false),
        }
        assert_eq!(held_reports(engine, cursor, PLUS, 40), [], "{loss:?}");
        assert_eq!(state(engine, cursor).edited, None, "{loss:?}");
        let up = step(engine, cursor, release(PLUS));
        assert_eq!((report(&up), up.consumed), (None, true), "{loss:?}");
    }
}

#[test]
fn a_target_editable_again_under_the_same_press_is_stepped_on_as_a_new_edit() {
    let mut s = stepper(at(50.0));
    let (engine, cursor, t) = (&mut s.engine, s.cursor, s.target);
    step(engine, cursor, press(PLUS));
    edit_value(engine, t, |v| v.enabled = false);
    assert_eq!(held_reports(engine, cursor, PLUS, 9), []);
    edit_value(engine, t, |v| v.enabled = true);
    // The clock ran on under the pointer: the delay ends 24 calls after the press.
    assert_eq!(
        held_reports(engine, cursor, PLUS, 15),
        [(15, (t, 52.0, false))]
    );
    let up = step(engine, cursor, release(PLUS));
    assert_eq!(report(&up), Some((t, 52.0, true)));
}

#[derive(Clone, Copy, Debug)]
enum Gone {
    Hidden,
    Despawned,
    NoComponent,
}

#[test]
fn a_button_that_goes_away_stops_stepping_and_the_edit_commits_at_the_release() {
    for gone in [Gone::Hidden, Gone::Despawned, Gone::NoComponent] {
        let mut s = stepper(at(50.0));
        let (engine, cursor, t) = (&mut s.engine, s.cursor, s.target);
        step(engine, cursor, press(PLUS));
        let world = engine.world_mut();
        match gone {
            Gone::Hidden => {
                world.get_mut::<UiRect>(s.plus).unwrap().unwrap().visible = false;
            }
            Gone::Despawned => world.despawn(s.plus).unwrap(),
            Gone::NoComponent => drop(world.remove::<UiValueStep>(s.plus).unwrap()),
        }
        assert_eq!(held_reports(engine, cursor, PLUS, 60), [], "{gone:?}");
        let held = state(engine, cursor);
        assert_eq!(
            (held.edited, held.step_button),
            (Some(t), Some(s.plus)),
            "{gone:?}"
        );
        let up = step(engine, cursor, release(PLUS));
        assert_eq!(report(&up), Some((t, 51.0, true)), "{gone:?}");
        assert_eq!((up.activation, up.consumed), (None, true), "{gone:?}");
        assert_eq!(value(engine, t), 51.0);
    }
}

#[test]
fn a_target_rewritten_mid_hold_commits_the_old_control_and_steps_the_new_one() {
    let mut s = stepper(at(50.0));
    let other = control(&mut s.engine, at(70.0));
    let (engine, cursor, t) = (&mut s.engine, s.cursor, s.target);
    step(engine, cursor, press(PLUS));
    edit_button(engine, s.plus, |b| b.target = other);
    let moved = step(engine, cursor, hold(PLUS));
    assert_eq!(report(&moved), Some((t, 51.0, true)));
    assert_eq!(value(engine, other), 70.0);
    assert_eq!(
        held_reports(engine, cursor, PLUS, 23),
        [(23, (other, 71.0, false))]
    );
    let up = step(engine, cursor, release(PLUS));
    assert_eq!(report(&up), Some((other, 71.0, true)));
}

#[test]
fn a_target_rewritten_onto_an_open_keyboard_edit_takes_it_over() {
    let mut s = stepper(at(50.0));
    let panel = focus_panel(&mut s.engine, [500.0, 100.0], [240.0, 100.0], 0);
    let other = item(&mut s.engine, panel, at(70.0));
    let (engine, cursor, t) = (&mut s.engine, s.cursor, s.target);
    step(engine, cursor, press(PLUS));
    assert_eq!(
        key_report(&keys(engine, cursor, RIGHT)),
        Some((other, 71.0, false))
    );
    edit_button(engine, s.plus, |b| b.target = other);
    let moved = step(engine, cursor, hold(PLUS));
    assert_eq!(report(&moved), Some((t, 51.0, true)));
    assert_eq!(focus_state(engine, cursor).edited, None);
    assert_eq!(keys(engine, cursor, RIGHT), UiFocusResult::default());
    let up = step(engine, cursor, release(PLUS));
    assert_eq!(report(&up), Some((other, 71.0, true)));
    assert_eq!(keys(engine, cursor, IDLE), UiFocusResult::default());
}

#[test]
fn a_label_on_a_button_presses_the_button() {
    let mut engine = engine();
    let target = control(&mut engine, at(50.0));
    let boxed = spawn(&mut engine, group(PLUS_AT, SMALL));
    add(&mut engine, boxed, stepping(target, 1));
    let label = spawn(&mut engine, rect([0.0, 0.0], [20.0, 20.0], Some(boxed)));
    let cursor = spawn(&mut engine, UiFocus::default());
    let position = point_on(&engine, label);
    let down = step(&mut engine, cursor, press(position));
    assert_eq!(down.hovered, Some(label));
    assert_eq!(report(&down), Some((target, 51.0, false)));
    assert_eq!(state(&engine, cursor).step_button, Some(boxed));
}

#[test]
fn a_button_wins_over_the_control_it_sits_in_item_or_slider() {
    for slider in [false, true] {
        let mut engine = engine();
        let panel = focus_panel(&mut engine, [100.0, 100.0], [240.0, 100.0], 0);
        let target = if slider {
            slider_item(&mut engine, panel, at(50.0))
        } else {
            item(&mut engine, panel, at(50.0))
        };
        let plus = spawn(
            &mut engine,
            UiRect {
                order: 5,
                ..rect([150.0, 0.0], SMALL, Some(target))
            },
        );
        add(&mut engine, plus, stepping(target, 1));
        let cursor = spawn(&mut engine, UiFocus::default());
        let position = point_on(&engine, plus);
        let down = step(&mut engine, cursor, press(position));
        assert_eq!(report(&down), Some((target, 51.0, false)), "{slider}");
        assert_eq!(down.item, Some(target));
        let held = state(&engine, cursor);
        assert_eq!(
            (held.step_button, held.grabbed_slider),
            (Some(plus), None),
            "{slider}"
        );
        assert_eq!(focus_state(&engine, cursor).focused, Some(target));
        assert_eq!(focus_state(&engine, cursor).grabbed, Some(target));
        let up = step(&mut engine, cursor, release(position));
        assert_eq!(report(&up), Some((target, 51.0, true)), "{slider}");
        assert_eq!(up.activation, None);
    }
}

#[test]
fn a_draggable_button_steps_and_never_drags() {
    let mut engine = engine();
    let target = control(&mut engine, at(50.0));
    let panel = focus_panel(&mut engine, [100.0, 100.0], [240.0, 100.0], 0);
    let plus = focus_button(&mut engine, panel, target, 1);
    add(
        &mut engine,
        plus,
        UiDraggable {
            payload: "x".to_string(),
            threshold: 8.0,
            ghost: None,
        },
    );
    let cursor = spawn(&mut engine, UiFocus::default());
    let position = point_on(&engine, plus);
    step(&mut engine, cursor, press(position));
    let moved = step(&mut engine, cursor, hold([position[0] + 40.0, position[1]]));
    assert_eq!(moved.drag, None);
    let up = step(&mut engine, cursor, release(position));
    assert_eq!(report(&up), Some((target, 51.0, true)));
    assert_eq!((up.drop, up.activation), (None, None));
}

fn list_of(engine: &mut Engine, panel: EntityId) -> EntityId {
    let list: UiList = serde_json::from_value(serde_json::json!({
        "items": [{ "text": "A" }, { "text": "B" }],
    }))
    .unwrap();
    let id = spawn(
        engine,
        UiList {
            group: Some(panel),
            ..list
        },
    );
    add(engine, id, UiFocusable {});
    id
}

fn selected(engine: &Engine, list: EntityId) -> u32 {
    engine
        .world()
        .get::<UiList>(list)
        .unwrap()
        .unwrap()
        .selected
}

#[test]
fn a_button_on_a_list_takes_the_press_before_its_lines() {
    let mut engine = engine();
    let target = control(&mut engine, at(50.0));
    let panel = focus_panel(&mut engine, [100.0, 100.0], [240.0, 200.0], 0);
    let list = list_of(&mut engine, panel);
    add(&mut engine, list, stepping(target, 1));
    let cursor = spawn(&mut engine, UiFocus::default());
    let top = point_on(&engine, list);
    let second = (0..100)
        .map(|dy| [top[0], top[1] + dy as f32])
        .rfind(|&p| ui_pick(engine.world(), HD, p, now()) == Some(list))
        .unwrap();
    let down = step(&mut engine, cursor, press(second));
    assert_eq!(report(&down), Some((target, 51.0, false)));
    assert_eq!(state(&engine, cursor).line, None);
    let up = step(&mut engine, cursor, release(second));
    assert_eq!(up.activation, None);
    assert_eq!(selected(&engine, list), 0);
}

#[test]
fn a_held_button_keeps_the_wheel_the_lines_and_the_focus() {
    let mut s = stepper(at(50.0));
    let panel = focus_panel(&mut s.engine, [500.0, 100.0], [240.0, 400.0], 0);
    let first = item(&mut s.engine, panel, at(10.0));
    let list = list_of(&mut s.engine, panel);
    let scroller = spawn(
        &mut s.engine,
        UiGroup {
            clip: ludion_engine::components::UiClipShape::Rect,
            ..group([900.0, 100.0], [200.0, 100.0])
        },
    );
    add(&mut s.engine, scroller, UiLayout::default());
    for _ in 0..5 {
        spawn(
            &mut s.engine,
            rect([0.0, 0.0], [100.0, 50.0], Some(scroller)),
        );
    }
    let (engine, cursor) = (&mut s.engine, s.cursor);
    write_focused(engine, cursor, first);
    step(engine, cursor, press(PLUS));
    let over_list = point_on(engine, list);
    for position in [over_list, [950.0, 120.0], PLUS, NOWHERE] {
        let held = step(
            engine,
            cursor,
            UiPointer {
                wheel: [0.0, -3.0],
                ..hold(position)
            },
        );
        assert!(held.consumed && held.wheel_consumed, "{position:?}");
        assert_eq!((held.item, held.activation), (None, None), "{position:?}");
        assert_eq!(state(engine, cursor).line, None, "{position:?}");
    }
    assert_eq!(focus_state(engine, cursor).focused, Some(first));
    assert_eq!(selected(engine, list), 0);
    let scroll = engine.world().get::<UiLayout>(scroller).unwrap().unwrap();
    assert_eq!(scroll.scroll, 0.0);
}

/// A control and a focusable button on it, the button focused.
fn focused_button() -> (Engine, EntityId, EntityId, EntityId) {
    let mut engine = engine();
    let target = control(&mut engine, at(50.0));
    let panel = focus_panel(&mut engine, [500.0, 100.0], [240.0, 100.0], 0);
    let plus = focus_button(&mut engine, panel, target, 1);
    let cursor = spawn(&mut engine, UiFocus::default());
    keys(&mut engine, cursor, IDLE);
    (engine, target, plus, cursor)
}

#[test]
fn activate_makes_one_step_committed_at_once() {
    let (mut engine, target, _, cursor) = focused_button();
    let pressed = keys(&mut engine, cursor, ACTIVATE);
    assert_eq!(key_report(&pressed), Some((target, 51.0, true)));
    assert_eq!(pressed.activation, None);
    for _ in 0..40 {
        assert_eq!(keys(&mut engine, cursor, IDLE), UiFocusResult::default());
    }
    let coarse = keys(
        &mut engine,
        cursor,
        UiFocusNav {
            coarse: true,
            ..ACTIVATE
        },
    );
    assert_eq!(key_report(&coarse), Some((target, 61.0, true)));
    assert_eq!(focus_state(&engine, cursor).edited, None);
}

#[test]
fn activate_behind_another_commit_steps_now_and_commits_on_the_next_call() {
    for direction in [false, true] {
        let mut engine = engine();
        let first = focus_panel(&mut engine, [100.0, 100.0], [240.0, 100.0], 0);
        let a = slider_item(&mut engine, first, at(50.0));
        let target = control(&mut engine, at(50.0));
        let second = focus_panel(&mut engine, [500.0, 100.0], [240.0, 100.0], 1);
        focus_button(&mut engine, second, target, 1);
        let cursor = spawn(&mut engine, UiFocus::default());
        keys(&mut engine, cursor, RIGHT);
        let both = keys(
            &mut engine,
            cursor,
            UiFocusNav {
                right: direction,
                next_group: true,
                ..ACTIVATE
            },
        );
        assert_eq!(key_report(&both), Some((a, 51.0, true)), "{direction}");
        assert_eq!(value(&engine, target), 51.0, "{direction}");
        let next = keys(
            &mut engine,
            cursor,
            UiFocusNav {
                right: direction,
                ..IDLE
            },
        );
        assert_eq!(key_report(&next), Some((target, 51.0, true)), "{direction}");
        let after = keys(
            &mut engine,
            cursor,
            UiFocusNav {
                right: direction,
                ..IDLE
            },
        );
        assert_eq!(key_report(&after), None, "{direction}");
    }
}

#[test]
fn an_edit_left_behind_a_commit_ends_with_focus_already_on_its_control() {
    let mut engine = engine();
    let first = focus_panel(&mut engine, [100.0, 100.0], [240.0, 100.0], 0);
    let a = slider_item(&mut engine, first, at(50.0));
    let target = item(&mut engine, first, at(50.0));
    let second = focus_panel(&mut engine, [500.0, 100.0], [240.0, 100.0], 1);
    focus_button(&mut engine, second, target, 1);
    let cursor = spawn(&mut engine, UiFocus::default());
    keys(&mut engine, cursor, RIGHT);
    let pressed = keys(
        &mut engine,
        cursor,
        UiFocusNav {
            next_group: true,
            ..ACTIVATE
        },
    );
    assert_eq!(key_report(&pressed), Some((a, 51.0, true)));
    write_focused(&mut engine, cursor, target);
    let next = keys(&mut engine, cursor, IDLE);
    assert_eq!(key_report(&next), Some((target, 51.0, true)));
    assert_eq!(focus_state(&engine, cursor).edited, None);
    assert_eq!(keys(&mut engine, cursor, IDLE), UiFocusResult::default());
}

#[test]
fn activate_is_spent_while_another_controls_edit_is_open() {
    let mut engine = engine();
    let target = control(&mut engine, at(50.0));
    let panel = focus_panel(&mut engine, [500.0, 100.0], [240.0, 100.0], 0);
    let both = item(&mut engine, panel, at(50.0));
    add(&mut engine, both, stepping(target, 1));
    let cursor = spawn(&mut engine, UiFocus::default());
    assert_eq!(
        key_report(&keys(&mut engine, cursor, RIGHT)),
        Some((both, 51.0, false))
    );
    let pressed = keys(
        &mut engine,
        cursor,
        UiFocusNav {
            right: true,
            ..ACTIVATE
        },
    );
    assert_eq!(pressed, UiFocusResult::default());
    assert_eq!(value(&engine, target), 50.0);
    assert_eq!(
        key_report(&keys(&mut engine, cursor, IDLE)),
        Some((both, 51.0, true))
    );
    assert_eq!(keys(&mut engine, cursor, IDLE), UiFocusResult::default());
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

/// A focusable control `a`, a loose plus on it and a cursor.
fn item_and_plus() -> (Engine, EntityId, EntityId) {
    let mut engine = engine();
    let panel = focus_panel(&mut engine, [100.0, 100.0], [240.0, 100.0], 0);
    let a = slider_item(&mut engine, panel, at(50.0));
    button(&mut engine, PLUS_AT, a, 1);
    let cursor = spawn(&mut engine, UiFocus::default());
    (engine, a, cursor)
}

#[test]
fn a_press_takes_over_an_open_keyboard_edit_of_the_target_and_spends_the_hold() {
    for order in ORDERS {
        let (mut engine, a, cursor) = item_and_plus();
        keys(&mut engine, cursor, RIGHT);
        let down = both(&mut engine, cursor, order, RIGHT, press(PLUS));
        assert_eq!(down, (None, Some((a, 52.0, false))), "{order:?}");
        assert_eq!(focus_state(&engine, cursor).edited, None, "{order:?}");
        for _ in 0..10 {
            let held = both(&mut engine, cursor, order, RIGHT, hold(PLUS));
            assert_eq!(held, (None, None), "{order:?}");
        }
        let up = both(&mut engine, cursor, order, RIGHT, release(PLUS));
        assert_eq!(up, (None, Some((a, 52.0, true))), "{order:?}");
        for _ in 0..40 {
            assert_eq!(keys(&mut engine, cursor, RIGHT), UiFocusResult::default());
        }
        assert_eq!(value(&engine, a), 52.0);
    }
}

#[test]
fn during_a_hold_neither_a_direction_nor_activate_steps_the_target() {
    let (mut engine, a, cursor) = item_and_plus();
    let panel = focus_panel(&mut engine, [500.0, 100.0], [240.0, 100.0], 1);
    let other = focus_button(&mut engine, panel, a, 1);
    step(&mut engine, cursor, press(PLUS));
    keys(&mut engine, cursor, IDLE);
    step(&mut engine, cursor, hold(PLUS));
    assert_eq!(key_report(&keys(&mut engine, cursor, RIGHT)), None);
    write_focused(&mut engine, cursor, other);
    step(&mut engine, cursor, hold(PLUS));
    assert_eq!(
        keys(&mut engine, cursor, ACTIVATE),
        UiFocusResult::default()
    );
    assert_eq!(value(&engine, a), 51.0);
    let up = step(&mut engine, cursor, release(PLUS));
    assert_eq!(report(&up), Some((a, 51.0, true)));
}

#[test]
fn a_press_and_activate_in_one_tick_never_report_one_value_twice() {
    for order in ORDERS {
        let (mut engine, target, _, cursor) = focused_button();
        button(&mut engine, PLUS_AT, target, 1);
        let tick = both(&mut engine, cursor, order, ACTIVATE, press(PLUS));
        let up = step(&mut engine, cursor, release(PLUS));
        match order {
            Order::KeysFirst => {
                assert_eq!(
                    tick,
                    (Some((target, 51.0, true)), Some((target, 52.0, false)))
                );
                assert_eq!(report(&up), Some((target, 52.0, true)));
            }
            Order::PointerFirst => {
                assert_eq!(tick, (None, Some((target, 51.0, false))));
                assert_eq!(report(&up), Some((target, 51.0, true)));
            }
        }
    }
}

#[test]
fn a_drag_after_an_abandoned_hold_commits_it_and_moves_at_once() {
    let (mut engine, a, cursor) = item_and_plus();
    step(&mut engine, cursor, press(PLUS));
    step(&mut engine, cursor, hold(PLUS));
    let pressed = step(&mut engine, cursor, press(on(80.0)));
    assert_eq!(report(&pressed), Some((a, 51.0, true)));
    assert_eq!(value(&engine, a), 80.0);
    let next = step(&mut engine, cursor, hold(on(80.0)));
    assert_eq!(report(&next), Some((a, 80.0, false)));
    let up = step(&mut engine, cursor, release(on(80.0)));
    assert_eq!(report(&up), Some((a, 80.0, true)));
}

#[test]
fn a_hold_after_an_abandoned_drag_commits_it_and_steps_at_once() {
    let (mut engine, a, cursor) = item_and_plus();
    step(&mut engine, cursor, press(on(50.0)));
    step(&mut engine, cursor, hold(on(60.0)));
    let pressed = step(&mut engine, cursor, press(PLUS));
    assert_eq!(report(&pressed), Some((a, 60.0, true)));
    assert_eq!(value(&engine, a), 61.0);
    let next = step(&mut engine, cursor, hold(PLUS));
    assert_eq!(report(&next), Some((a, 61.0, false)));
    let up = step(&mut engine, cursor, release(PLUS));
    assert_eq!(report(&up), Some((a, 61.0, true)));
}

#[test]
fn the_keys_work_from_the_second_call_after_the_pointer_step_stops_mid_hold() {
    let (mut engine, a, cursor) = item_and_plus();
    step(&mut engine, cursor, press(PLUS));
    assert_eq!(keys(&mut engine, cursor, IDLE), UiFocusResult::default());
    assert_eq!(focus_state(&engine, cursor).grabbed, None);
    assert_eq!(
        key_report(&keys(&mut engine, cursor, RIGHT)),
        Some((a, 52.0, false))
    );
    assert_eq!(
        key_report(&keys(&mut engine, cursor, IDLE)),
        Some((a, 52.0, true))
    );
    let resumed = step(&mut engine, cursor, pointer(NOWHERE));
    assert_eq!(report(&resumed), Some((a, 52.0, true)));
    assert_eq!(report(&step(&mut engine, cursor, pointer(NOWHERE))), None);
}

/// An edit of the slider `a` abandoned at 60, then a tap on the loose plus of `b`: `a`'s commit
/// takes the call, so `b`'s edit is left open. `btn` is a focusable plus of `b`, `d` a third
/// control.
struct Deferred {
    engine: Engine,
    a: EntityId,
    b: EntityId,
    d: EntityId,
    btn: EntityId,
    cursor: EntityId,
}

fn deferred() -> Deferred {
    let mut engine = engine();
    let first = focus_panel(&mut engine, [100.0, 100.0], [240.0, 100.0], 0);
    let a = slider_item(&mut engine, first, at(50.0));
    let second = focus_panel(&mut engine, [500.0, 100.0], [240.0, 100.0], 1);
    let b = item(&mut engine, second, at(50.0));
    let third = focus_panel(&mut engine, [500.0, 300.0], [240.0, 100.0], 2);
    let d = item(&mut engine, third, at(20.0));
    let fourth = focus_panel(&mut engine, [800.0, 100.0], [240.0, 100.0], 3);
    let btn = focus_button(&mut engine, fourth, b, 1);
    button(&mut engine, PLUS_AT, b, 1);
    let cursor = spawn(&mut engine, UiFocus::default());
    step(&mut engine, cursor, press(on(50.0)));
    step(&mut engine, cursor, hold(on(60.0)));
    let tapped = step(&mut engine, cursor, tap(PLUS));
    assert_eq!(report(&tapped), Some((a, 60.0, true)));
    assert_eq!(value(&engine, b), 51.0);
    assert_eq!(state(&engine, cursor).edited, Some(b));
    Deferred {
        engine,
        a,
        b,
        d,
        btn,
        cursor,
    }
}

#[test]
fn a_key_that_steps_a_deferred_edit_leaves_one_commit() {
    let mut s = deferred();
    let (engine, cursor, b) = (&mut s.engine, s.cursor, s.b);
    write_focused(engine, cursor, b);
    assert_eq!(
        key_report(&keys(engine, cursor, RIGHT)),
        Some((b, 52.0, false))
    );
    let next = step(engine, cursor, pointer(NOWHERE));
    assert_eq!(report(&next), Some((b, 52.0, true)));
    assert_eq!(keys(engine, cursor, IDLE), UiFocusResult::default());
    assert_ne!(s.a, b);
}

#[test]
fn activate_takes_over_the_pointers_open_edit_of_its_target() {
    for order in ORDERS {
        let mut s = deferred();
        let (engine, cursor, b) = (&mut s.engine, s.cursor, s.b);
        write_focused(engine, cursor, s.btn);
        match order {
            Order::KeysFirst => {
                let pressed = keys(engine, cursor, ACTIVATE);
                assert_eq!(key_report(&pressed), Some((b, 52.0, true)));
                assert_eq!(state(engine, cursor).edited, None);
                assert_eq!(report(&step(engine, cursor, pointer(NOWHERE))), None);
            }
            Order::PointerFirst => {
                let next = step(engine, cursor, pointer(NOWHERE));
                assert_eq!(report(&next), Some((b, 51.0, true)));
                let pressed = keys(engine, cursor, ACTIVATE);
                assert_eq!(key_report(&pressed), Some((b, 52.0, true)));
            }
        }
        assert_eq!(keys(engine, cursor, IDLE), UiFocusResult::default());
    }

    // The slot taken: the keys' own commit comes first, and the pointer's edit moves to the keys.
    let mut s = deferred();
    let (engine, cursor, b) = (&mut s.engine, s.cursor, s.b);
    write_focused(engine, cursor, s.d);
    assert_eq!(
        key_report(&keys(engine, cursor, RIGHT)),
        Some((s.d, 21.0, false))
    );
    write_focused(engine, cursor, s.btn);
    let pressed = keys(engine, cursor, ACTIVATE);
    assert_eq!(key_report(&pressed), Some((s.d, 21.0, true)));
    let pointed = state(engine, cursor);
    assert_eq!((pointed.edited, pointed.edited_value), (None, None));
    let kept = focus_state(engine, cursor);
    assert_eq!((kept.edited, kept.edited_value), (Some(b), Some(50.0)));
    assert_eq!(report(&step(engine, cursor, pointer(NOWHERE))), None);
    assert_eq!(
        key_report(&keys(engine, cursor, IDLE)),
        Some((b, 52.0, true))
    );
    assert_eq!(keys(engine, cursor, IDLE), UiFocusResult::default());
}

#[test]
fn an_activate_that_moves_nothing_leaves_the_pointers_edit_alone() {
    let mut s = deferred();
    let (engine, cursor, b) = (&mut s.engine, s.cursor, s.b);
    edit_button(engine, s.btn, |button| button.steps = 0);
    write_focused(engine, cursor, s.btn);
    assert_eq!(keys(engine, cursor, ACTIVATE), UiFocusResult::default());
    assert_eq!(state(engine, cursor).edited, Some(b));
    let next = step(engine, cursor, pointer(NOWHERE));
    assert_eq!(report(&next), Some((b, 51.0, true)));
}

const SEEDS: u64 = 300;

/// What the random test drives: a slider and a stepper, `ids`, and their buttons.
struct Arena {
    engine: Engine,
    ids: [EntityId; 2],
    buttons: Vec<EntityId>,
    /// Where to point: each button, the slider and nothing.
    spots: Vec<[f32; 2]>,
    cursor: EntityId,
}

fn arena(spots: &mut Vec<[f32; 2]>) -> Arena {
    let mut engine = engine();
    let panel = focus_panel(&mut engine, [100.0, 100.0], [240.0, 100.0], 0);
    let a = slider_item(&mut engine, panel, at(50.0));
    let b = item(
        &mut engine,
        panel,
        UiValue {
            step: 5.0,
            ..at(50.0)
        },
    );
    let side = focus_panel(&mut engine, [500.0, 100.0], [240.0, 100.0], 1);
    let minus = focus_button(&mut engine, side, b, -1);
    let plus = focus_button(&mut engine, side, b, 1);
    let big = button(&mut engine, PLUS_AT, a, 1);
    edit_button(&mut engine, big, |button| button.big = true);
    let cursor = spawn(&mut engine, UiFocus::default());
    let buttons = vec![minus, plus, big];
    if spots.is_empty() {
        spots.extend(buttons.iter().map(|&id| point_on(&engine, id)));
        spots.extend([on(20.0), on(80.0), NOWHERE]);
    }
    Arena {
        engine,
        ids: [a, b],
        buttons,
        spots: spots.clone(),
        cursor,
    }
}

/// One random tick: the pointer, the keys and, now and then, a range or an `enabled` change.
fn random_tick(
    rng: &mut DeterministicRng,
    arena: &mut Arena,
    down: &mut bool,
    spot: &mut [f32; 2],
) -> (UiPointer, UiFocusNav) {
    if rng.gen_range_u32(0..10) == 0 {
        let id = arena.ids[rng.gen_range_usize(0..2)];
        let max = f64::from(rng.gen_range_u32(0..11) * 10);
        edit_value(&mut arena.engine, id, |v| v.max = max);
    }
    if rng.gen_range_u32(0..16) == 0 {
        let id = arena.ids[rng.gen_range_usize(0..2)];
        edit_value(&mut arena.engine, id, |v| v.enabled = !v.enabled);
    }
    // Long holds: a press lasts some 20 ticks, over one spot most of the time.
    let pressed = !*down && rng.gen_range_u32(0..4) == 0;
    let released = (pressed && rng.gen_range_u32(0..4) == 0)
        || (!pressed && *down && rng.gen_range_u32(0..20) == 0);
    if pressed || rng.gen_range_u32(0..8) == 0 {
        *spot = arena.spots[rng.gen_range_usize(0..arena.spots.len())];
    }
    *down = !released && (pressed || *down);
    let pointer = UiPointer {
        pressed,
        released,
        held: *down,
        coarse: rng.gen_range_u32(0..8) == 0,
        ..pointer(*spot)
    };
    let direction = rng.gen_range_u32(0..6);
    let nav = UiFocusNav {
        right: direction == 1,
        left: direction == 2,
        down: direction == 3,
        up: direction == 4,
        next_group: rng.gen_range_u32(0..10) == 0,
        activate: rng.gen_range_u32(0..6) == 0,
        coarse: rng.gen_range_u32(0..8) == 0,
        ..IDLE
    };
    (pointer, nav)
}

#[test]
fn random_buttons_and_keys_commit_each_value_once_and_leave_no_edit_open() {
    let mut spots = Vec::new();
    for seed in 0..SEEDS {
        let mut rng = DeterministicRng::new(seed);
        let mut arena = arena(&mut spots);
        let order = ORDERS[seed as usize % 2];
        let (mut down, mut spot) = (false, NOWHERE);
        // Per control: the value last committed, until the value leaves it.
        let mut committed = [None::<f64>; 2];
        for tick in 0..90 {
            // The last ticks release everything: two calls of each step, and no edit stays open.
            let (pointer, nav) = match tick {
                88.. => (
                    UiPointer {
                        released: tick == 88 && down,
                        ..pointer(NOWHERE)
                    },
                    IDLE,
                ),
                _ => random_tick(&mut rng, &mut arena, &mut down, &mut spot),
            };
            let context = format!("seed {seed} tick {tick}");
            for call in 0..2 {
                let (engine, cursor) = (&mut arena.engine, arena.cursor);
                let first = (call == 0) == matches!(order, Order::KeysFirst);
                let (result, begins) = if first {
                    let keyed = keys(engine, cursor, nav);
                    if let Some(activation) = keyed.activation {
                        assert!(!arena.buttons.contains(&activation.item), "{context}");
                    }
                    (key_report(&keyed), nav.activate)
                } else {
                    let pointed = step(engine, cursor, pointer);
                    assert_eq!(pointed.activation, None, "{context}");
                    (report(&pointed), pointer.pressed)
                };
                // A press or `activate` begins a new edit, which may commit the value the last did.
                if begins {
                    committed = [None; 2];
                }
                if let Some((id, value, true)) = result {
                    let i = arena.ids.iter().position(|&c| c == id).unwrap();
                    assert_ne!(committed[i], Some(value), "{context}: control {i} again");
                    committed[i] = (!begins).then_some(value);
                }
                for (i, &id) in arena.ids.iter().enumerate() {
                    let control = arena.engine.world().get::<UiValue>(id).unwrap().unwrap();
                    assert!(
                        (control.min..=control.max).contains(&control.value),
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
        let pointed = state(&arena.engine, arena.cursor);
        let focused = focus_state(&arena.engine, arena.cursor);
        assert_eq!(
            (pointed.edited, pointed.step_button, pointed.step_ticks),
            (None, None, 0),
            "seed {seed}"
        );
        assert_eq!(
            (focused.edited, focused.grabbed),
            (None, None),
            "seed {seed}"
        );
    }
}

#[test]
fn each_cursor_presses_only_a_button_of_its_own_kind() {
    let mut s = stepper(at(50.0));
    let world = s.engine.world_mut();
    let shown = world.spawn_presentation();
    world.insert(shown, group([100.0, 500.0], WIDE)).unwrap();
    world.insert(shown, at(50.0)).unwrap();
    let plus = world.spawn_presentation();
    world
        .insert(plus, rect([300.0, 200.0], SMALL, None))
        .unwrap();
    world.insert(plus, stepping(shown, 1)).unwrap();
    let presentation = world.spawn_presentation();
    world.insert(presentation, UiFocus::default()).unwrap();
    let at_plus = [320.0, 212.0];

    let tapped = step(&mut s.engine, presentation, tap(at_plus));
    assert_eq!(report(&tapped), Some((shown, 51.0, true)));
    // A sim cursor never sees the presentation button, nor a presentation one the sim button.
    assert_eq!(report(&step(&mut s.engine, s.cursor, tap(at_plus))), None);
    assert_eq!(report(&step(&mut s.engine, presentation, tap(PLUS))), None);
    assert_eq!(value(&s.engine, shown), 51.0);
    assert_eq!(value(&s.engine, s.target), 50.0);
}

struct Cursor(EntityId);

/// A press on the plus from frame 2 to frame 60, away from it on frames 10 to 19 and 40 to 45.
fn hold_driver(world: &mut World, ctx: &SystemCtx) {
    let cursor = world.resource::<Cursor>().unwrap().0;
    let frame = ctx.frame.0;
    let at = if matches!(frame, 10..20 | 40..46) {
        NOWHERE
    } else {
        PLUS
    };
    let pointer = match frame {
        2 => press(at),
        3..60 => hold(at),
        60 => release(at),
        _ => pointer(at),
    };
    ui_pointer_step(world, cursor, pointer, now());
}

fn scripted_bare() -> Engine {
    let mut engine = Engine::builder()
        .system("hold_driver", hold_driver)
        .build()
        .expect("boots");
    engine.load_inline_scene(SCENE).expect("the scene loads");
    engine
}

fn scripted() -> Engine {
    let mut engine = scripted_bare();
    let target = control(&mut engine, at(50.0));
    button(&mut engine, PLUS_AT, target, 1);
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
fn a_hold_replays_on_any_thread_count() {
    let whole = par::with_threads(1, || trace(&mut scripted(), 70));
    assert_eq!(whole, par::with_threads(1, || trace(&mut scripted(), 70)));
    assert_eq!(whole, par::with_threads(8, || trace(&mut scripted(), 70)));
    assert!(whole.windows(2).any(|w| w[0] != w[1]), "the hold steps");
}

#[test]
fn a_restore_mid_hold_on_the_button_or_away_from_it_continues() {
    let whole = trace(&mut scripted(), 70);
    for split in [15, 30] {
        let mut first = scripted();
        assert_eq!(trace(&mut first, split), whole[..split]);
        let cursor = first.world().resource::<Cursor>().unwrap().0;
        let mid = state(&first, cursor);
        assert!(mid.step_button.is_some(), "mid-hold: {mid:?}");
        let snapshot = match first.execute(Command::EngineSnapshot).unwrap().body {
            ResponseBody::Snapshot { snapshot } => snapshot,
            other => panic!("expected a snapshot, got {other:?}"),
        };
        let mut restored = scripted_bare();
        restored
            .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
            .expect("restores");
        restored.world_mut().insert_resource(Cursor(cursor));
        assert_eq!(
            trace(&mut restored, whole.len() - split),
            whole[split..],
            "split at {split}"
        );
    }
}

#[test]
fn a_hold_paused_off_the_button_leaves_the_hash_still() {
    let mut s = stepper(at(50.0));
    step(&mut s.engine, s.cursor, press(PLUS));
    step(&mut s.engine, s.cursor, hold(NOWHERE));
    let still = s.engine.world_hash().unwrap();
    assert_eq!(held_reports(&mut s.engine, s.cursor, NOWHERE, 60), []);
    assert_eq!(s.engine.world_hash().unwrap(), still);
}

#[test]
fn a_session_without_a_button_writes_neither_new_field() {
    let (mut engine, _, cursor) = item_and_plus();
    for pointer in [press(on(50.0)), hold(on(60.0)), release(on(60.0))] {
        step(&mut engine, cursor, pointer);
        let written = serde_json::to_value(state(&engine, cursor)).unwrap();
        for field in ["step_button", "step_ticks"] {
            assert!(written.get(field).is_none(), "{written}");
        }
    }
}

fn diagnostics(entities: &str) -> Vec<Diagnostic> {
    let text = format!("format: 1\nentities:\n{entities}");
    match ludion_scene::check(&text, &ludion_engine::builtin_registry()) {
        Ok(scene) => ludion_engine::scene_engine_diagnostics(Path::new("."), &scene),
        Err(diagnostics) => diagnostics,
    }
}

fn found(diagnostics: &[Diagnostic]) -> Vec<(&str, &str)> {
    diagnostics
        .iter()
        .map(|d| (d.code.as_str(), d.path.as_deref().unwrap_or_default()))
        .collect()
}

#[test]
fn the_scene_check_reports_a_button_with_no_control_or_no_element() {
    let control = "  - components:\n      UiGroup: {}\n      UiValue: {}\n";
    let button = |element: &str, target: usize| {
        format!(
            "  - components:\n{element}      UiValueStep:\n        target:\n          \
             index: {target}\n          generation: 0\n"
        )
    };
    let bare = "  - name: bare\n    components:\n      UiGroup: {}\n";
    let rect = "      UiRect: {}\n";

    let out = diagnostics(&[control, bare, &button(rect, 1)].concat());
    assert_eq!(
        found(&out),
        [("L1617", "/entities/2/components/UiValueStep/target")]
    );
    assert!(out[0].message.contains("entity 1 (`bare`)"), "{out:?}");

    let out = diagnostics(&[control, &button("", 0)].concat());
    assert_eq!(
        found(&out),
        [("L1617", "/entities/1/components/UiValueStep")]
    );

    let clean = format!(
        "{control}{}{}",
        button(rect, 0),
        button("      UiGroup: {}\n", 0)
    );
    let out = diagnostics(&clean);
    assert!(out.is_empty(), "{:?}", found(&out));
}
