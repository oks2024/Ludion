//! `UiValue` under `ui_focus_step`: a direction along the control's axis steps it with the focus
//! repeat, the edit is reported live and committed once, a hold changes only the control it was
//! pressed on, both UI steps hold values in range, and the edit survives hashing and restore.

use ludion_core::ids::EntityId;
use ludion_core::time::{SimTime, TickRate};
use ludion_ecs::{SystemCtx, World};
use ludion_engine::components::{
    Anchor, UiFocus, UiFocusDir, UiFocusGroup, UiFocusState, UiFocusable, UiGroup, UiLayout,
    UiLayoutDirection,
};
use ludion_engine::ui::{
    UiActivation, UiFocusNav, UiFocusResult, UiPointer, UiValueChange, ui_focus_step, ui_hit,
    ui_pointer_step,
};
use ludion_engine::{Engine, UiSlider, UiSliderDirection, UiValue};
use ludion_protocol::command::EngineRestoreParams;
use ludion_protocol::{Command, ResponseBody};
use ludion_sim::{GamepadAxis, GamepadButton, InputEvent, InputState, Key};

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
const ROW: UiLayoutDirection = UiLayoutDirection::Row;
const COLUMN: UiLayoutDirection = UiLayoutDirection::Column;
/// A canvas point with no UI element under it.
const NOWHERE: [f32; 2] = [1800.0, 900.0];

struct Rig {
    engine: Engine,
    cursor: EntityId,
    input: InputState,
}

fn now() -> SimTime {
    SimTime::from_ticks(0, TickRate::DEFAULT)
}

fn bare_engine() -> Engine {
    let mut engine = Engine::builder().build().expect("boots");
    engine.load_inline_scene(SCENE).expect("the scene loads");
    engine
}

fn rig() -> Rig {
    let mut engine = bare_engine();
    let cursor = engine.world_mut().spawn();
    engine
        .world_mut()
        .insert(cursor, UiFocus::default())
        .unwrap();
    Rig {
        engine,
        cursor,
        input: InputState::default(),
    }
}

fn add<C: ludion_ecs::Component>(world: &mut World, id: EntityId, component: C) {
    world.insert(id, component).unwrap();
}

/// A focus panel at `y`, under `parent` when given.
fn panel(
    world: &mut World,
    direction: UiLayoutDirection,
    order: i32,
    y: f32,
    parent: Option<EntityId>,
) -> EntityId {
    let id = world.spawn();
    let group = UiGroup {
        anchor: Anchor::TopLeft,
        offset: [0.0, y],
        size: [600.0, 150.0],
        group: parent,
        ..UiGroup::default()
    };
    add(world, id, group);
    let layout = UiLayout {
        direction,
        ..UiLayout::default()
    };
    add(world, id, layout);
    add(world, id, UiFocusGroup { order, last: None });
    id
}

/// A focusable group in `panel` with no value.
fn button(world: &mut World, panel: EntityId) -> EntityId {
    let id = world.spawn();
    let group = UiGroup {
        size: [100.0, 24.0],
        group: Some(panel),
        ..UiGroup::default()
    };
    add(world, id, group);
    add(world, id, UiFocusable {});
    id
}

/// A focusable horizontal slider in `panel` over `value`.
fn control(world: &mut World, panel: EntityId, value: UiValue) -> EntityId {
    let id = button(world, panel);
    add(world, id, value);
    add(world, id, UiSlider::default());
    id
}

fn at(value: f64) -> UiValue {
    UiValue {
        value,
        ..UiValue::default()
    }
}

/// One row panel holding a control per entry, the first one focused.
fn row_of(values: &[UiValue]) -> (Rig, Vec<EntityId>) {
    let mut rig = rig();
    let world = rig.engine.world_mut();
    let row = panel(world, ROW, 0, 0.0, None);
    let ids: Vec<EntityId> = values
        .iter()
        .map(|value| control(world, row, value.clone()))
        .collect();
    rig.focus(ids[0]);
    (rig, ids)
}

impl Rig {
    fn tick(&mut self, events: &[InputEvent]) -> UiFocusResult {
        self.input.begin_tick();
        for &event in events {
            self.input.apply(event);
        }
        let nav = UiFocusNav::from_input(&self.input);
        ui_focus_step(self.engine.world_mut(), self.cursor, nav, TickRate::DEFAULT)
    }

    fn idle(&mut self) -> UiFocusResult {
        self.tick(&[])
    }

