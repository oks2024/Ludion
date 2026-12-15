//! `ui_tooltip_step`: which element's tooltip is up, tick by tick, under the mouse and the keys,
//! its hashed state, and when a host draws it. Waits are exact ticks at 60 Hz.

use std::collections::BTreeMap;

use ludion_core::codes::code;
use ludion_core::ids::EntityId;
use ludion_core::par;
use ludion_core::rng::DeterministicRng;
use ludion_core::time::{GameClock, SimTime, TickRate};
use ludion_ecs::{SystemCtx, World};
use ludion_engine::components::{
    Anchor, UiClipShape, UiDraggable, UiFocus, UiFocusGroup, UiFocusState, UiFocusable, UiGroup,
    UiLayout, UiLayoutDirection, UiList, UiListItem, UiPointerState, UiRadial, UiRect, UiScrollBar,
    UiTooltip, UiTooltipState, UiTooltipView, UiWorldAnchor,
};
use ludion_engine::ui::{
    UiFocusNav, UiPointer, UiTooltipResult, ui_focus_step, ui_pointer_step, ui_scroll_by,
    ui_tooltip_drawn, ui_tooltip_step,
};
use ludion_engine::{
    CheckpointConfig, Diagnostics, Engine, EngineBuilder, UiSlider, UiValue, UiValueStep,
};
use ludion_protocol::command::{CheckpointNameParams, EngineRestoreParams, SimStepParams};
use ludion_protocol::{Command, ResponseBody};
use ludion_sim::{InputEvent, InputState};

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
/// The centres of the three buttons of [`Rig::buttons`].
const A: [f32; 2] = [120.0, 120.0];
const B: [f32; 2] = [220.0, 120.0];
const C: [f32; 2] = [320.0, 120.0];
/// A canvas point with no UI element under it.
const EMPTY: [f32; 2] = [1500.0, 900.0];
/// [`view`]'s delays in ticks.
const DELAY: u64 = 30;
const FOCUS: u64 = 60;
const NEXT: u64 = 6;

fn view() -> UiTooltipView {
    UiTooltipView {
        delay: 0.5,
        focus_delay: 1.0,
        next_delay: 0.1,
        ..UiTooltipView::default()
    }
}

fn instant() -> UiTooltipView {
    UiTooltipView {
        delay: 0.0,
        focus_delay: 0.0,
        next_delay: 0.0,
        ..UiTooltipView::default()
    }
}

fn now(tick: u64) -> SimTime {
    SimTime::from_ticks(tick, TickRate::DEFAULT)
}

fn tip(text: &str) -> UiTooltip {
    UiTooltip {
        text: text.into(),
        ..UiTooltip::default()
    }
}

fn paneled(panel: EntityId) -> UiTooltip {
    UiTooltip {
        panel: Some(panel),
        ..UiTooltip::default()
    }
}

fn group(offset: [f32; 2], size: [f32; 2], parent: Option<EntityId>) -> UiGroup {
    UiGroup {
        anchor: Anchor::TopLeft,
        offset,
        size,
        group: parent,
        ..UiGroup::default()
    }
}

fn rect(offset: [f32; 2], size: [f32; 2], parent: Option<EntityId>) -> UiRect {
    UiRect {
        offset,
        size,
        group: parent,
        ..UiRect::default()
    }
}

fn add<T: ludion_ecs::Component>(world: &mut World, id: EntityId, component: T) {
    world.insert(id, component).unwrap();
}

fn spawn<T: ludion_ecs::Component>(world: &mut World, component: T) -> EntityId {
    let id = world.spawn();
    add(world, id, component);
    id
}

/// A tooltip panel: a top-level group authored hidden.
fn hidden_panel(world: &mut World) -> EntityId {
    let mut shape = group([1600.0, 900.0], [200.0, 100.0], None);
    shape.visible = false;
    spawn(world, shape)
}

/// A focus panel laid out in `direction`.
fn panel(
    world: &mut World,
    offset: [f32; 2],
    size: [f32; 2],
    direction: UiLayoutDirection,
    gap: f32,
    clip: bool,
) -> EntityId {
    let mut shape = group(offset, size, None);
    if clip {
        shape.clip = UiClipShape::Rect;
    }
    let id = spawn(world, shape);
    add(
        world,
        id,
        UiLayout {
            direction,
            gap,
            ..UiLayout::default()
        },
    );
    add(world, id, UiFocusGroup::default());
    id
}

/// A focusable 40 × 40 button in `parent` with a tooltip.
fn button(world: &mut World, parent: EntityId, text: &str) -> EntityId {
    let id = spawn(world, rect([0.0, 0.0], [40.0, 40.0], Some(parent)));
    add(world, id, UiFocusable {});
    add(world, id, tip(text));
    id
}