    /// `ticks` calls with the input unchanged, asserting each reports nothing.
    #[track_caller]
    fn silent(&mut self, ticks: u32) {
        for tick in 0..ticks {
            assert_eq!(self.idle(), UiFocusResult::default(), "tick {tick}");
        }
    }

    fn point(&mut self, position: [f32; 2]) {
        let pointer = UiPointer {
            position,
            viewport: HD,
            ..UiPointer::default()
        };
        ui_pointer_step(self.engine.world_mut(), self.cursor, pointer, now());
    }

    /// A canvas point over the slider `id`.
    fn point_on(&self, id: EntityId) -> [f32; 2] {
        for y in (2..600).step_by(4) {
            for x in (2..800).step_by(4) {
                let at = [x as f32, y as f32];
                if ui_hit(self.engine.world(), id, HD, at, now()) {
                    return at;
                }
            }
        }
        panic!("{id:?} is nowhere on screen");
    }

    fn focus(&mut self, item: EntityId) {
        let state = UiFocusState {
            focused: Some(item),
            ..UiFocusState::default()
        };
        add(self.engine.world_mut(), self.cursor, state);
    }

    fn state(&self) -> UiFocusState {
        self.engine
            .world()
            .get::<UiFocusState>(self.cursor)
            .unwrap()
            .copied()
            .unwrap_or_default()
    }

    /// Writes `focused` alone, as a game opening a submenu does.
    fn write_focused(&mut self, item: EntityId) {
        let state = self.engine.world_mut().get_mut::<UiFocusState>(self.cursor);
        state.unwrap().unwrap().focused = Some(item);
    }

    fn focused(&self) -> Option<EntityId> {
        self.state().focused
    }

    fn value(&self, id: EntityId) -> f64 {
        self.engine
            .world()
            .get::<UiValue>(id)
            .unwrap()
            .unwrap()
            .value
    }

    fn edit_value(&mut self, id: EntityId, edit: impl FnOnce(&mut UiValue)) {
        edit(
            self.engine
                .world_mut()
                .get_mut::<UiValue>(id)
                .unwrap()
                .unwrap(),
        );
    }

    fn group(&mut self, id: EntityId) -> &mut UiGroup {
        self.engine
            .world_mut()
            .get_mut::<UiGroup>(id)
            .unwrap()
            .unwrap()
    }
}

fn down(key: Key) -> InputEvent {
    InputEvent::KeyDown { key }
}

fn up(key: Key) -> InputEvent {
    InputEvent::KeyUp { key }
}

fn pad(button: GamepadButton) -> InputEvent {
    InputEvent::GamepadButtonDown { button }
}

fn unpad(button: GamepadButton) -> InputEvent {
    InputEvent::GamepadButtonUp { button }
}

fn stick(axis: GamepadAxis, value: f32) -> InputEvent {
    InputEvent::GamepadAxis { axis, value }
}

fn preview(item: EntityId, value: f64) -> Option<UiValueChange> {
    Some(UiValueChange {
        item,
        value,
        committed: false,
    })
}

fn commit(item: EntityId, value: f64) -> Option<UiValueChange> {
    Some(UiValueChange {
        item,
        value,
        committed: true,
    })
}

#[test]
fn a_direction_along_the_axis_steps_with_the_focus_repeat() {
    use GamepadAxis::{LeftStickX, LeftStickY};
    let horizontal = Some(UiSliderDirection::Horizontal);
    let vertical = Some(UiSliderDirection::Vertical);
    let cases = [
        // No `UiSlider`: the axis is horizontal.
        (None, down(Key::Right), up(Key::Right), 1.0),
        (None, down(Key::Left), up(Key::Left), -1.0),
        (horizontal, down(Key::Right), up(Key::Right), 1.0),
        (
            horizontal,
            pad(GamepadButton::DpadLeft),
            unpad(GamepadButton::DpadLeft),
            -1.0,
        ),
        (
            horizontal,
            stick(LeftStickX, 1.0),
            stick(LeftStickX, 0.0),
            1.0,
        ),
        (vertical, down(Key::Up), up(Key::Up), 1.0),
        (vertical, down(Key::Down), up(Key::Down), -1.0),
        (
            vertical,
            pad(GamepadButton::DpadUp),
            unpad(GamepadButton::DpadUp),
            1.0,
        ),
        (
            vertical,
            stick(LeftStickY, -1.0),
            stick(LeftStickY, 0.0),
            -1.0,
        ),
    ];
    for (axis, press, release, sign) in cases {
        let (mut rig, ids) = row_of(&[at(50.0)]);
        let id = ids[0];
        match axis {
            Some(direction) => {
                let slider = UiSlider {
                    direction,
                    ..UiSlider::default()
                };
                add(rig.engine.world_mut(), id, slider);
            }
            None => {
                rig.engine.world_mut().remove::<UiSlider>(id).unwrap();
            }
        }
        let mut reports = Vec::new();
        for tick in 0..31 {
            let events: &[InputEvent] = if tick == 0 { &[press] } else { &[] };
            if let Some(change) = rig.tick(events).value {
                reports.push((tick, Some(change)));
            }
        }
        let step = |n: f64| preview(id, 50.0 + sign * n);
        assert_eq!(
            reports,
            [(0, step(1.0)), (24, step(2.0)), (30, step(3.0))],
            "{press:?} on {axis:?}"
        );
        assert_eq!(rig.tick(&[release]).value, commit(id, 50.0 + sign * 3.0));
        rig.silent(3);
        assert_eq!(rig.focused(), Some(id));
    }
}

#[test]
fn coarse_takes_big_steps() {
    let trigger = |value| stick(GamepadAxis::LeftTrigger, value);
    for modifier in [down(Key::Shift), trigger(1.0)] {
        for (big_step, expected) in [(Some(25.0), 75.0), (None, 60.0)] {
            let value = UiValue {
                big_step,
                ..at(50.0)
            };
            let (mut rig, ids) = row_of(&[value]);
            let result = rig.tick(&[modifier, down(Key::Right)]);
            assert_eq!(result.value, preview(ids[0], expected), "{modifier:?}");
        }
    }

    // Pressed mid-hold: nothing at once, the next repeat is a big one.
    let (mut rig, ids) = row_of(&[at(50.0)]);
    assert_eq!(rig.tick(&[down(Key::Right)]).value, preview(ids[0], 51.0));
    rig.silent(9);
    assert_eq!(rig.tick(&[down(Key::Shift)]), UiFocusResult::default());
    rig.silent(13);
    assert_eq!(rig.idle().value, preview(ids[0], 61.0));
}

#[test]
fn an_end_a_lock_and_a_disabled_control_keep_value_and_focus() {
    let locked = UiValue {
        min: 5.0,
        max: 5.0,
        ..at(5.0)
    };
    let disabled = UiValue {
        enabled: false,
        ..at(50.0)
    };
    let cases = [
        (at(100.0), Key::Right),
        (at(0.0), Key::Left),
        (locked, Key::Right),
        (disabled.clone(), Key::Right),
        (disabled, Key::Left),
    ];
    for (value, key) in cases {
        let (mut rig, ids) = row_of(&[at(1.0), value.clone(), at(2.0)]);
        rig.focus(ids[1]);
        assert_eq!(rig.tick(&[down(key)]), UiFocusResult::default());
        rig.silent(40);
        assert_eq!(rig.tick(&[up(key)]), UiFocusResult::default());
        assert_eq!(rig.focused(), Some(ids[1]), "{key:?} on {value:?}");
        assert_eq!(rig.value(ids[1]), value.value);
        let result = rig.tick(&[down(Key::Enter)]);
        let activation = UiActivation {
            item: ids[1],
            index: None,
        };
        assert_eq!(result.activation, Some(activation));
        assert_eq!(result.value, None);
    }

    // The cross axis leaves the control.
    let mut rig = rig();
    let world = rig.engine.world_mut();
    let column = panel(world, COLUMN, 0, 0.0, None);
    let first = control(world, column, at(50.0));
    let second = control(world, column, at(50.0));
    rig.focus(first);
    assert_eq!(rig.tick(&[down(Key::Down)]), UiFocusResult::default());
    assert_eq!(rig.focused(), Some(second));
}

#[test]
fn an_off_grid_value_steps_to_the_grid() {
    let value = UiValue {
        step: 10.0,
        ..at(12.5)
    };
    for (key, expected) in [(Key::Right, 20.0), (Key::Left, 10.0)] {
        let (mut rig, ids) = row_of(std::slice::from_ref(&value));
        assert_eq!(rig.tick(&[down(key)]).value, preview(ids[0], expected));
    }
}