/// A clipped wheel scroller of four unfocusable rows, with a tooltip on the group.
fn scroller(world: &mut World, offset: [f32; 2]) -> EntityId {
    let mut shape = group(offset, [100.0, 80.0], None);
    shape.clip = UiClipShape::Rect;
    let id = spawn(world, shape);
    add(
        world,
        id,
        UiLayout {
            wheel_step: 40.0,
            ..UiLayout::default()
        },
    );
    add(world, id, tip("list"));
    for _ in 0..4 {
        spawn(world, rect([0.0, 0.0], [100.0, 40.0], Some(id)));
    }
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

fn tap(position: [f32; 2]) -> UiPointer {
    UiPointer {
        pressed: true,
        released: true,
        ..pointer(position)
    }
}

fn wheel(position: [f32; 2], notches: f32) -> UiPointer {
    UiPointer {
        wheel: [0.0, notches],
        ..pointer(position)
    }
}

fn up() -> UiFocusNav {
    UiFocusNav {
        up: true,
        ..UiFocusNav::default()
    }
}

fn down() -> UiFocusNav {
    UiFocusNav {
        down: true,
        ..UiFocusNav::default()
    }
}

fn left() -> UiFocusNav {
    UiFocusNav {
        left: true,
        ..UiFocusNav::default()
    }
}

fn right() -> UiFocusNav {
    UiFocusNav {
        right: true,
        ..UiFocusNav::default()
    }
}

fn activate() -> UiFocusNav {
    UiFocusNav {
        activate: true,
        ..UiFocusNav::default()
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Call {
    Pointer,
    Focus,
    Tooltip,
}

const IN_ORDER: [Call; 3] = [Call::Pointer, Call::Focus, Call::Tooltip];

/// One cursor and the three steps, called directly.
struct Rig {
    engine: Engine,
    cursor: EntityId,
    calls: Vec<Call>,
    tick: u64,
    mouse: [f32; 2],
    source: Option<EntityId>,
}

impl Rig {
    fn new() -> Rig {
        let mut engine = Engine::builder().build().expect("boots");
        engine.load_inline_scene(SCENE).expect("the scene loads");
        let cursor = spawn(engine.world_mut(), UiFocus::default());
        add(engine.world_mut(), cursor, view());
        Rig {
            engine,
            cursor,
            calls: IN_ORDER.to_vec(),
            tick: 0,
            mouse: EMPTY,
            source: None,
        }
    }

    fn world(&mut self) -> &mut World {
        self.engine.world_mut()
    }

    /// A row panel of three focusable buttons at [`A`], [`B`] and [`C`].
    fn buttons(&mut self) -> (EntityId, [EntityId; 3]) {
        let world = self.world();
        let row = panel(
            world,
            [100.0, 100.0],
            [300.0, 40.0],
            UiLayoutDirection::Row,
            60.0,
            false,
        );
        let items = ["a", "b", "c"].map(|text| button(world, row, text));
        (row, items)
    }

    fn drive(&mut self, mouse: UiPointer, nav: UiFocusNav) -> UiTooltipResult {
        self.mouse = mouse.position;
        let (cursor, tick) = (self.cursor, self.tick);
        let mut result = UiTooltipResult {
            source: self.source,
            changed: false,
        };
        for call in self.calls.clone() {
            let world = self.engine.world_mut();
            match call {
                Call::Pointer => {
                    ui_pointer_step(world, cursor, mouse, now(tick));
                }
                Call::Focus => {
                    ui_focus_step(world, cursor, nav, TickRate::DEFAULT);
                }
                Call::Tooltip => {
                    result = ui_tooltip_step(world, cursor, now(tick));
                    assert_eq!(
                        result.changed,
                        result.source != self.source,
                        "`changed` at tick {tick}"
                    );
                    self.source = result.source;
                }
            }
        }
        self.tick += 1;
        result
    }

    fn step(&mut self, mouse: UiPointer) -> Option<EntityId> {
        self.drive(mouse, UiFocusNav::default()).source
    }

    fn hover(&mut self, at: [f32; 2]) -> Option<EntityId> {
        self.step(pointer(at))
    }

    /// The mouse where it was, with `nav` on the keys.
    fn key(&mut self, nav: UiFocusNav) -> Option<EntityId> {
        self.drive(pointer(self.mouse), nav).source
    }

    fn rest(&mut self) -> Option<EntityId> {
        self.key(UiFocusNav::default())
    }

    /// `first` is the call the element is reached on: its tooltip is down for `ticks` calls from
    /// there, and up on the next one, the mouse where `first` left it.
    #[track_caller]
    fn shows_after(&mut self, first: Option<EntityId>, ticks: u64, element: EntityId) {
        let mut seen = first;
        for i in 0..ticks {
            assert_ne!(seen, Some(element), "up {i} ticks in, not {ticks}");
            seen = self.rest();
        }
        assert_eq!(seen, Some(element), "down after {ticks} ticks");
    }

    #[track_caller]
    fn hovers_after(&mut self, at: [f32; 2], ticks: u64, element: EntityId) {
        let first = self.hover(at);
        self.shows_after(first, ticks, element);
    }

    /// Nothing is up for `ticks` calls, the mouse still.
    #[track_caller]
    fn stays_down(&mut self, ticks: u64) {
        for i in 0..ticks {
            assert_eq!(self.rest(), None, "call {i}");
        }
    }

    #[track_caller]
    fn stays_up(&mut self, ticks: u64, element: EntityId) {
        for i in 0..ticks {
            assert_eq!(self.rest(), Some(element), "call {i}");
        }
    }

    fn state(&self) -> UiTooltipState {
        self.engine
            .world()
            .get::<UiTooltipState>(self.cursor)
            .unwrap()
            .copied()
            .unwrap_or_default()
    }

    fn pointer_state(&self) -> UiPointerState {
        self.engine
            .world()
            .get::<UiPointerState>(self.cursor)
            .unwrap()
            .copied()
            .unwrap_or_default()
    }

    fn focused(&self) -> Option<EntityId> {
        self.engine
            .world()
            .get::<UiFocusState>(self.cursor)
            .unwrap()
            .and_then(|s| s.focused)
    }

    fn set_focused(&mut self, item: EntityId) {
        let cursor = self.cursor;
        self.world()
            .get_mut::<UiFocusState>(cursor)
            .unwrap()
            .unwrap()
            .focused = Some(item);
    }

    fn set_text(&mut self, id: EntityId, text: &str) {
        self.world().get_mut::<UiTooltip>(id).unwrap().unwrap().text = text.into();
    }
}

// ---- waits ----

#[test]
fn the_wait_is_delay_for_the_mouse_and_focus_delay_for_the_keys() {
    let mut rig = Rig::new();
    let (_, [a, ..]) = rig.buttons();
    rig.hovers_after(A, DELAY, a);
    rig.stays_up(100, a);

    let mut rig = Rig::new();
    let (_, [_, b, _]) = rig.buttons();
    rig.hover(EMPTY);
    let first = rig.key(right());
    rig.shows_after(first, FOCUS, b);
    rig.stays_up(100, b);
}

#[test]
fn a_zero_delay_shows_on_the_same_tick() {
    let mut rig = Rig::new();
    let (_, [a, b, _]) = rig.buttons();
    let cursor = rig.cursor;
    add(rig.world(), cursor, instant());
    assert_eq!(rig.hover(A), Some(a));
    assert_eq!(rig.hover(EMPTY), None);
    assert_eq!(rig.key(right()), Some(b));
}

#[test]
fn leaving_the_window_takes_the_tooltip_down() {
    let mut rig = Rig::new();
    let (_, [a, ..]) = rig.buttons();
    let cursor = rig.cursor;
    add(rig.world(), cursor, instant());
    assert_eq!(rig.hover(A), Some(a));
    let mut input = InputState::default();
    input.begin_tick();
    input.apply(InputEvent::MouseMove { position: A });
    input.apply(InputEvent::CursorInside { inside: false });
    assert_eq!(rig.step(UiPointer::from_input(&input, HD)), None);
}

#[test]
fn a_neighbour_waits_next_delay_also_across_a_gap() {
    let mut rig = Rig::new();
    let (_, [a, b, _]) = rig.buttons();
    rig.hovers_after(A, DELAY, a);
    rig.hovers_after(B, NEXT, b);

    let mut rig = Rig::new();
    let (_, [a, b, _]) = rig.buttons();
    rig.hovers_after(A, DELAY, a);
    for _ in 0..10 {
        assert_eq!(rig.hover(EMPTY), None);
    }
    rig.hovers_after(B, NEXT, b);
}

#[test]
fn the_window_is_as_long_as_the_full_wait() {
    for (empty_ticks, wait) in [(DELAY, NEXT), (DELAY + 1, DELAY)] {
        let mut rig = Rig::new();
        let (_, [a, b, _]) = rig.buttons();
        rig.hovers_after(A, DELAY, a);
        for _ in 0..empty_ticks {
            assert_eq!(rig.hover(EMPTY), None);
        }
        rig.hovers_after(B, wait, b);
    }
    // The keys' window is their own wait, so a gap too long for the mouse is short for them.
    let mut rig = Rig::new();
    let (_, [a, b, _]) = rig.buttons();
    rig.hovers_after(A, DELAY, a);
    for _ in 0..DELAY + 10 {
        rig.hover(EMPTY);
    }
    let first = rig.key(right());
    rig.shows_after(first, NEXT, b);
}

#[test]
fn a_neighbour_left_before_it_showed_keeps_the_window() {
    let mut rig = Rig::new();
    let (_, [a, _, c]) = rig.buttons();
    rig.hovers_after(A, DELAY, a);
    for _ in 0..3 {
        assert_eq!(rig.hover(B), None);
    }
    rig.hovers_after(C, NEXT, c);
}

// ---- which element ----

#[test]
fn the_nearest_tooltip_up_the_group_chain_wins() {
    let mut rig = Rig::new();
    let world = rig.world();
    let outer = spawn(world, group([500.0, 300.0], [200.0, 40.0], None));
    add(world, outer, tip("outer"));
    let label = spawn(world, rect([0.0, 0.0], [40.0, 40.0], Some(outer)));
    let own = spawn(world, rect([60.0, 0.0], [40.0, 40.0], Some(outer)));
    add(world, own, tip("own"));
    let mute = spawn(world, rect([120.0, 0.0], [40.0, 40.0], Some(outer)));
    add(world, mute, tip(""));
    // A label in a button.
    rig.hovers_after([520.0, 320.0], DELAY, outer);
    assert_eq!(rig.pointer_state().hovered, Some(label));
    rig.hovers_after([580.0, 320.0], NEXT, own);
    // An empty tooltip mutes the panel's for its element.
    for _ in 0..100 {
        assert_eq!(rig.hover([640.0, 320.0]), None);
    }
    assert_eq!(rig.state().source, Some(mute));
}

#[test]
fn a_tooltip_of_the_other_kind_is_passed_over() {
    let mut rig = Rig::new();
    let world = rig.world();
    let top = spawn(world, group([0.0, 0.0], [200.0, 200.0], None));
    add(world, top, tip("sim"));
    let middle = world.spawn_presentation();
    add(world, middle, group([0.0, 0.0], [100.0, 100.0], Some(top)));
    add(world, middle, tip("presentation"));
    let leaf = spawn(world, rect([0.0, 0.0], [40.0, 40.0], Some(middle)));
    let cursor = rig.cursor;
    add(
        rig.world(),
        cursor,
        UiPointerState {
            hovered: Some(leaf),
            ..UiPointerState::default()
        },
    );
    rig.calls = vec![Call::Tooltip];
    let first = rig.rest();
    rig.shows_after(first, DELAY, top);
}

#[test]
fn a_focused_list_shows_its_tooltip() {
    let mut rig = Rig::new();
    let world = rig.world();
    let row = panel(
        world,
        [100.0, 100.0],
        [300.0, 200.0],
        UiLayoutDirection::Column,
        0.0,
        false,
    );
    let list = spawn(
        world,
        UiList {
            items: vec![UiListItem {
                text: "one".into(),
                ..UiListItem::default()
            }],
            group: Some(row),
            ..UiList::default()
        },
    );
    add(world, list, UiFocusable {});
    add(world, list, tip("list"));
    rig.hover(EMPTY);
    let first = rig.key(down());
    assert_eq!(rig.focused(), Some(list));
    rig.shows_after(first, FOCUS, list);
}

// ---- who owns it ----

#[test]
fn the_mouse_then_the_keys_then_the_mouse() {
    let mut rig = Rig::new();
    let (_, [a, b, c]) = rig.buttons();
    rig.hovers_after(A, DELAY, a);
    let first = rig.key(right());
    rig.shows_after(first, NEXT, b);
    // A still mouse never takes over.
    rig.stays_up(100, b);
    assert!(rig.state().by_focus);
    rig.hovers_after(C, NEXT, c);
    assert!(!rig.state().by_focus);
}

#[test]
fn a_held_direction_does_not_take_the_tooltip_back_from_the_mouse() {
    let mut rig = Rig::new();
    let (_, [_, b, c]) = rig.buttons();
    rig.hover(EMPTY);
    let first = rig.key(right());
    rig.shows_after(first, FOCUS, b);
    // Pressed again and held, short of its repeat, while the mouse moves on.
    rig.rest();
    rig.key(left());
    for _ in 0..NEXT + 2 {
        rig.drive(pointer(C), left());
    }
    assert_eq!(rig.source, Some(c));
    assert!(!rig.state().by_focus);
}

#[test]
fn a_focus_the_mouse_moved_is_not_the_keys() {
    let mut rig = Rig::new();
    let (_, [_, b, _]) = rig.buttons();
    rig.hovers_after(B, DELAY, b);
    assert_eq!(rig.focused(), Some(b));
    assert!(!rig.state().by_focus);
}

#[test]
fn a_pad_scroll_under_a_still_mouse_leaves_the_tooltip_with_the_pad() {
    let mut rig = Rig::new();
    let world = rig.world();
    let column = panel(
        world,
        [600.0, 100.0],
        [100.0, 80.0],
        UiLayoutDirection::Column,
        0.0,
        true,
    );
    let items: Vec<EntityId> = (0..6)
        .map(|i| {
            let id = button(world, column, &format!("item {i}"));
            add(world, id, rect([0.0, 0.0], [100.0, 40.0], Some(column)));
            id
        })
        .collect();
    let at = [650.0, 120.0];
    rig.hovers_after(at, DELAY, items[0]);
    for (i, &item) in items.iter().enumerate().take(5).skip(1) {
        rig.key(down());
        rig.rest();
        assert_eq!(rig.focused(), Some(item));
        assert!(rig.state().by_focus, "press {i}");
        assert_eq!(rig.state().source, Some(item));
    }
    assert_ne!(rig.pointer_state().hovered, rig.focused());
    for _ in 0..NEXT {
        rig.rest();
    }
    rig.stays_up(60, items[4]);
}

#[test]
fn a_game_writing_the_focus_changes_no_owner() {
    let mut rig = Rig::new();
    let (_, [a, _, c]) = rig.buttons();
    rig.hovers_after(A, DELAY, a);
    rig.set_focused(c);
    rig.stays_up(100, a);

    // A pad player follows the write, with `focus_delay` when nothing was up.
    let mut rig = Rig::new();
    let (_, [_, b, c]) = rig.buttons();
    rig.hover(EMPTY);
    rig.key(right());
    rig.rest();
    rig.set_focused(c);
    let first = rig.rest();
    rig.shows_after(first, FOCUS, c);
    rig.set_focused(b);
    let first = rig.rest();
    rig.shows_after(first, NEXT, b);
}

#[test]
fn a_game_may_give_a_new_menu_to_the_keys() {
    let mut rig = Rig::new();
    let (_, [a, ..]) = rig.buttons();
    let cursor = rig.cursor;
    add(
        rig.world(),
        cursor,
        UiTooltipState {
            by_focus: true,
            ..UiTooltipState::default()
        },
    );
    let first = rig.hover(EMPTY);
    rig.shows_after(first, FOCUS, a);
}

#[test]
fn a_menu_opening_under_no_input_is_not_the_keys() {
    let mut rig = Rig::new();
    rig.buttons();
    rig.stays_down(100);
    assert!(rig.focused().is_some());
    assert!(!rig.state().by_focus);
}

#[test]
fn a_direction_at_an_edge_hands_the_tooltip_to_the_keys() {
    let mut rig = Rig::new();
    let (_, [_, b, _]) = rig.buttons();
    rig.hovers_after(B, DELAY, b);
    assert_eq!(rig.hover(EMPTY), None);
    let first = rig.key(up());
    assert_eq!(rig.focused(), Some(b));
    rig.shows_after(first, NEXT, b);
}

#[test]
fn a_stick_with_no_live_panel_takes_nothing_from_the_mouse() {
    let mut rig = Rig::new();
    let hud = spawn(rig.world(), rect([500.0, 500.0], [40.0, 40.0], None));
    add(rig.world(), hud, tip("hud"));
    rig.hovers_after([520.0, 520.0], DELAY, hud);
    let stick = UiFocusNav {
        stick: [1.0, 0.0],
        ..UiFocusNav::default()
    };
    for nav in [stick, activate()] {
        assert_eq!(rig.key(nav), Some(hud));
        rig.stays_up(10, hud);
        assert!(!rig.state().by_focus);
    }
}

#[test]
fn a_change_of_owner_on_one_element_changes_nothing() {
    // While waiting: the mouse's wait goes on.
    let mut rig = Rig::new();
    let (_, [a, ..]) = rig.buttons();
    let mut seen = rig.hover(A);
    for _ in 1..10 {
        seen = rig.rest();
    }
    assert_eq!(seen, None);
    rig.key(up());
    assert!(rig.state().by_focus);
    // Ten calls and the key's so far: up on the call `DELAY` after the arrival.
    for _ in 11..DELAY {
        assert_eq!(rig.rest(), None);
    }
    assert_eq!(rig.rest(), Some(a));
    // While shown.
    rig.key(up());
    rig.stays_up(100, a);
    // Dismissed: stays so.
    assert_eq!(rig.step(tap(A)), None);
    rig.key(up());
    rig.stays_down(100);
}

// ---- interrupts ----

#[test]
fn a_tap_inside_one_tick_hides_until_the_element_changes() {
    let mut rig = Rig::new();
    let (_, [a, ..]) = rig.buttons();
    rig.hovers_after(A, DELAY, a);
    assert_eq!(rig.step(tap(A)), None);
    rig.stays_down(100);
    // Leaving and coming back is a new arrival, with the window closed by the press.
    assert_eq!(rig.hover(EMPTY), None);
    rig.hovers_after(A, DELAY, a);

    let mut rig = Rig::new();
    rig.buttons();
    assert_eq!(rig.step(tap(A)), None);
    rig.stays_down(100);
}

#[test]
fn a_press_on_the_world_dragged_over_ui_counts_for_the_element() {
    let mut rig = Rig::new();
    rig.buttons();
    rig.step(press(EMPTY));
    rig.step(hold(EMPTY));
    for _ in 0..40 {
        assert_eq!(rig.step(hold(A)), None);
    }
    assert_eq!(rig.step(release(A)), None);
    rig.stays_down(100);
}

#[test]
fn a_release_over_another_element_counts_for_it() {
    let mut rig = Rig::new();
    let (_, [a, _, c]) = rig.buttons();
    rig.hovers_after(A, DELAY, a);
    rig.step(press(A));
    for _ in 0..40 {
        assert_eq!(rig.step(hold(B)), None);
    }
    assert_eq!(rig.step(release(B)), None);
    rig.stays_down(100);
    rig.hovers_after(C, DELAY, c);
}

#[test]
fn a_held_control_has_no_tooltip() {
    let mut rig = Rig::new();
    let (_, [_, _, c]) = rig.buttons();
    let world = rig.world();
    add(
        world,
        c,
        serde_json::from_value::<UiDraggable>(serde_json::json!({ "payload": "c" })).unwrap(),
    );
    let slider = spawn(world, group([500.0, 500.0], [200.0, 24.0], None));
    add(world, slider, UiValue::default());
    add(world, slider, UiSlider::default());
    add(world, slider, tip("slider"));
    let stepper = spawn(world, rect([500.0, 600.0], [40.0, 24.0], None));
    add(
        world,
        stepper,
        UiValueStep {
            target: slider,
            steps: 1,
            big: false,
        },
    );
    add(world, stepper, tip("plus"));
    let bar = scroller(world, [800.0, 500.0]);
    add(world, bar, UiScrollBar::default());

    type Holds = fn(&UiPointerState) -> bool;
    let cases: [(EntityId, [f32; 2], Holds); 4] = [
        (slider, [600.0, 512.0], |s| s.grabbed_slider.is_some()),
        (stepper, [520.0, 612.0], |s| s.step_button.is_some()),
        (c, C, |s| s.drag_source.is_some()),
        (bar, [898.0, 510.0], |s| s.thumb_grab.is_some()),
    ];
    for (element, at, holds) in cases {
        rig.hover(EMPTY);
        for _ in 0..2 * DELAY {
            rig.hover(at);
        }
        assert_eq!(rig.source, Some(element), "hovered at {at:?}");
        assert_eq!(rig.step(press(at)), None);
        for _ in 0..60 {
            assert_eq!(rig.step(hold(at)), None);
            assert!(holds(&rig.pointer_state()), "nothing held at {at:?}");
        }
        rig.step(release(at));
        rig.stays_down(60);
    }
}

#[test]
fn a_wheel_the_ui_takes_restarts_the_wait() {
    let mut rig = Rig::new();
    let list = scroller(rig.world(), [600.0, 300.0]);
    let at = [650.0, 320.0];
    rig.hovers_after(at, DELAY, list);
    // Scrolling, then at the end it is scrolled to.
    for notches in [-1.0, -10.0, -1.0] {
        let result = rig.step(wheel(at, notches));
        rig.shows_after(result, DELAY, list);
        assert!(!rig.state().by_focus);
    }

    // A game's own scroll is no interrupt.
    assert_ne!(ui_scroll_by(rig.world(), list, -40.0), 0.0);
    rig.stays_up(10, list);

    // A value the wheel steps.
    let world = rig.world();
    let value = spawn(world, group([500.0, 700.0], [200.0, 24.0], None));
    add(
        world,
        value,
        UiValue {
            wheel_steps: 1,
            ..UiValue::default()
        },
    );
    add(world, value, tip("value"));
    spawn(world, rect([0.0, 0.0], [40.0, 24.0], Some(value)));
    let at = [520.0, 712.0];
    rig.hover(EMPTY);
    for _ in 0..DELAY {
        rig.hover(EMPTY);
    }
    rig.hovers_after(at, DELAY, value);
    let result = rig.step(wheel(at, 1.0));
    rig.shows_after(result, DELAY, value);
}

#[test]
fn a_wheel_nothing_takes_is_no_interrupt() {
    let mut rig = Rig::new();
    let (_, [a, ..]) = rig.buttons();
    rig.hovers_after(A, DELAY, a);
    assert_eq!(rig.step(wheel(A, -1.0)), Some(a));
}

// ---- what keeps it ----

#[test]
fn a_value_change_activate_and_new_text_keep_it() {
    let mut rig = Rig::new();
    let world = rig.world();
    let column = panel(
        world,
        [100.0, 100.0],
        [200.0, 100.0],
        UiLayoutDirection::Column,
        0.0,
        false,
    );
    let slider = spawn(world, group([0.0, 0.0], [200.0, 24.0], Some(column)));
    add(world, slider, UiValue::default());
    add(world, slider, UiSlider::default());
    add(world, slider, UiFocusable {});
    add(world, slider, tip("volume"));
    rig.hover(EMPTY);
    let first = rig.key(up());
    rig.shows_after(first, FOCUS, slider);

    assert_eq!(rig.key(right()), Some(slider));
    assert_eq!(
        rig.world().get::<UiValue>(slider).unwrap().unwrap().value,
        1.0
    );
    rig.stays_up(5, slider);
    assert_eq!(rig.key(activate()), Some(slider));
    rig.stays_up(5, slider);

    let before = rig.state();
    rig.set_text(slider, "volume 1");
    rig.stays_up(5, slider);
    assert_eq!(rig.state(), before);
}

#[test]
fn a_disabled_control_has_a_tooltip() {
    let mut rig = Rig::new();
    let world = rig.world();
    let slider = spawn(world, group([500.0, 500.0], [200.0, 24.0], None));
    add(
        world,
        slider,
        UiValue {
            enabled: false,
            ..UiValue::default()
        },
    );
    add(world, slider, UiSlider::default());
    add(world, slider, tip("locked"));
    rig.hovers_after([600.0, 512.0], DELAY, slider);
}

// ---- what takes it away ----

#[test]
fn text_going_empty_takes_it_down_and_the_wait_keeps_its_tick() {
    let mut rig = Rig::new();
    let (_, [a, ..]) = rig.buttons();
    rig.hovers_after(A, DELAY, a);
    let due = rig.state().due;
    rig.set_text(a, "");
    rig.stays_down(10);
    assert_eq!(rig.state().due, due);
    rig.set_text(a, "back");
    assert_eq!(rig.rest(), Some(a));

    // Emptied before the wait ends and back after it.
    let mut rig = Rig::new();
    let (_, [a, ..]) = rig.buttons();
    rig.hover(A);
    rig.set_text(a, "");
    rig.stays_down(DELAY + 10);
    rig.set_text(a, "back");
    assert_eq!(rig.rest(), Some(a));

    // Emptied and back before it ends.
    let mut rig = Rig::new();
    let (_, [a, ..]) = rig.buttons();
    let first = rig.hover(A);
    rig.set_text(a, "");
    rig.rest();
    rig.set_text(a, "back");
    let next = rig.rest();
    assert_eq!((first, next), (None, None));
    for _ in 3..DELAY {
        assert_eq!(rig.rest(), None);
    }
    assert_eq!(rig.rest(), Some(a));
}

#[test]
fn a_key_in_no_locale_shows_nothing() {
    let mut rig = Rig::new();
    let (_, [a, ..]) = rig.buttons();
    // What `localize_text` writes for a key no locale has.
    let missing = UiTooltip {
        key: Some("gone".into()),
        resolved: Some(String::new()),
        ..tip("authored")
    };
    add(rig.world(), a, missing);
    rig.hover(A);
    rig.stays_down(2 * DELAY);
    rig.world()
        .get_mut::<UiTooltip>(a)
        .unwrap()
        .unwrap()
        .resolved = Some("there".into());
    assert_eq!(rig.rest(), Some(a));
}

#[test]
fn a_source_that_goes_away_takes_its_tooltip() {
    type Gone = fn(&mut World, EntityId, EntityId);
    let cases: [(&str, Gone); 4] = [
        ("despawned", |world, _, item| world.despawn(item).unwrap()),
        ("hidden", |world, _, item| {
            world.get_mut::<UiRect>(item).unwrap().unwrap().visible = false;
        }),
        ("in a hidden group", |world, row, _| {
            world.get_mut::<UiGroup>(row).unwrap().unwrap().visible = false;
        }),
        ("without the component", |world, _, item| {
            world.remove::<UiTooltip>(item).unwrap();
        }),
    ];
    for (what, gone) in cases {
        let mut rig = Rig::new();
        let (row, [a, ..]) = rig.buttons();
        rig.hovers_after(A, DELAY, a);
        // The input steps have stopped, so the hover still names it.
        rig.calls = vec![Call::Tooltip];
        gone(rig.world(), row, a);
        let result = rig.drive(pointer(A), UiFocusNav::default());
        assert_eq!((result.source, result.changed), (None, true), "{what}");
        rig.stays_down(10);
    }
}

#[test]
fn a_hidden_list_or_radial_takes_its_tooltip() {
    // Looked at by the mouse, the input steps stopped so the hover still names it.
    let mut rig = Rig::new();
    let list = spawn(rig.world(), UiList::default());
    let radial = spawn(
        rig.world(),
        serde_json::from_value::<UiRadial>(serde_json::json!({})).unwrap(),
    );
    add(rig.world(), list, tip("list"));
    add(rig.world(), radial, tip("radial"));
    rig.calls = vec![Call::Tooltip];
    let cursor = rig.cursor;
    for element in [list, radial] {
        let hover = UiPointerState {
            hovered: Some(element),
            ..UiPointerState::default()
        };
        add(rig.world(), cursor, hover);
        for _ in 0..2 * DELAY {
            rig.rest();
        }
        assert_eq!(rig.source, Some(element));
        let world = rig.world();
        if element == list {
            world.get_mut::<UiList>(list).unwrap().unwrap().visible = false;
        } else {
            world.get_mut::<UiRadial>(radial).unwrap().unwrap().visible = false;
        }
        let result = rig.drive(pointer(EMPTY), UiFocusNav::default());
        assert_eq!((result.source, result.changed), (None, true));
        rig.stays_down(10);
    }

    // Focused by the keys, the focus step still running.
    let mut rig = Rig::new();
    let world = rig.world();
    let column = panel(
        world,
        [100.0, 100.0],
        [300.0, 200.0],
        UiLayoutDirection::Column,
        0.0,
        false,
    );
    let list = spawn(
        world,
        UiList {
            items: vec![UiListItem {
                text: "one".into(),
                ..UiListItem::default()
            }],
            group: Some(column),
            ..UiList::default()
        },
    );
    add(world, list, UiFocusable {});
    add(world, list, tip("list"));
    rig.hover(EMPTY);
    let first = rig.key(down());
    assert_eq!(rig.focused(), Some(list));
    rig.shows_after(first, FOCUS, list);
    rig.world()
        .get_mut::<UiList>(list)
        .unwrap()
        .unwrap()
        .visible = false;
    rig.stays_down(10);
    assert!(rig.state().by_focus);
}

#[test]
fn removing_the_view_resets_the_state() {
    let mut rig = Rig::new();
    let (_, [a, ..]) = rig.buttons();
    rig.hovers_after(A, DELAY, a);
    let cursor = rig.cursor;
    rig.world().remove::<UiTooltipView>(cursor).unwrap();
    let result = rig.drive(pointer(A), UiFocusNav::default());
    assert_eq!((result.source, result.changed), (None, true));
    assert_eq!(rig.state(), UiTooltipState::default());
    let result = rig.drive(pointer(A), UiFocusNav::default());
    assert_eq!((result.source, result.changed), (None, false));
}

#[test]
fn a_clock_that_restarted_does_not_stretch_the_wait() {
    let mut rig = Rig::new();
    let (_, [a, ..]) = rig.buttons();
    rig.tick = 100_000;
    rig.hover(A);
    rig.tick = 0;
    let first = rig.rest();
    rig.shows_after(first, FOCUS, a);
}

// ---- call orders and stopped steps ----

const ORDERS: [[Call; 3]; 6] = [
    [Call::Pointer, Call::Focus, Call::Tooltip],
    [Call::Pointer, Call::Tooltip, Call::Focus],
    [Call::Focus, Call::Pointer, Call::Tooltip],
    [Call::Focus, Call::Tooltip, Call::Pointer],
    [Call::Tooltip, Call::Pointer, Call::Focus],
    [Call::Tooltip, Call::Focus, Call::Pointer],
];

#[test]
fn every_call_order_keeps_the_rules_at_most_one_tick_later() {
    for order in ORDERS {
        let at = |call| order.iter().position(|&c| c == call).unwrap();
        let after_pointer = u64::from(at(Call::Tooltip) < at(Call::Pointer));
        let after_focus = u64::from(at(Call::Tooltip) < at(Call::Focus));

        let mut rig = Rig::new();
        let (_, [a, ..]) = rig.buttons();
        rig.calls = order.to_vec();
        rig.hovers_after(A, DELAY + after_pointer, a);
        let tapped = rig.step(tap(A));
        assert_eq!(tapped, (after_pointer == 1).then_some(a), "{order:?}");
        rig.stays_down(50);

        let mut rig = Rig::new();
        let (_, [_, b, _]) = rig.buttons();
        rig.calls = order.to_vec();
        rig.hover(EMPTY);
        let first = rig.key(right());
        rig.shows_after(first, FOCUS + after_focus, b);
    }
}

#[test]
fn either_input_step_may_never_be_called() {
    let mut rig = Rig::new();
    let (_, [_, b, _]) = rig.buttons();
    rig.calls = vec![Call::Focus, Call::Tooltip];
    rig.rest();
    let first = rig.key(right());
    rig.shows_after(first, FOCUS, b);

    let mut rig = Rig::new();
    let (_, [a, ..]) = rig.buttons();
    rig.calls = vec![Call::Pointer, Call::Tooltip];
    rig.hovers_after(A, DELAY, a);
    rig.step(tap(A));
    rig.stays_down(50);
}

#[test]
fn a_pointer_step_stopped_mid_press_costs_one_tick() {
    let mut rig = Rig::new();
    let (_, [a, b, _]) = rig.buttons();
    rig.hovers_after(A, DELAY, a);
    rig.step(press(A));
    rig.step(hold(A));
    rig.calls = vec![Call::Focus, Call::Tooltip];
    rig.stays_down(50);
    assert_eq!(rig.state().interrupt, None);
    let first = rig.key(right());
    rig.shows_after(first, FOCUS, b);
}

#[test]
fn a_focus_step_stopped_mid_hold_leaves_the_tooltip_step_running() {
    let mut rig = Rig::new();
    let (_, [_, b, c]) = rig.buttons();
    rig.hover(EMPTY);
    let first = rig.key(right());
    rig.key(right());
    rig.calls = vec![Call::Pointer, Call::Tooltip];
    for _ in 2..FOCUS {
        assert_eq!(rig.rest(), None);
    }
    assert_eq!(first, None);
    assert_eq!(rig.rest(), Some(b));
    rig.hovers_after(C, NEXT, c);
}

#[test]
fn a_tooltip_step_stopped_and_resumed_goes_by_the_clock() {
    let mut rig = Rig::new();
    let (_, [a, ..]) = rig.buttons();
    rig.hover(A);
    rig.calls = vec![Call::Pointer, Call::Focus];
    for _ in 0..100 {
        rig.hover(A);
    }
    rig.calls = IN_ORDER.to_vec();
    assert_eq!(rig.rest(), Some(a));

    let mut rig = Rig::new();
    let (_, [a, ..]) = rig.buttons();
    rig.calls = vec![Call::Pointer, Call::Focus];
    for _ in 0..100 {
        rig.hover(A);
    }
    rig.calls = IN_ORDER.to_vec();
    let first = rig.rest();
    rig.shows_after(first, DELAY, a);
}

// ---- several cursors ----

#[test]
fn two_cursors_each_show_their_own() {
    let mut rig = Rig::new();
    let (_, [a, b, _]) = rig.buttons();
    let world = rig.world();
    let second = spawn(world, view());
    let shown = world.spawn_presentation();
    add(world, shown, rect([500.0, 500.0], [40.0, 40.0], None));
    add(world, shown, tip("presentation"));
    let third = world.spawn_presentation();
    add(world, third, view());

    let mut up = Vec::new();
    for tick in 0..=DELAY {
        rig.hover(A);
        let world = rig.world();
        ui_pointer_step(world, second, pointer(B), now(tick));
        ui_pointer_step(world, third, pointer([520.0, 520.0]), now(tick));
        up = [second, third]
            .map(|cursor| ui_tooltip_step(world, cursor, now(tick)).source)
            .to_vec();
    }
    assert_eq!(rig.source, Some(a));
    assert_eq!(up, [Some(b), Some(shown)]);
}

// ---- hosted: the phase, drawing and determinism ----

/// What the `drive` system does for one cursor.
#[derive(Clone, Copy)]
struct Steps {
    cursor: EntityId,
    at: [f32; 2],
    pointer: bool,
    focus: bool,
    tooltip: bool,
}

impl Steps {
    fn all(cursor: EntityId, at: [f32; 2]) -> Steps {
        Steps {
            cursor,
            at,
            pointer: true,
            focus: true,
            tooltip: true,
        }
    }
}

#[derive(Clone)]
struct Drive {
    cursors: Vec<Steps>,
    hold_clock: bool,
}

fn drive(world: &mut World, ctx: &SystemCtx) {
    let Some(drive) = world.resource::<Drive>().cloned() else {
        return;
    };
    if drive.hold_clock {
        world.resource_mut::<GameClock>().unwrap().hold();
    }
    let at = now(ctx.frame.0);
    for steps in drive.cursors {
        if steps.pointer {
            ui_pointer_step(world, steps.cursor, pointer(steps.at), at);
        }
        if steps.focus {
            ui_focus_step(
                world,
                steps.cursor,
                UiFocusNav::default(),
                TickRate::DEFAULT,
            );
        }
        if steps.tooltip {
            ui_tooltip_step(world, steps.cursor, at);
        }
    }
}

fn hosted_builder(presentation: bool) -> EngineBuilder {
    let builder = Engine::builder().checkpoints(CheckpointConfig { max_slots: 4 });
    if presentation {
        builder.presentation_system("drive", drive)
    } else {
        builder.system("drive", drive)
    }
}

struct Hosted {
    engine: Engine,
    cursor: EntityId,
    element: EntityId,
}

/// A button with a tooltip that shows at once, the mouse on it, stepped by a system.
fn hosted(presentation: bool) -> Hosted {
    let mut engine = hosted_builder(presentation).build().expect("boots");
    engine.load_inline_scene(SCENE).expect("the scene loads");
    let world = engine.world_mut();
    let new = if presentation {
        World::spawn_presentation
    } else {
        World::spawn
    };
    let element = new(world);
    add(world, element, rect([100.0, 100.0], [40.0, 40.0], None));
    add(world, element, tip("a"));
    let cursor = new(world);
    add(world, cursor, instant());
    let mut hosted = Hosted {
        engine,
        cursor,
        element,
    };
    hosted.set(Some(true));
    hosted
}

impl Hosted {
    /// Every step running (`true`), every step stopped (`false`), or no `Drive` at all.
    fn set(&mut self, running: Option<bool>) {
        let world = self.engine.world_mut();
        let Some(running) = running else {
            world.remove_resource::<Drive>();
            return;
        };
        let mut steps = Steps::all(self.cursor, A);
        (steps.pointer, steps.focus, steps.tooltip) = (running, running, running);
        world.insert_resource(Drive {
            cursors: vec![steps],
            hold_clock: false,
        });
    }

    fn tick(&mut self, ticks: usize) -> Option<EntityId> {
        for _ in 0..ticks {
            self.engine.advance_live();
        }
        self.drawn()
    }

    fn drawn(&self) -> Option<EntityId> {
        ui_tooltip_drawn(self.engine.world(), self.cursor)
    }

    fn hash(&mut self) -> u64 {
        self.engine.world_hash().unwrap().as_u64()
    }

    fn shown(&self) -> bool {
        self.engine
            .world()
            .get::<UiTooltipState>(self.cursor)
            .unwrap()
            .is_some_and(|s| s.shown)
    }
}

#[test]
fn a_stopped_step_takes_its_tooltip_off_the_screen() {
    for presentation in [false, true] {
        let mut h = hosted(presentation);
        assert_eq!(h.tick(2), Some(h.element), "presentation {presentation}");
        h.set(Some(false));
        assert_eq!(h.tick(1), None);
        let still = h.hash();
        assert_eq!(h.tick(5), None);
        assert!(h.shown(), "the state stands");
        assert_eq!(h.hash(), still);
        h.set(Some(true));
        assert_eq!(h.tick(1), Some(h.element));
    }
}

#[test]
fn a_tooltip_stays_while_only_an_input_step_stops() {
    let mut h = hosted(false);
    h.tick(2);
    h.engine
        .world_mut()
        .resource_mut::<Drive>()
        .unwrap()
        .cursors[0]
        .pointer = false;
    assert_eq!(h.tick(10), Some(h.element));
}

#[test]
fn a_paused_or_stepped_sim_and_a_held_clock_keep_the_tooltip() {
    let mut h = hosted(false);
    h.tick(2);
    h.engine.execute(Command::SimPause).unwrap();
    assert_eq!(h.tick(5), Some(h.element), "paused");
    for _ in 0..3 {
        h.engine
            .execute(Command::SimStep(SimStepParams {
                ticks: 1,
                hash: false,
            }))
            .unwrap();
        assert_eq!(h.drawn(), Some(h.element), "single-stepped");
    }
    h.engine.execute(Command::SimResume).unwrap();
    h.engine
        .world_mut()
        .resource_mut::<Drive>()
        .unwrap()
        .hold_clock = true;
    assert_eq!(h.tick(10), Some(h.element), "held");
}

#[test]
fn each_cursor_goes_off_the_screen_on_its_own() {
    let mut h = hosted(false);
    let second = spawn(h.engine.world_mut(), instant());
    h.engine
        .world_mut()
        .resource_mut::<Drive>()
        .unwrap()
        .cursors
        .push(Steps::all(second, A));
    h.tick(2);
    assert_eq!(ui_tooltip_drawn(h.engine.world(), second), Some(h.element));
    h.engine
        .world_mut()
        .resource_mut::<Drive>()
        .unwrap()
        .cursors[1]
        .tooltip = false;
    assert_eq!(h.tick(1), Some(h.element));
    assert_eq!(ui_tooltip_drawn(h.engine.world(), second), None);
}

#[test]
fn a_restored_snapshot_draws_until_a_tick_and_then_only_if_stepped() {
    for stopped in [false, true] {
        let mut first = hosted(false);
        first.tick(2);
        if stopped {
            first.set(Some(false));
            assert_eq!(first.tick(2), None);
        }
        let snapshot = match first.engine.execute(Command::EngineSnapshot).unwrap().body {
            ResponseBody::Snapshot { snapshot } => snapshot,
            other => panic!("expected a snapshot, got {other:?}"),
        };
        let mut restored = hosted_builder(false).build().expect("boots");
        restored
            .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
            .expect("restores");
        let mut h = Hosted {
            engine: restored,
            ..first
        };
        assert_eq!(h.drawn(), Some(h.element), "stopped: {stopped}");
        assert_eq!(h.tick(1), None, "stopped: {stopped}");
        h.set(Some(true));
        assert_eq!(h.tick(1), Some(h.element));
    }
}

#[test]
fn a_restored_checkpoint_draws_until_a_tick_and_then_only_if_stepped() {
    let named = || CheckpointNameParams { name: "tip".into() };
    for stopped in [false, true] {
        let mut h = hosted(false);
        h.tick(2);
        if stopped {
            h.set(Some(false));
            assert_eq!(h.tick(2), None);
        }
        h.engine
            .execute(Command::CheckpointCapture(named()))
            .expect("captures");
        h.set(Some(false));
        h.tick(3);
        h.engine
            .execute(Command::CheckpointRestore(named()))
            .expect("restores");
        h.set(None);
        assert_eq!(h.drawn(), Some(h.element), "stopped: {stopped}");
        assert_eq!(h.tick(1), None, "stopped: {stopped}");
        h.set(Some(true));
        assert_eq!(h.tick(1), Some(h.element));
    }
}

#[test]
fn an_authored_shown_state_draws_without_a_step() {
    let scene = "\
format: 1
entities:
  - name: button
    components:
      UiRect: {}
      UiTooltip:
        text: Map
  - name: cursor
    components:
      UiTooltipView: {}
      UiTooltipState:
        source:
          index: 0
          generation: 0
        shown: true
";
    let mut engine = Engine::builder().build().expect("boots");
    engine.load_inline_scene(scene).expect("the scene loads");
    let element = engine
        .world_mut()
        .query_ids::<(&UiTooltip,)>()
        .map(|(id, _)| id)
        .next()
        .unwrap();
    let cursor = engine
        .world_mut()
        .query_ids::<(&UiTooltipView,)>()
        .map(|(id, _)| id)
        .next()
        .unwrap();
    for _ in 0..4 {
        assert_eq!(ui_tooltip_drawn(engine.world(), cursor), Some(element));
        engine.advance_live();
    }
}

struct Cursor(EntityId);

fn step_the_presentation_cursor(world: &mut World, ctx: &SystemCtx) {
    let cursor = world.resource::<Cursor>().unwrap().0;
    assert_eq!(
        ui_tooltip_step(world, cursor, now(ctx.frame.0)),
        UiTooltipResult::default()
    );
}

#[test]
fn a_presentation_cursor_stepped_from_the_sim_reports_l1627_once() {
    let mut engine = Engine::builder()
        .system("step", step_the_presentation_cursor)
        .build()
        .expect("boots");
    engine.load_inline_scene(SCENE).expect("the scene loads");
    let cursor = engine.world_mut().spawn_presentation();
    add(engine.world_mut(), cursor, instant());
    engine.world_mut().insert_resource(Cursor(cursor));
    engine.advance_live();
    engine.advance_live();
    let reported: Vec<&str> = engine
        .world()
        .resource::<Diagnostics>()
        .unwrap()
        .reported(code::UI_POINTER_PHASE)
        .collect();
    assert_eq!(reported, ["ui_tooltip_step"]);
    assert!(!engine.world().has::<UiTooltipState>(cursor));
}

/// The mouse by frame: on A until 50, away until 53, on B until 120 with a tap at 80, then C.
fn script(world: &mut World, ctx: &SystemCtx) {
    let cursor = world.resource::<Cursor>().unwrap().0;
    let frame = ctx.frame.0;
    let mouse = match frame {
        0..50 => pointer(A),
        50..53 => pointer(EMPTY),
        80 => tap(B),
        53..120 => pointer(B),
        _ => pointer(C),
    };
    ui_pointer_step(world, cursor, mouse, now(frame));
    ui_tooltip_step(world, cursor, now(frame));
}

fn scripted_bare() -> Engine {
    let mut engine = Engine::builder()
        .system("script", script)
        .build()
        .expect("boots");
    engine.load_inline_scene(SCENE).expect("the scene loads");
    engine
}

fn scripted(with_view: bool) -> Engine {
    let mut engine = scripted_bare();
    let world = engine.world_mut();
    for (x, text) in [(100.0, "a"), (200.0, "b"), (300.0, "c")] {
        let id = spawn(world, rect([x, 100.0], [40.0, 40.0], None));
        add(world, id, tip(text));
    }
    let cursor = spawn(world, UiFocus::default());
    if with_view {
        add(world, cursor, view());
    }
    world.insert_resource(Cursor(cursor));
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
fn an_idle_tooltip_moves_the_hash_only_when_it_shows() {
    // Waiting, then shown, then dismissed, then past the window: the mouse still for 200 ticks.
    let mut h = hosted(false);
    add(h.engine.world_mut(), h.cursor, view());
    h.tick(1);
    let mut hashes = vec![h.hash()];
    for _ in 0..200 {
        h.tick(1);
        hashes.push(h.hash());
    }
    let moved: Vec<usize> = (1..hashes.len())
        .filter(|&i| hashes[i] != hashes[i - 1])
        .collect();
    assert_eq!(moved, [DELAY as usize], "the tick the tooltip shows");

    // Past the window of a tooltip that went away.
    let mouse = |h: &mut Hosted, at| {
        let drive = h.engine.world_mut().resource_mut::<Drive>().unwrap();
        drive.cursors[0].at = at;
    };
    let idles = |h: &mut Hosted, what: &str| {
        h.tick(1);
        let still = h.hash();
        for i in 0..200 {
            h.tick(1);
            assert_eq!(h.hash(), still, "{what}: tick {i}");
        }
    };
    mouse(&mut h, EMPTY);
    idles(&mut h, "past the window");

    // Dismissed by a press.
    mouse(&mut h, A);
    h.tick(DELAY as usize + 1);
    assert!(h.shown());
    // Both steps: the system's pointer step would take the press back before the tooltip step.
    ui_pointer_step(h.engine.world_mut(), h.cursor, tap(A), now(0));
    ui_tooltip_step(h.engine.world_mut(), h.cursor, now(0));
    idles(&mut h, "dismissed");
    assert!(!h.shown());
}

#[test]
fn a_script_replays_on_any_thread_count() {
    let whole = par::with_threads(1, || trace(&mut scripted(true), 180));
    assert_eq!(
        whole,
        par::with_threads(1, || trace(&mut scripted(true), 180))
    );
    assert_eq!(
        whole,
        par::with_threads(8, || trace(&mut scripted(true), 180))
    );
}

#[test]
fn a_restore_mid_wait_while_shown_or_inside_the_window_continues() {
    let whole = trace(&mut scripted(true), 180);
    // 15 is mid-wait on A, 40 has it up, 52 is inside the window.
    for split in [15, 40, 52] {
        let mut first = scripted(true);
        assert_eq!(trace(&mut first, split), whole[..split]);
        let cursor = first.world().resource::<Cursor>().unwrap().0;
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
fn a_session_without_a_view_never_gets_a_state() {
    let mut engine = scripted(false);
    for _ in 0..180 {
        engine.advance_live();
        assert_eq!(engine.world().component_count::<UiTooltipState>(), 0);
    }
}

// ---- random play against a model ----

/// The rules as past events: what the source is and since when, and what has happened since.
#[derive(Default)]
struct Model {
    source: Option<EntityId>,
    /// The tick the current wait is counted from, and its length.
    from: u64,
    wait: u64,
    /// A press since the source arrived.
    pressed: bool,
    /// The last tick a tooltip was up.
    last_up: Option<u64>,
    /// The last tick the tooltip step took a press or a scroll.
    last_interrupt: Option<u64>,
    by_focus: bool,
    /// What the last pointer call saw, not yet taken: `true` is a press, `false` a scroll.
    interrupt: Option<bool>,
}

impl Model {
    /// The tooltip step's call at `tick`: what is up.
    fn step(
        &mut self,
        tick: u64,
        found: Option<EntityId>,
        has_content: bool,
        delays: [u64; 3],
    ) -> Option<EntityId> {
        let [delay, focus, next] = delays;
        let full = if self.by_focus { focus } else { delay };
        let interrupt = self.interrupt.take();
        if found != self.source {
            // A tooltip that was up last tick, or went away within the full wait with no press
            // or scroll since.
            let short = self.last_up.is_some_and(|last| {
                tick - (last + 1) <= full && self.last_interrupt.is_none_or(|at| at <= last)
            });
            self.source = found;
            (self.from, self.wait) = (tick, if short { next } else { full });
            self.pressed = false;
        }
        match interrupt {
            Some(true) => self.pressed = true,
            Some(false) => (self.from, self.wait) = (tick, full),
            None => {}
        }
        if interrupt.is_some() {
            self.last_interrupt = Some(tick);
        }
        let up = self
            .source
            .filter(|_| !self.pressed && tick >= self.from + self.wait && has_content);
        if up.is_some() {
            self.last_up = Some(tick);
        }
        up
    }
}

/// The nested layout the random play runs over.
struct Arena {
    world: World,
    cursors: [EntityId; 2],
    /// Every element, with the groups above it, nearest first.
    elements: Vec<(EntityId, Vec<EntityId>)>,
    with_tooltip: Vec<EntityId>,
    items: Vec<EntityId>,
    spots: Vec<[f32; 2]>,
    /// The test's own record of what each tooltip holds, and of the panels.
    content: BTreeMap<EntityId, Held>,
    panels: [Panel; 3],
}

#[derive(Clone, Copy)]
enum Held {
    Text(bool),
    Panel(usize),
}

/// One of the panels the arena's tooltips name: `id` is refused while dead or visible.
#[derive(Clone, Copy)]
struct Panel {
    id: EntityId,
    alive: bool,
    visible: bool,
}

fn arena(view: UiTooltipView) -> Arena {
    let mut world = World::new();
    let w = &mut world;
    let row = panel(
        w,
        [100.0, 100.0],
        [300.0, 40.0],
        UiLayoutDirection::Row,
        60.0,
        false,
    );
    add(w, row, tip("row"));
    let a = button(w, row, "a");
    let b = button(w, row, "");
    let c = spawn(w, rect([0.0, 0.0], [40.0, 40.0], Some(row)));
    add(w, c, UiFocusable {});

    let second = panel(
        w,
        [100.0, 300.0],
        [300.0, 40.0],
        UiLayoutDirection::Row,
        60.0,
        false,
    );
    let d = spawn(w, group([0.0, 0.0], [80.0, 40.0], Some(second)));
    add(w, d, UiFocusable {});
    add(w, d, tip("d"));
    let label = spawn(w, rect([0.0, 0.0], [40.0, 40.0], Some(d)));
    let e = button(w, second, "e");

    let list = scroller(w, [600.0, 100.0]);
    let rows: Vec<EntityId> = w
        .query_ids::<(&UiRect,)>()
        .filter(|(_, (rect,))| rect.group == Some(list))
        .map(|(id, _)| id)
        .collect();
    let cursors = [(); 2].map(|()| {
        let cursor = spawn(w, UiFocus::default());
        add(w, cursor, view.clone());
        cursor
    });
    let panels = [(); 3].map(|()| Panel {
        id: hidden_panel(w),
        alive: true,
        visible: false,
    });
    // `a` and `d` share a panel; `e` and the list have their own.
    let content = BTreeMap::from([
        (row, Held::Text(true)),
        (a, Held::Panel(0)),
        (b, Held::Text(false)),
        (d, Held::Panel(0)),
        (e, Held::Panel(1)),
        (list, Held::Panel(2)),
    ]);
    for (&id, &held) in &content {
        if let Held::Panel(i) = held {
            add(w, id, paneled(panels[i].id));
        }
    }
    let mut arena = Arena {
        world,
        cursors,
        elements: vec![
            (row, vec![]),
            (a, vec![row]),
            (b, vec![row]),
            (c, vec![row]),
            (second, vec![]),
            (d, vec![second]),
            (label, vec![d, second]),
            (e, vec![second]),
            (list, vec![]),
        ],
        with_tooltip: vec![row, a, b, d, e, list],
        items: vec![a, b, c, d, e],
        spots: vec![
            A,
            B,
            C,
            [170.0, 120.0],
            [120.0, 320.0],
            [170.0, 320.0],
            [260.0, 320.0],
            [650.0, 120.0],
            EMPTY,
        ],
        content,
        panels,
    };
    let rows = rows.into_iter().map(|row| (row, vec![list]));
    arena.elements.extend(rows);
    arena
}

impl Arena {
    fn visible(&mut self, id: EntityId) -> bool {
        match self.world.get::<UiRect>(id).unwrap() {
            Some(rect) => rect.visible,
            None => self.world.get::<UiGroup>(id).unwrap().unwrap().visible,
        }
    }

    fn has_content(&self, id: EntityId) -> bool {
        match self.content[&id] {
            Held::Text(full) => full,
            Held::Panel(i) => self.panels[i].alive && !self.panels[i].visible,
        }
    }

    fn set_held(&mut self, id: EntityId, held: Held) {
        let tooltip = match held {
            Held::Text(full) => tip(if full { "x" } else { "" }),
            Held::Panel(i) => paneled(self.panels[i].id),
        };
        add(&mut self.world, id, tooltip);
        self.content.insert(id, held);
    }

    /// Shows or hides a panel, kills it, or puts a new one in a dead one's place.
    fn change_panel(&mut self, rng: &mut DeterministicRng) {
        let i = rng.gen_range_usize(0..self.panels.len());
        if !self.panels[i].alive {
            self.panels[i] = Panel {
                id: hidden_panel(&mut self.world),
                alive: true,
                visible: false,
            };
            let users: Vec<EntityId> = self
                .content
                .iter()
                .filter(|(_, held)| matches!(held, Held::Panel(at) if *at == i))
                .map(|(&id, _)| id)
                .collect();
            for id in users {
                self.set_held(id, Held::Panel(i));
            }
        } else if rng.gen_range_u32(0..8) == 0 {
            self.world.despawn(self.panels[i].id).unwrap();
            self.panels[i].alive = false;
        } else {
            // Shown now and then, hidden again sooner.
            let visible = rng.gen_range_u32(0..6) == 0;
            let id = self.panels[i].id;
            self.world.get_mut::<UiGroup>(id).unwrap().unwrap().visible = visible;
            self.panels[i].visible = visible;
        }
    }

    fn set_visible(&mut self, id: EntityId, visible: bool) {
        if let Some(rect) = self.world.get_mut::<UiRect>(id).unwrap() {
            rect.visible = visible;
        } else {
            self.world.get_mut::<UiGroup>(id).unwrap().unwrap().visible = visible;
        }
    }

    /// The element whose tooltip an element looked at leads to.
    fn candidate(&mut self, start: Option<EntityId>) -> Option<EntityId> {
        let start = start?;
        let above = self
            .elements
            .iter()
            .find(|(id, _)| *id == start)
            .map(|(_, above)| above.clone())?;
        let chain: Vec<EntityId> = std::iter::once(start).chain(above).collect();
        if !chain.iter().all(|&id| self.visible(id)) {
            return None;
        }
        chain.into_iter().find(|id| self.with_tooltip.contains(id))
    }
}

/// One cursor of the random play: its own input, and the model of its tooltip.
struct Player {
    cursor: EntityId,
    model: Model,
    spot: [f32; 2],
    down: bool,
    hovered: Option<EntityId>,
    steered: bool,
    before: Option<EntityId>,
    /// The panel the model has up for this cursor.
    panel: Option<EntityId>,
    mouse: UiPointer,
    nav: UiFocusNav,
    input: bool,
}

impl Player {
    fn roll(&mut self, rng: &mut DeterministicRng, arena: &mut Arena) {
        if rng.gen_range_u32(0..6) == 0 {
            self.spot = arena.spots[rng.gen_range_usize(0..arena.spots.len())];
        }
        let pressed = !self.down && rng.gen_range_u32(0..25) == 0;
        let released = (pressed && rng.gen_range_u32(0..2) == 0)
            || (self.down && rng.gen_range_u32(0..3) == 0);
        self.down = (self.down || pressed) && !released;
        let notches = if rng.gen_range_u32(0..25) == 0 {
            if rng.gen_range_u32(0..2) == 0 {
                1.0
            } else {
                -1.0
            }
        } else {
            0.0
        };
        self.mouse = UiPointer {
            pressed,
            held: self.down,
            released,
            wheel: [0.0, notches],
            ..pointer(self.spot)
        };
        // Every direction is a tap, so each one fires.
        let mut nav = UiFocusNav::default();
        let roll = rng.gen_range_u32(0..30);
        let direction = !self.steered && roll < 3;
        match roll {
            0 if direction => nav.up = true,
            1 if direction => nav.right = true,
            2 if direction => nav.left = true,
            3 => nav.next_group = true,
            4 => nav.prev_group = true,
            5 => nav.activate = true,
            _ => {}
        }
        self.nav = nav;
        self.steered = direction;
        self.input = direction || (3..6).contains(&roll);

        if rng.gen_range_u32(0..25) == 0 {
            let item = arena.items[rng.gen_range_usize(0..arena.items.len())];
            if let Some(focus) = arena.world.get_mut::<UiFocusState>(self.cursor).unwrap() {
                focus.focused = Some(item);
            }
        }
    }
}

fn play(seed: u64) -> (u64, u64, u64) {
    let mut rng = DeterministicRng::new(seed);
    let seconds = [[0.1, 0.2, 0.05], [0.2, 0.1, 0.0], [0.0, 0.1, 0.05]][rng.gen_range_usize(0..3)];
    let delays = seconds.map(|s: f32| (f64::from(s) * 60.0).round() as u64);
    let mut arena = arena(UiTooltipView {
        delay: seconds[0],
        focus_delay: seconds[1],
        next_delay: seconds[2],
        ..UiTooltipView::default()
    });
    let order = ORDERS[rng.gen_range_usize(0..ORDERS.len())];
    let mut players = arena.cursors.map(|cursor| Player {
        cursor,
        model: Model::default(),
        spot: EMPTY,
        down: false,
        hovered: None,
        steered: false,
        before: None,
        panel: None,
        mouse: pointer(EMPTY),
        nav: UiFocusNav::default(),
        input: false,
    });
    let (mut shows, mut panel_shows, mut taken) = (0, 0, 0);
    for tick in 0..80 {
        for player in &mut players {
            player.roll(&mut rng, &mut arena);
        }
        if rng.gen_range_u32(0..20) == 0 {
            let id = arena.with_tooltip[rng.gen_range_usize(0..arena.with_tooltip.len())];
            let held = match rng.gen_range_u32(0..6) {
                0 => Held::Text(false),
                1 | 2 => Held::Text(true),
                _ => Held::Panel(rng.gen_range_usize(0..arena.panels.len())),
            };
            arena.set_held(id, held);
        }
        if rng.gen_range_u32(0..20) == 0 {
            arena.change_panel(&mut rng);
        }
        if rng.gen_range_u32(0..12) == 0 {
            let id = arena.elements[rng.gen_range_usize(0..arena.elements.len())].0;
            // Hidden now and then, shown again sooner.
            let visible = rng.gen_range_u32(0..4) != 0;
            arena.set_visible(id, visible);
        }

        let first = rng.gen_range_usize(0..2);
        for at in [first, 1 - first] {
            for call in order {
                let context = format!("seed {seed} tick {tick} order {order:?} cursor {at}");
                let player = &mut players[at];
                let cursor = player.cursor;
                let model = &mut player.model;
                match call {
                    Call::Pointer => {
                        let mouse = player.mouse;
                        let result = ui_pointer_step(&mut arena.world, cursor, mouse, now(tick));
                        let used = mouse.pressed || mouse.held || mouse.released;
                        model.interrupt = if used {
                            Some(true)
                        } else {
                            result.wheel_consumed.then_some(false)
                        };
                        if result.hovered != player.hovered || used || result.wheel_consumed {
                            model.by_focus = false;
                        }
                        player.hovered = result.hovered;
                    }
                    Call::Focus => {
                        ui_focus_step(&mut arena.world, cursor, player.nav, TickRate::DEFAULT);
                        let focused = arena
                            .world
                            .get::<UiFocusState>(cursor)
                            .unwrap()
                            .and_then(|s| s.focused);
                        if player.input && focused.is_some() {
                            model.by_focus = true;
                        }
                    }
                    Call::Tooltip => {
                        let start = if model.by_focus {
                            arena
                                .world
                                .get::<UiFocusState>(cursor)
                                .unwrap()
                                .and_then(|s| s.focused)
                        } else {
                            arena
                                .world
                                .get::<UiPointerState>(cursor)
                                .unwrap()
                                .and_then(|s| s.hovered)
                        };
                        let found = arena.candidate(start);
                        let has_content = found.is_some_and(|id| arena.has_content(id));
                        if found != model.source {
                            player.panel = None;
                        }
                        let expected = model.step(tick, found, has_content, delays);
                        let result = ui_tooltip_step(&mut arena.world, cursor, now(tick));
                        let state = arena.world.get::<UiTooltipState>(cursor).unwrap().copied();
                        assert_eq!(
                            (result.source, result.changed),
                            (expected, expected != player.before),
                            "{context}: {state:?}"
                        );
                        let showed = result.changed && expected.is_some();
                        let held = expected.and_then(|id| match arena.content[&id] {
                            Held::Panel(i) => Some(arena.panels[i].id),
                            Held::Text(_) => None,
                        });
                        shows += u64::from(showed);
                        panel_shows += u64::from(showed && held.is_some());
                        player.before = expected;
                        let takes = held.is_some() && player.panel != held;
                        player.panel = held;
                        // The other cursor on that panel stays without one, as after a press.
                        let other = &mut players[1 - at];
                        if takes && other.panel == held {
                            other.model.pressed = true;
                            other.panel = None;
                            taken += 1;
                        }
                        let holders: Vec<EntityId> = arena
                            .world
                            .query_ids::<(&UiTooltipState,)>()
                            .filter(|(_, (s,))| s.shown && s.due.is_some())
                            .filter_map(|(_, (s,))| s.panel)
                            .collect();
                        assert!(
                            holders.len() < 2 || holders[0] != holders[1],
                            "{context}: two hold one panel"
                        );
                    }
                }
            }
        }
    }
    (shows, panel_shows, taken)
}

#[test]
fn random_play_agrees_with_the_model() {
    let (shows, panels, taken) = (0..300).map(play).fold((0, 0, 0), |sum, one| {
        (sum.0 + one.0, sum.1 + one.1, sum.2 + one.2)
    });
    assert!(shows > 1000, "the play shows tooltips: {shows}");
    assert!(panels > 300, "and panels: {panels}");
    assert!(taken > 50, "and takes them from each other: {taken}");
}

// ---- panels ----

impl Rig {
    fn set_tooltip(&mut self, id: EntityId, tooltip: UiTooltip) {
        add(self.world(), id, tooltip);
    }

    /// [`Rig::buttons`], each with a panel of its own.
    fn paneled_buttons(&mut self) -> ([EntityId; 3], [EntityId; 3]) {
        let (_, items) = self.buttons();
        let panels = items.map(|item| {
            let panel = hidden_panel(self.world());
            self.set_tooltip(item, paneled(panel));
            panel
        });
        (items, panels)
    }

    fn set_panel_visible(&mut self, panel: EntityId, visible: bool) {
        self.world()
            .get_mut::<UiGroup>(panel)
            .unwrap()
            .unwrap()
            .visible = visible;
    }

    fn refused(&self) -> usize {
        self.engine
            .world()
            .resource::<Diagnostics>()
            .unwrap()
            .reported(code::UI_TOOLTIP_PANEL_REFUSED)
            .count()
    }
}

#[test]
fn a_panel_waits_keeps_the_window_and_gives_way_like_a_text() {
    let mut rig = Rig::new();
    let ([a, b, c], _) = rig.paneled_buttons();
    rig.hovers_after(A, DELAY, a);
    rig.hovers_after(B, NEXT, b);
    assert_eq!(rig.step(tap(B)), None, "a press");
    rig.stays_down(DELAY + 10);
    // A press closes the window.
    rig.hovers_after(C, DELAY, c);
    assert_eq!(rig.hover(EMPTY), None);
    rig.hovers_after(A, NEXT, a);
    rig.key(right());
    assert_eq!(rig.source, None, "the keys took it to the next button");
    for _ in 0..NEXT {
        rig.rest();
    }
    assert_eq!(rig.source, Some(b));

    let mut rig = Rig::new();
    let world = rig.world();
    let list = scroller(world, [600.0, 100.0]);
    let panel = hidden_panel(world);
    add(world, list, paneled(panel));
    rig.hovers_after([650.0, 120.0], DELAY, list);
    let first = rig.step(wheel([650.0, 120.0], -1.0));
    assert_eq!(first, None, "a wheel the list takes");
    rig.shows_after(first, DELAY, list);
}

#[test]
fn a_stopped_step_takes_its_panel_off_the_screen() {
    let mut h = hosted(false);
    let panel = hidden_panel(h.engine.world_mut());
    add(h.engine.world_mut(), h.element, paneled(panel));
    assert_eq!(h.tick(2), Some(h.element));
    h.set(Some(false));
    assert_eq!(h.tick(1), None);
    h.set(Some(true));
    assert_eq!(h.tick(1), Some(h.element));
}

#[test]
fn a_text_becomes_a_panel_and_back_while_up() {
    let mut rig = Rig::new();
    let (_, [a, ..]) = rig.buttons();
    rig.hovers_after(A, DELAY, a);
    let panel = hidden_panel(rig.world());
    rig.set_tooltip(a, paneled(panel));
    let taken = rig.tick;
    rig.stays_up(5, a);
    assert_eq!(rig.state().panel, Some(panel));
    assert_eq!(rig.state().due, Some(taken), "it took the panel");
    rig.set_tooltip(a, tip("a"));
    rig.stays_up(5, a);
    assert_eq!(rig.state().panel, None);
    assert_eq!(rig.state().due, Some(taken), "it never went down");
}

#[test]
fn two_elements_sharing_a_panel_report_the_second_as_changed() {
    for (view, wait) in [(view(), NEXT), (instant(), 0)] {
        let mut rig = Rig::new();
        let cursor = rig.cursor;
        add(rig.world(), cursor, view);
        let (_, [a, b, _]) = rig.buttons();
        let panel = hidden_panel(rig.world());
        rig.set_tooltip(a, paneled(panel));
        rig.set_tooltip(b, paneled(panel));
        let first = rig.hover(A);
        if wait > 0 {
            rig.shows_after(first, DELAY, a);
        } else {
            assert_eq!(first, Some(a));
        }
        let mut result = rig.drive(pointer(B), UiFocusNav::default());
        for _ in 0..wait {
            assert_eq!(result.source, None);
            result = rig.drive(pointer(B), UiFocusNav::default());
        }
        assert_eq!((result.source, result.changed), (Some(b), true));
    }
}

#[test]
fn a_panel_refused_after_the_wait_takes_it_down_and_coming_back_shows_at_once() {
    let mut rig = Rig::new();
    let ([a, ..], [panel, ..]) = rig.paneled_buttons();
    rig.hovers_after(A, DELAY, a);
    let due = rig.state().due;
    rig.set_panel_visible(panel, true);
    assert_eq!(rig.rest(), None);
    rig.stays_down(10);
    assert_eq!(rig.state().due, due);
    rig.set_panel_visible(panel, false);
    let back = rig.tick;
    assert_eq!(rig.rest(), Some(a));
    assert_eq!(rig.state().due, Some(back), "the tick it came up");

    // Dead while shown.
    rig.world().despawn(panel).unwrap();
    assert_eq!(rig.rest(), None);
    let next = hidden_panel(rig.world());
    rig.set_tooltip(a, paneled(next));
    assert_eq!(rig.rest(), Some(a));

    // Shown before the wait ends and hidden after it.
    let mut rig = Rig::new();
    let ([a, ..], [panel, ..]) = rig.paneled_buttons();
    rig.hover(A);
    rig.set_panel_visible(panel, true);
    rig.stays_down(DELAY + 10);
    rig.set_panel_visible(panel, false);
    assert_eq!(rig.rest(), Some(a));
}

#[test]
fn a_panel_that_is_also_the_drag_ghost_is_not_reported_while_dragged() {
    let mut rig = Rig::new();
    let (_, [a, ..]) = rig.buttons();
    let both = hidden_panel(rig.world());
    rig.set_tooltip(a, paneled(both));
    let draggable = UiDraggable {
        payload: "a".into(),
        threshold: 8.0,
        ghost: Some(both),
    };
    add(rig.world(), a, draggable);
    rig.hovers_after(A, DELAY, a);
    // Press, drag inside the button so that it stays hovered, then off it, and release.
    let inside = [A[0] + 15.0, A[1]];
    assert_eq!(rig.step(press([A[0] - 5.0, A[1]])), None);
    for at in [inside, inside, inside, EMPTY, inside] {
        assert_eq!(rig.step(hold(at)), None);
        assert_eq!(rig.refused(), 0, "while dragging");
    }
    assert_eq!(rig.step(release(inside)), None);
    rig.stays_down(5);
    assert_eq!(rig.refused(), 0);
}

/// The panel a case makes for the button `a`, refused.
type Refusal = fn(&mut World, EntityId) -> EntityId;

#[test]
fn each_refused_panel_shows_nothing_and_reports_once() {
    let cases: [(&str, Refusal); 9] = [
        ("dead", |w, _| {
            let id = hidden_panel(w);
            w.despawn(id).unwrap();
            id
        }),
        ("no group", |w, _| {
            spawn(w, rect([0.0, 0.0], [10.0, 10.0], None))
        }),
        ("a nested group", |w, _| {
            let outer = hidden_panel(w);
            let mut inner = group([0.0, 0.0], [10.0, 10.0], Some(outer));
            inner.visible = false;
            spawn(w, inner)
        }),
        ("above the element", |w, a| {
            // A hidden group above it would hide the element, so the group is visible: the
            // ancestor rule is what refuses it first.
            let row = w.get::<UiRect>(a).unwrap().unwrap().group.unwrap();
            w.remove::<UiFocusGroup>(row).unwrap();
            row
        }),
        ("focusable", |w, _| {
            let id = hidden_panel(w);
            add(w, id, UiFocusable {});
            id
        }),
        ("a focus group", |w, _| {
            let id = hidden_panel(w);
            add(w, id, UiFocusGroup::default());
            id
        }),
        ("anchored", |w, a| {
            let id = hidden_panel(w);
            let anchor: UiWorldAnchor = serde_json::from_value(serde_json::json!({
                "target": { "index": a.index, "generation": a.generation }
            }))
            .unwrap();
            add(w, id, anchor);
            id
        }),
        ("visible", |w, _| {
            spawn(w, group([1600.0, 900.0], [10.0, 10.0], None))
        }),
        ("the other kind", |w, _| {
            let id = w.spawn_presentation();
            let mut shape = group([0.0, 0.0], [10.0, 10.0], None);
            shape.visible = false;
            add(w, id, shape);
            id
        }),
    ];
    for (name, make) in cases {
        let mut rig = Rig::new();
        let (_, [a, ..]) = rig.buttons();
        let panel = make(rig.world(), a);
        // The text does not stand in.
        rig.set_tooltip(
            a,
            UiTooltip {
                panel: Some(panel),
                ..tip("a")
            },
        );
        rig.hover(A);
        assert_eq!(rig.refused(), 1, "{name}: reported before the wait ends");
        rig.stays_down(DELAY + 10);
        assert_eq!(rig.refused(), 1, "{name}: not again on a later tick");
    }
}

#[test]
fn a_sim_cursor_never_reads_a_presentation_panel() {
    let run = |alive: bool| {
        let mut h = hosted(false);
        let world = h.engine.world_mut();
        let panel = world.spawn_presentation();
        add(world, h.element, paneled(panel));
        if !alive {
            world.despawn(panel).unwrap();
        }
        let trace = trace(&mut h.engine, 20);
        assert_eq!(h.drawn(), None);
        trace
    };
    assert_eq!(run(true), run(false));
}

/// [`scripted`] with a panel for every tooltip, one of them shared.
fn scripted_panels() -> Engine {
    let mut engine = scripted(true);
    let world = engine.world_mut();
    let mut users: Vec<EntityId> = world
        .query_ids::<(&UiTooltip,)>()
        .map(|(id, _)| id)
        .collect();
    users.sort_unstable();
    let shared = hidden_panel(world);
    let other = hidden_panel(world);
    for (i, id) in users.into_iter().enumerate() {
        add(world, id, paneled(if i == 1 { other } else { shared }));
    }
    engine
}

#[test]
fn a_panel_script_replays_on_any_thread_count_and_over_a_restore() {
    let whole = par::with_threads(1, || trace(&mut scripted_panels(), 180));
    assert_eq!(
        whole,
        par::with_threads(8, || trace(&mut scripted_panels(), 180))
    );

    // 40 has the panel of A up.
    let split = 40;
    let mut first = scripted_panels();
    assert_eq!(trace(&mut first, split), whole[..split]);
    let cursor = first.world().resource::<Cursor>().unwrap().0;
    assert!(ui_tooltip_drawn(first.world(), cursor).is_some());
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
        "a snapshot"
    );

    let named = || CheckpointNameParams { name: "tip".into() };
    let mut h = hosted(false);
    let panel = hidden_panel(h.engine.world_mut());
    add(h.engine.world_mut(), h.element, paneled(panel));
    assert_eq!(h.tick(2), Some(h.element));
    h.engine
        .execute(Command::CheckpointCapture(named()))
        .expect("captures");
    let held = h.hash();
    h.set(Some(false));
    h.tick(3);
    h.engine
        .execute(Command::CheckpointRestore(named()))
        .expect("restores");
    assert_eq!(h.hash(), held);
    h.set(Some(true));
    assert_eq!(h.tick(1), Some(h.element));
}