#[test]
fn sliders_side_by_side_are_left_by_tab_and_the_shoulders() {
    // In one panel, left and right never cross from one to the other.
    let (mut rig, ids) = row_of(&[at(50.0), at(50.0)]);
    for (key, value) in [(Key::Right, 51.0), (Key::Left, 50.0)] {
        assert_eq!(rig.tick(&[down(key)]).value, preview(ids[0], value));
        assert_eq!(rig.tick(&[up(key)]).value, commit(ids[0], value));
        assert_eq!(rig.focused(), Some(ids[0]));
    }

    // Nor across panels, where Tab and the shoulders do.
    let mut rig = self::rig();
    let world = rig.engine.world_mut();
    let left = panel(world, ROW, 0, 0.0, None);
    let right = panel(world, ROW, 1, 200.0, None);
    let a = control(world, left, at(100.0));
    let b = control(world, right, at(50.0));
    rig.focus(a);
    assert_eq!(rig.tick(&[down(Key::Right)]), UiFocusResult::default());
    assert_eq!(rig.tick(&[up(Key::Right)]), UiFocusResult::default());
    assert_eq!(rig.focused(), Some(a));
    let moves: [(&[InputEvent], EntityId); 4] = [
        (&[down(Key::Tab)], b),
        (&[up(Key::Tab), down(Key::Shift), down(Key::Tab)], a),
        (&[pad(GamepadButton::RightShoulder)], b),
        (&[pad(GamepadButton::LeftShoulder)], a),
    ];
    for (events, expected) in moves {
        assert_eq!(rig.tick(events), UiFocusResult::default(), "{events:?}");
        assert_eq!(rig.focused(), Some(expected), "{events:?}");
    }
}

#[test]
fn a_tap_and_a_released_hold_commit_once() {
    let (mut rig, ids) = row_of(&[at(50.0)]);
    assert_eq!(rig.tick(&[down(Key::Right)]).value, preview(ids[0], 51.0));
    assert_eq!(rig.tick(&[up(Key::Right)]).value, commit(ids[0], 51.0));
    rig.silent(5);

    rig.tick(&[down(Key::Right)]);
    for _ in 0..30 {
        rig.idle();
    }
    assert_eq!(rig.tick(&[up(Key::Right)]).value, commit(ids[0], 54.0));
    rig.silent(5);
}

#[test]
fn a_reversal_commits_and_steps_in_the_same_tick() {
    let (mut rig, ids) = row_of(&[at(50.0)]);
    let id = ids[0];
    assert_eq!(rig.tick(&[down(Key::Right)]).value, preview(id, 51.0));
    rig.silent(4);
    let turned = rig.tick(&[up(Key::Right), down(Key::Left)]);
    assert_eq!(turned.value, commit(id, 51.0));
    assert_eq!(rig.value(id), 50.0, "the commit's tick steps too");
    assert_eq!(rig.idle().value, preview(id, 50.0));
    rig.silent(22);
    assert_eq!(rig.idle().value, preview(id, 49.0), "the repeat");
    assert_eq!(rig.tick(&[up(Key::Left)]).value, commit(id, 49.0));
    rig.silent(5);
}

#[test]
fn a_reversal_held_for_one_tick_commits_both_values() {
    let (mut rig, ids) = row_of(&[at(50.0)]);
    let id = ids[0];
    assert_eq!(rig.tick(&[down(Key::Right)]).value, preview(id, 51.0));
    let turned = rig.tick(&[up(Key::Right), down(Key::Left)]);
    assert_eq!(turned.value, commit(id, 51.0));
    assert_eq!(rig.tick(&[up(Key::Left)]).value, commit(id, 50.0));
    rig.silent(5);
}

#[test]
fn a_reversal_that_steps_nothing_opens_no_edit() {
    let (mut rig, ids) = row_of(&[at(50.0)]);
    let id = ids[0];
    assert_eq!(rig.tick(&[down(Key::Right)]).value, preview(id, 51.0));
    rig.edit_value(id, |v| v.value = 0.0);
    let turned = rig.tick(&[up(Key::Right), down(Key::Left)]);
    assert_eq!(turned.value, commit(id, 0.0));
    let state = rig.state();
    assert_eq!((state.edited, state.edited_value), (None, None));
    assert_eq!(state.held, Some(UiFocusDir::Left), "the latch runs on");
    rig.silent(40);
    assert_eq!(rig.tick(&[up(Key::Left)]), UiFocusResult::default());
}

#[test]
fn a_reversal_survives_a_restore_between_its_two_commits() {
    let (mut rig, ids) = row_of(&[at(50.0)]);
    let id = ids[0];
    rig.tick(&[down(Key::Right)]);
    let turned = rig.tick(&[up(Key::Right), down(Key::Left)]);
    assert_eq!(turned.value, commit(id, 51.0));
    let snapshot = match rig.engine.execute(Command::EngineSnapshot).unwrap().body {
        ResponseBody::Snapshot { snapshot } => snapshot,
        other => panic!("expected a snapshot, got {other:?}"),
    };
    rig.engine = bare_engine();
    rig.engine
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .expect("restores");
    assert_eq!(rig.tick(&[up(Key::Left)]).value, commit(id, 50.0));
    rig.silent(5);
}

#[test]
fn leaving_the_control_commits_it() {
    let leave = |events: &[InputEvent]| {
        let mut rig = rig();
        let world = rig.engine.world_mut();
        let column = panel(world, COLUMN, 0, 0.0, None);
        let other = panel(world, ROW, 1, 200.0, None);
        let first = control(world, column, at(50.0));
        let second = control(world, column, at(50.0));
        let far = button(world, other);
        rig.focus(first);
        assert_eq!(rig.tick(&[down(Key::Right)]).value, preview(first, 51.0));
        assert_eq!(rig.tick(events).value, commit(first, 51.0), "on {events:?}");
        let landed = rig.focused();
        rig.silent(40);
        assert_eq!(rig.value(second), 50.0);
        (landed, second, far)
    };
    // The cross axis replaces the direction; Tab moves under a held one.
    let (focused, second, _) = leave(&[up(Key::Right), down(Key::Down)]);
    assert_eq!(focused, Some(second));
    let (focused, _, far) = leave(&[down(Key::Tab)]);
    assert_eq!(focused, Some(far));

    // The mouse takes the focus.
    let (mut rig, ids) = row_of(&[at(50.0), at(20.0)]);
    assert_eq!(rig.tick(&[down(Key::Right)]).value, preview(ids[0], 51.0));
    let over = rig.point_on(ids[1]);
    rig.point(over);
    assert_eq!(rig.focused(), Some(ids[1]));
    assert_eq!(rig.idle().value, commit(ids[0], 51.0));
    rig.silent(40);
    assert_eq!(rig.value(ids[1]), 20.0);

    // A repair: the control stops being an item.
    let (mut rig, ids) = row_of(&[at(50.0), at(20.0)]);
    assert_eq!(rig.tick(&[down(Key::Right)]).value, preview(ids[0], 51.0));
    rig.engine
        .world_mut()
        .remove::<UiFocusable>(ids[0])
        .unwrap();
    assert_eq!(rig.idle().value, commit(ids[0], 51.0));
    assert_eq!(rig.focused(), Some(ids[1]));
    rig.silent(40);
    assert_eq!(rig.value(ids[1]), 20.0);
}

#[test]
fn tab_and_a_new_direction_in_one_tick_commit_and_step_the_next_control() {
    let mut rig = rig();
    let world = rig.engine.world_mut();
    let first = panel(world, ROW, 0, 0.0, None);
    let second = panel(world, ROW, 1, 200.0, None);
    let a = control(world, first, at(50.0));
    let b = control(world, second, at(50.0));
    rig.focus(a);
    assert_eq!(rig.tick(&[down(Key::Right)]).value, preview(a, 51.0));
    let both = rig.tick(&[up(Key::Right), down(Key::Left), down(Key::Tab)]);
    assert_eq!(both.value, commit(a, 51.0));
    assert_eq!(rig.focused(), Some(b));
    assert_eq!(rig.value(b), 49.0, "the commit's tick steps B");
    assert_eq!(rig.idle().value, preview(b, 49.0));
    assert_eq!(rig.tick(&[up(Key::Left)]).value, commit(b, 49.0));
}

/// The ways a control under edit goes away.
#[derive(Clone, Copy, Debug)]
enum Loss {
    Despawned,
    OwnGroupHidden,
    AncestorHidden,
    Disabled,
    ValueRemoved,
}

#[test]
fn a_control_that_goes_away_is_dropped_unreported() {
    let losses = [
        Loss::Despawned,
        Loss::OwnGroupHidden,
        Loss::AncestorHidden,
        Loss::Disabled,
        Loss::ValueRemoved,
    ];
    for loss in losses {
        for release_tick in [false, true] {
            let mut rig = rig();
            let world = rig.engine.world_mut();
            let root = world.spawn();
            add(world, root, UiGroup::default());
            let row = panel(world, ROW, 0, 0.0, Some(root));
            let spare = panel(world, ROW, 1, 200.0, None);
            let target = control(world, row, at(50.0));
            control(world, row, at(20.0));
            let other = control(world, spare, at(20.0));
            rig.focus(target);
            assert_eq!(rig.tick(&[down(Key::Right)]).value, preview(target, 51.0));

            match loss {
                Loss::Despawned => rig.engine.world_mut().despawn(target).unwrap(),
                Loss::OwnGroupHidden => rig.group(target).visible = false,
                Loss::AncestorHidden => rig.group(root).visible = false,
                Loss::Disabled => rig.edit_value(target, |v| v.enabled = false),
                Loss::ValueRemoved => {
                    rig.engine.world_mut().remove::<UiValue>(target).unwrap();
                }
            }
            if release_tick {
                let released = rig.tick(&[up(Key::Right)]);
                assert_eq!(released, UiFocusResult::default(), "{loss:?}");
            } else {
                rig.silent(40);
                rig.tick(&[up(Key::Right)]);
            }
            rig.silent(3);
            let state = rig.state();
            assert_eq!((state.edited, state.edited_value), (None, None), "{loss:?}");

            // A new press works, on whatever holds the focus by now.
            let (item, value) = match loss {
                Loss::Disabled => {
                    rig.edit_value(target, |v| v.enabled = true);
                    (target, 52.0)
                }
                _ => {
                    rig.focus(other);
                    (other, 21.0)
                }
            };
            let pressed = rig.tick(&[down(Key::Right)]);
            assert_eq!(pressed.value, preview(item, value), "{loss:?}");
        }
    }
}

#[test]
fn a_hold_at_an_end_reports_nothing_and_the_last_step_reports_once() {
    let (mut rig, _) = row_of(&[at(100.0)]);
    assert_eq!(rig.tick(&[down(Key::Right)]), UiFocusResult::default());
    rig.silent(60);
    assert_eq!(rig.tick(&[up(Key::Right)]), UiFocusResult::default());

    let (mut rig, ids) = row_of(&[at(99.0)]);
    assert_eq!(rig.tick(&[down(Key::Right)]).value, preview(ids[0], 100.0));
    rig.silent(60);
    assert_eq!(rig.tick(&[up(Key::Right)]).value, commit(ids[0], 100.0));
    rig.silent(5);
}

#[test]
fn a_range_lowered_mid_hold_is_reported_once() {
    // `max = 0` equals `min`, so it also locks the control.
    for max in [30.0, 0.0] {
        for pointer_first in [true, false] {
            let (mut rig, ids) = row_of(&[at(50.0)]);
            let id = ids[0];
            rig.tick(&[down(Key::Right)]);
            rig.edit_value(id, |v| v.max = max);
            let mut reports = Vec::new();
            for _ in 0..40 {
                if pointer_first {
                    rig.point(NOWHERE);
                }
                reports.extend(rig.idle().value);
                if !pointer_first {
                    rig.point(NOWHERE);
                }
            }
            let expected = UiValueChange {
                item: id,
                value: max,
                committed: false,
            };
            assert_eq!(reports, [expected], "pointer first: {pointer_first}");
            assert_eq!(rig.tick(&[up(Key::Right)]).value, commit(id, max));
            rig.silent(3);
        }
    }
}

#[test]
fn a_hold_that_arrives_on_a_control_does_not_step_it() {
    // The held direction itself brings the focus, inside a panel and across two.
    for split in [false, true] {
        let mut rig = rig();
        let world = rig.engine.world_mut();
        let row = panel(world, ROW, 0, 0.0, None);
        let start = button(world, row);
        let home = if split {
            panel(world, ROW, 1, 200.0, None)
        } else {
            row
        };
        let slider = control(world, home, at(50.0));
        rig.focus(start);
        assert_eq!(rig.tick(&[down(Key::Right)]), UiFocusResult::default());
        assert_eq!(rig.focused(), Some(slider));
        rig.silent(60);
        assert_eq!(rig.value(slider), 50.0, "split: {split}");
        rig.tick(&[up(Key::Right)]);
        assert_eq!(rig.tick(&[down(Key::Right)]).value, preview(slider, 51.0));
    }

    // Something else brings it: the slider's panel is first, so `right` leaves the button in place.
    let arrive = |bring: &dyn Fn(&mut Rig, EntityId, EntityId)| {
        let mut rig = rig();
        let world = rig.engine.world_mut();
        let sliders = panel(world, ROW, 0, 0.0, None);
        let buttons = panel(world, ROW, 1, 200.0, None);
        let slider = control(world, sliders, at(50.0));
        let start = button(world, buttons);
        rig.focus(start);
        assert_eq!(rig.tick(&[down(Key::Right)]), UiFocusResult::default());
        assert_eq!(rig.focused(), Some(start));
        bring(&mut rig, slider, start);
        assert_eq!(rig.focused(), Some(slider));
        rig.silent(60);
        assert_eq!(rig.value(slider), 50.0);
        rig.tick(&[up(Key::Right)]);
        assert_eq!(rig.tick(&[down(Key::Right)]).value, preview(slider, 51.0));
    };
    arrive(&|rig, _, _| {
        assert_eq!(rig.tick(&[down(Key::Tab)]), UiFocusResult::default());
    });
    arrive(&|rig, slider, _| {
        let over = rig.point_on(slider);
        rig.point(over);
    });
    arrive(&|rig, _, start| {
        rig.engine.world_mut().remove::<UiFocusable>(start).unwrap();
        assert_eq!(rig.idle(), UiFocusResult::default());
    });
}

#[test]
fn a_hold_does_not_follow_a_focus_the_game_moves() {
    for pointer_first in [true, false] {
        let (mut rig, ids) = row_of(&[at(50.0), at(20.0)]);
        let (a, b) = (ids[0], ids[1]);
        assert_eq!(rig.tick(&[down(Key::Right)]).value, preview(a, 51.0));
        let mut reports = Vec::new();
        for (moved, ticks) in [(b, 60), (a, 60)] {
            rig.write_focused(moved);
            for _ in 0..ticks {
                if pointer_first {
                    rig.point(NOWHERE);
                }
                reports.extend(rig.idle().value);
                if !pointer_first {
                    rig.point(NOWHERE);
                }
            }
            assert_eq!(rig.value(b), 20.0, "pointer first: {pointer_first}");
            assert_eq!(rig.value(a), 51.0, "focus back does not resume the hold");
        }
        assert_eq!(reports, [commit(a, 51.0).unwrap()]);
        rig.write_focused(b);
        rig.tick(&[up(Key::Right)]);
        assert_eq!(rig.tick(&[down(Key::Right)]).value, preview(b, 21.0));
    }
}

#[test]
fn either_step_holds_every_value_of_its_kind_in_range() {
    for focus_step in [true, false] {
        let (mut rig, ids) = row_of(&[at(50.0), at(150.0), at(12.5)]);
        rig.edit_value(ids[2], |v| v.step = 10.0);
        if focus_step {
            assert_eq!(rig.idle(), UiFocusResult::default());
        } else {
            rig.point(NOWHERE);
        }
        assert_eq!(rig.value(ids[1]), 100.0, "focus step: {focus_step}");
        assert_eq!(rig.value(ids[2]), 12.5, "off the grid and in range");
    }

    // A pointer cursor without `UiFocus`, sim and presentation, each on its own kind.
    let mut engine = bare_engine();
    let world = engine.world_mut();
    let sim = (world.spawn(), world.spawn());
    let presentation = (world.spawn_presentation(), world.spawn_presentation());
    for value in [sim.1, presentation.1] {
        add(world, value, at(150.0));
    }
    let value = |engine: &Engine, id| {
        let value = engine.world().get::<UiValue>(id).unwrap();
        value.unwrap().value
    };
    let step = |engine: &mut Engine, cursor| {
        ui_pointer_step(engine.world_mut(), cursor, UiPointer::default(), now());
    };
    step(&mut engine, sim.0);
    assert_eq!(value(&engine, sim.1), 100.0);
    assert_eq!(value(&engine, presentation.1), 150.0);
    add(engine.world_mut(), sim.1, at(150.0));
    step(&mut engine, presentation.0);
    assert_eq!(value(&engine, presentation.1), 100.0);
    assert_eq!(value(&engine, sim.1), 150.0);
}

#[test]
fn an_abandoned_hold_commits_once_when_the_step_returns() {
    let (mut rig, ids) = row_of(&[at(50.0), at(20.0)]);
    assert_eq!(rig.tick(&[down(Key::Right)]).value, preview(ids[0], 51.0));
    rig.edit_value(ids[0], |v| v.max = 40.0);
    let over = rig.point_on(ids[1]);
    for _ in 0..30 {
        rig.point(over);
    }
    assert_eq!(rig.focused(), Some(ids[1]));
    assert_eq!(rig.value(ids[0]), 40.0);
    assert_eq!(rig.tick(&[up(Key::Right)]).value, commit(ids[0], 40.0));
    rig.silent(5);
}

/// The cursor a system steps.
struct Cursor(EntityId);

fn hold_right(world: &mut World, ctx: &SystemCtx) {
    let cursor = world.resource::<Cursor>().unwrap().0;
    let nav = UiFocusNav {
        right: true,
        ..UiFocusNav::default()
    };
    ui_focus_step(world, cursor, nav, ctx.time.rate());
}

#[test]
fn a_cursor_of_either_kind_edits_from_its_own_systems() {
    for presentation in [false, true] {
        let builder = Engine::builder();
        let builder = if presentation {
            builder.presentation_system("hold_right", hold_right)
        } else {
            builder.system("hold_right", hold_right)
        };
        let mut engine = builder.build().expect("boots");
        engine.load_inline_scene(SCENE).expect("the scene loads");
        let world = engine.world_mut();
        let spawn = if presentation {
            World::spawn_presentation
        } else {
            World::spawn
        };
        let row = spawn(world);
        add(world, row, UiGroup::default());
        add(world, row, UiLayout::default());
        add(world, row, UiFocusGroup::default());
        let slider = spawn(world);
        let group = UiGroup {
            size: [100.0, 24.0],
            group: Some(row),
            ..UiGroup::default()
        };
        add(world, slider, group);
        add(world, slider, UiFocusable {});
        add(world, slider, at(50.0));
        let cursor = spawn(world);
        add(world, cursor, UiFocus::default());
        world.insert_resource(Cursor(cursor));
        engine.advance_live();
        let value = engine.world().get::<UiValue>(slider).unwrap().unwrap();
        assert_eq!(value.value, 51.0, "presentation: {presentation}");
        let state = engine.world().get::<UiFocusState>(cursor).unwrap().unwrap();
        assert_eq!(
            (state.edited, state.edited_value),
            (Some(slider), Some(51.0))
        );
    }
}

/// Holds right from frame 0 to 39, steps back left on frames 45 to 49, then rests.
fn value_driver(world: &mut World, ctx: &SystemCtx) {
    let cursors: Vec<EntityId> = world.query_ids::<(&UiFocus,)>().map(|(id, _)| id).collect();
    let nav = UiFocusNav {
        right: ctx.frame.0 < 40,
        left: (45..50).contains(&ctx.frame.0),
        ..UiFocusNav::default()
    };
    for cursor in cursors {
        ui_focus_step(world, cursor, nav, ctx.time.rate());
    }
}

fn scripted_bare() -> Engine {
    let mut engine = Engine::builder()
        .system("value_driver", value_driver)
        .build()
        .expect("boots");
    engine.load_inline_scene(SCENE).expect("the scene loads");
    engine
}

fn scripted() -> Engine {
    let mut engine = scripted_bare();
    let world = engine.world_mut();
    let row = panel(world, ROW, 0, 0.0, None);
    let tenths = UiValue {
        max: 1.0,
        step: 0.1,
        ..at(0.0)
    };
    control(world, row, tenths);
    let cursor = world.spawn();
    add(world, cursor, UiFocus::default());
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

fn cursor_state(engine: &mut Engine) -> (EntityId, UiFocusState) {
    engine
        .world_mut()
        .query_ids::<(&UiFocusState,)>()
        .map(|(id, (state,))| (id, *state))
        .next()
        .expect("a cursor state")
}

#[test]
fn rerun_same_hash_trace() {
    let a = trace(&mut scripted(), 90);
    let b = trace(&mut scripted(), 90);
    assert_eq!(a, b);
    assert!(
        a.windows(2).any(|w| w[0] != w[1]),
        "the script moves a value"
    );
}

#[test]
fn restore_mid_edit_continues_and_rest_writes_nothing() {
    let whole = trace(&mut scripted(), 90);
    let mut first = scripted();
    let split = 27;
    assert_eq!(trace(&mut first, split as u64), whole[..split]);
    let (_, mid) = cursor_state(&mut first);
    assert!(mid.edited.is_some(), "the snapshot lands mid-edit: {mid:?}");
    assert_eq!(mid.edited_value, Some(0.2));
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
        whole[split..],
        "the restored run matches"
    );

    let (cursor, rest) = cursor_state(&mut restored);
    assert_eq!(
        (rest.edited, rest.edited_value, rest.held_on),
        (None, None, None)
    );
    let idle = UiFocusNav::default();
    let still = restored.world_hash().unwrap();
    for _ in 0..10 {
        let result = ui_focus_step(restored.world_mut(), cursor, idle, TickRate::DEFAULT);
        assert_eq!(result, UiFocusResult::default());
        assert_eq!(restored.world_hash().unwrap(), still);
    }
}
