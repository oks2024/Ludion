//! [`UiNav`], the menu intent a game feeds to [`UiList::navigate`], and the HUD motion components
//! [`UiTween`] and [`UiWorldAnchor`], which `extract` resolves onto a screen-space element.

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::ids::EntityId;
use ludion_core::number::engine_number;
use ludion_ecs::SemanticValidate;
use ludion_sim::actions::{ActionName, Actions};
use ludion_sim::{GamepadButton, InputState, Key, MouseButton};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{UiList, UiListItem};

/// One frame's menu intent: three edge flags a game feeds to [`UiList::navigate`].
///
/// Built from an [`InputState`] by [`UiNav::from_input`] under the engine's fixed bindings, or by
/// hand — the fields are public precisely so a game with its own bindings never needs an engine
/// change. [`UiNav::from_actions`] reads the action layer instead. There is no engine-side focus
/// manager: exactly one list is navigated per frame, the one the game chooses to call.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UiNav {
    /// Move the cursor to the previous selectable item.
    pub prev: bool,
    /// Move the cursor to the next selectable item.
    pub next: bool,
    /// Activate the item under the cursor.
    pub activate: bool,
    /// Leave this menu: close it or go up a level. [`UiList::navigate`] ignores it; the game acts on it.
    pub back: bool,
}

impl UiNav {
    /// Reads this frame's menu intent under the engine's default bindings: `Up`/`DpadUp` is `prev`,
    /// `Down`/`DpadDown` is `next`, `Enter`/`Space`/`GamepadButton::South` is `activate`, and
    /// `Escape`/`GamepadButton::East` is `back`.
    ///
    /// **Discrete edges only** (`was_pressed`, never `is_held`): one press is one step, a held
    /// direction does not repeat, and no hidden repeat-latch state exists to desynchronize. An analog
    /// stick is deliberately not read here for the same reason.
    ///
    /// # Example
    ///
    /// ```
    /// use ludion_components::UiNav;
    /// use ludion_sim::{InputEvent, InputState, Key};
    ///
    /// let mut input = InputState::default();
    /// input.begin_tick();
    /// input.apply(InputEvent::KeyDown { key: Key::Down });
    /// assert!(UiNav::from_input(&input).next);
    ///
    /// input.begin_tick(); // the key is still held, but the edge is gone
    /// assert!(!UiNav::from_input(&input).next);
    /// ```
    pub fn from_input(input: &InputState) -> Self {
        let pad = input.gamepad();
        UiNav {
            prev: input.was_pressed(Key::Up) || pad.was_pressed(GamepadButton::DpadUp),
            next: input.was_pressed(Key::Down) || pad.was_pressed(GamepadButton::DpadDown),
            activate: input.was_pressed(Key::Enter)
                || input.was_pressed(Key::Space)
                || pad.was_pressed(GamepadButton::South),
            back: input.was_pressed(Key::Escape) || pad.was_pressed(GamepadButton::East),
        }
    }

    /// Reads this frame's menu intent from the action layer, so a player's rebinds reach the menus.
    ///
    /// The reserved action names are `ui_prev`, `ui_next`, `ui_activate` and `ui_back`. Each field
    /// whose action the map defines is that action's [`pressed`](Actions::pressed); a field whose
    /// action is undefined keeps [`from_input`](UiNav::from_input)'s default, so a map may define
    /// only some.
    ///
    /// # Example
    ///
    /// ```
    /// use ludion_components::UiNav;
    /// use ludion_core::time::TickRate;
    /// use ludion_sim::actions::{ActionMap, Actions, InputActionsDoc};
    /// use ludion_sim::{InputEvent, InputState, Key};
    ///
    /// let doc: InputActionsDoc = serde_json::from_value(serde_json::json!({
    ///     "actions": { "ui_next": { "kind": "button", "bindings": [{ "key": "S" }] } }
    /// })).unwrap();
    /// let mut actions = Actions::new(ActionMap::compile(&doc, TickRate::DEFAULT).unwrap());
    /// let mut input = InputState::default();
    /// input.begin_tick();
    /// input.apply(InputEvent::KeyDown { key: Key::S });
    /// actions.resolve(&input);
    /// assert!(UiNav::from_actions(&actions, &input).next);
    /// ```
    pub fn from_actions(actions: &Actions, input: &InputState) -> Self {
        let default = Self::from_input(input);
        let read = |name: &'static str, fallback: bool| {
            let name = ActionName::new(name);
            if actions.contains(name) {
                actions.pressed(name)
            } else {
                fallback
            }
        };
        UiNav {
            prev: read("ui_prev", default.prev),
            next: read("ui_next", default.next),
            activate: read("ui_activate", default.activate),
            back: read("ui_back", default.back),
        }
    }
}

/// One tick's focus intent across several panels, fed to `ui_focus_step`.
///
/// The directions and `coarse` are **levels** (held this tick): the step's repeat latch turns a held
/// direction into one move now and repeats after `UiFocus.repeat_delay`. `stick` is the raw left
/// stick (`+y` up), read past `UiFocus.deadzone` when no direction is held. The group and activation
/// fields are **edges** (pressed this tick). Built by [`UiFocusNav::from_input`] under the engine's fixed
/// bindings, by [`UiFocusNav::from_actions`] from the action layer, or by hand.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct UiFocusNav {
    /// Up is held.
    pub up: bool,
    /// Down is held.
    pub down: bool,
    /// Left is held.
    pub left: bool,
    /// Right is held.
    pub right: bool,
    /// The left stick, `[x, y]` with `+y` up.
    pub stick: [f32; 2],
    /// Move to the next panel, wrapping.
    pub next_group: bool,
    /// Move to the previous panel, wrapping.
    pub prev_group: bool,
    /// Activate the focused item.
    pub activate: bool,
    /// Leave this menu; the step ignores it, the game acts on it.
    pub back: bool,
    /// A step of a focused `UiValue` or step button is a big one while this is held.
    pub coarse: bool,
}

impl UiFocusNav {
    /// Reads this tick's focus intent under the engine's default bindings: the arrows and the d-pad
    /// held are the directions, the left stick is `stick`, `Tab` (without `Shift`) or
    /// `RightShoulder` pressed is `next_group`, `Shift+Tab` or `LeftShoulder` pressed is
    /// `prev_group`, `Shift` or `LeftTrigger` held is `coarse`, and `activate`/`back` are
    /// [`UiNav::from_input`]'s.
    ///
    /// # Example
    ///
    /// ```
    /// use ludion_components::UiFocusNav;
    /// use ludion_sim::{InputEvent, InputState, Key};
    ///
    /// let mut input = InputState::default();
    /// input.begin_tick();
    /// input.apply(InputEvent::KeyDown { key: Key::Right });
    /// assert!(UiFocusNav::from_input(&input).right);
    ///
    /// input.begin_tick(); // still held: a level, so still set
    /// assert!(UiFocusNav::from_input(&input).right);
    /// ```
    pub fn from_input(input: &InputState) -> Self {
        let pad = input.gamepad();
        let tab = input.was_pressed(Key::Tab);
        let shift = input.is_held(Key::Shift);
        let nav = UiNav::from_input(input);
        UiFocusNav {
            up: input.is_held(Key::Up) || pad.is_held(GamepadButton::DpadUp),
            down: input.is_held(Key::Down) || pad.is_held(GamepadButton::DpadDown),
            left: input.is_held(Key::Left) || pad.is_held(GamepadButton::DpadLeft),
            right: input.is_held(Key::Right) || pad.is_held(GamepadButton::DpadRight),
            stick: pad.left_stick(),
            next_group: (tab && !shift) || pad.was_pressed(GamepadButton::RightShoulder),
            prev_group: (tab && shift) || pad.was_pressed(GamepadButton::LeftShoulder),
            activate: nav.activate,
            back: nav.back,
            coarse: shift || pad.is_held(GamepadButton::LeftTrigger),
        }
    }

    /// Reads this tick's focus intent from the action layer, so a player's rebinds reach it.
    ///
    /// The levels read [`held`](Actions::held) of `ui_prev` (up), `ui_next` (down), `ui_left`,
    /// `ui_right` and `ui_coarse`; the edges read [`pressed`](Actions::pressed) of `ui_next_group`,
    /// `ui_prev_group`, `ui_activate` and `ui_back`. A field whose action the map does not define
    /// keeps [`from_input`](UiFocusNav::from_input)'s value; `stick` always comes from the input.
    ///
    /// # Example
    ///
    /// ```
    /// use ludion_components::UiFocusNav;
    /// use ludion_core::time::TickRate;
    /// use ludion_sim::actions::{ActionMap, Actions, InputActionsDoc};
    /// use ludion_sim::{InputEvent, InputState, Key};
    ///
    /// let doc: InputActionsDoc = serde_json::from_value(serde_json::json!({
    ///     "actions": { "ui_right": { "kind": "button", "bindings": [{ "key": "D" }] } }
    /// })).unwrap();
    /// let mut actions = Actions::new(ActionMap::compile(&doc, TickRate::DEFAULT).unwrap());
    /// let mut input = InputState::default();
    /// input.begin_tick();
    /// input.apply(InputEvent::KeyDown { key: Key::D });
    /// actions.resolve(&input);
    /// assert!(UiFocusNav::from_actions(&actions, &input).right);
    /// ```
    pub fn from_actions(actions: &Actions, input: &InputState) -> Self {
        let default = Self::from_input(input);
        let level = |name: &'static str, fallback: bool| {
            let name = ActionName::new(name);
            if actions.contains(name) {
                actions.held(name)
            } else {
                fallback
            }
        };
        let edge = |name: &'static str, fallback: bool| {
            let name = ActionName::new(name);
            if actions.contains(name) {
                actions.pressed(name)
            } else {
                fallback
            }
        };
        UiFocusNav {
            up: level("ui_prev", default.up),
            down: level("ui_next", default.down),
            left: level("ui_left", default.left),
            right: level("ui_right", default.right),
            stick: default.stick,
            next_group: edge("ui_next_group", default.next_group),
            prev_group: edge("ui_prev_group", default.prev_group),
            activate: edge("ui_activate", default.activate),
            back: edge("ui_back", default.back),
            coarse: level("ui_coarse", default.coarse),
        }
    }
}

/// One tick's mouse, fed to `ui_pointer_step`: the position in render-target pixels, the extent it
/// is measured against, and the left button's edges and level.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct UiPointer {
    /// The pointer, render-target pixels, top-left origin, `+Y` down. Non-finite while the cursor
    /// is outside the window with the button up: it hits nothing.
    pub position: [f32; 2],
    /// The render extent `position` is measured in.
    pub viewport: (u32, u32),
    /// The button went down this tick.
    pub pressed: bool,
    /// The button is down.
    pub held: bool,
    /// The button came up this tick.
    pub released: bool,
    /// Wheel notches this tick, `[x, y]`, fractional from a trackpad; positive moves the content
    /// right and down.
    pub wheel: [f32; 2],
    /// Wheel steps of a `UiValue` and `UiValueStep` buttons are big ones while this is held;
    /// scrolling and dragging ignore it. A game with a rebound `ui_coarse` copies [`UiFocusNav::coarse`] here.
    pub coarse: bool,
}

impl UiPointer {
    /// Reads this tick's pointer: the mouse position and [`MouseButton::Left`], with `Shift` or
    /// `LeftTrigger` held as `coarse`, as [`UiFocusNav::from_input`] does.
    ///
    /// Outside the window ([`InputState::mouse`]'s `inside` false) with the left button up, the
    /// position is NaN and the wheel zero, so the pointer leaves the UI; a held press keeps its
    /// position through its release tick.
    ///
    /// # Example
    ///
    /// ```
    /// use ludion_components::UiPointer;
    /// use ludion_sim::{InputEvent, InputState, MouseButton};
    ///
    /// let mut input = InputState::default();
    /// input.begin_tick();
    /// input.apply(InputEvent::MouseDown { button: MouseButton::Left });
    /// let pointer = UiPointer::from_input(&input, (1920, 1080));
    /// assert!(pointer.pressed && pointer.held && !pointer.released);
    /// assert_eq!(pointer.wheel, [0.0, 0.0]);
    ///
    /// input.apply(InputEvent::MouseWheel { delta: [0.0, -1.5] });
    /// assert_eq!(UiPointer::from_input(&input, (1920, 1080)).wheel, [0.0, -1.5]);
    /// ```
    pub fn from_input(input: &InputState, viewport: (u32, u32)) -> Self {
        let mouse = input.mouse();
        let pressed = mouse.was_pressed(MouseButton::Left);
        let held = mouse.is_held(MouseButton::Left);
        let released = mouse.was_released(MouseButton::Left);
        let gone = !mouse.inside() && !pressed && !held && !released;
        UiPointer {
            position: if gone {
                [f32::NAN; 2]
            } else {
                mouse.position()
            },
            viewport,
            pressed,
            held,
            released,
            wheel: if gone { [0.0; 2] } else { mouse.wheel() },
            coarse: input.is_held(Key::Shift)
                || input.gamepad().is_held(GamepadButton::LeftTrigger),
        }
    }
}

impl UiList {
    /// Applies one frame's [`UiNav`] to the cursor and reports an activation.
    ///
    /// Moves `selected` (also clamping a stale value into range) and returns `Some(index)` when
    /// `activate` fired over an **enabled** item — the activation is this call's return value, never a
    /// field, so there is no stale flag and no clearing protocol to forget.
    ///
    /// The cursor **wraps** at both ends and **never lands on a disabled item**; a list whose items
    /// are all disabled keeps its cursor where it is and refuses activation. An empty list moves
    /// nothing and returns `None`. `back` is ignored: the game closes the menu.
    ///
    /// # Example
    ///
    /// ```
    /// use ludion_components::{UiList, UiListItem};
    /// use ludion_components::UiNav;
    ///
    /// let item = |text: &str, enabled: bool| UiListItem {
    ///     text: text.to_string(),
    ///     enabled,
    ///     ..UiListItem::default()
    /// };
    /// let mut list = UiList {
    ///     items: vec![item("BUY", true), item("SOLD OUT", false), item("LEAVE", true)],
    ///     ..UiList::default()
    /// };
    ///
    /// let next = UiNav { next: true, ..UiNav::default() };
    /// assert_eq!(list.navigate(next), None); // the sold-out item is skipped
    /// assert_eq!(list.selected, 2);
    ///
    /// let activate = UiNav { activate: true, ..UiNav::default() };
    /// assert_eq!(list.navigate(activate), Some(2));
    /// ```
    pub fn navigate(&mut self, nav: UiNav) -> Option<u32> {
        let count = self.items.len();
        if count == 0 {
            return None;
        }
        let mut cursor = (self.selected as usize).min(count - 1);
        if nav.prev {
            cursor = step_cursor(&self.items, cursor, false);
        }
        if nav.next {
            cursor = step_cursor(&self.items, cursor, true);
        }
        self.selected = cursor as u32;
        (nav.activate && self.items[cursor].enabled).then_some(cursor as u32)
    }
}

/// The next enabled index from `from`, wrapping — or `from` itself when nothing else is selectable.
/// Bounded by one full lap, so an all-disabled list terminates with the cursor where it was.
fn step_cursor(items: &[UiListItem], from: usize, forward: bool) -> usize {
    let count = items.len();
    let mut index = from;
    for _ in 0..count {
        index = if forward {
            (index + 1) % count
        } else {
            (index + count - 1) % count
        };
        if items[index].enabled {
            return index;
        }
    }
    from
}

/// The easing curve of a [`UiTweenTrack`], applied to the linear progress `u` in `[0, 1]`.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum UiEase {
    /// `u`.
    #[default]
    Linear,
    /// Smoothstep, `u * u * (3 - 2u)`: zero slope at both ends.
    Smooth,
    /// Holds the start value until `u` reaches 1.
    Step,
    /// `u^2`.
    InQuad,
    /// `u * (2 - u)`.
    OutQuad,
    /// `2u^2` then `1 - 2(1 - u)^2`.
    InOutQuad,
    /// `u^3`.
    InCubic,
    /// `1 - (1 - u)^3`.
    OutCubic,
    /// `4u^3` then `1 - 4(1 - u)^3`.
    InOutCubic,
    /// Overshoots, then settles: `1 + c3 (u-1)^3 + c1 (u-1)^2` with `c1 = 1.70158`, `c3 = c1 + 1`.
    OutBack,
}

impl UiEase {
    /// The eased value for progress `u`. `u <= 0` is exactly `0` and `u >= 1` exactly `1` for every
    /// curve (`step` is `0` below 1), so a tween's `from` and `to` are the values that draw at its ends.
    /// Arithmetic only, no transcendentals.
    ///
    /// ```
    /// use ludion_components::ui::UiEase;
    ///
    /// assert_eq!(UiEase::InQuad.apply(0.5), 0.25);
    /// assert_eq!(UiEase::OutBack.apply(1.0), 1.0);
    /// assert!(UiEase::OutBack.apply(0.8) > 1.0);
    /// ```
    pub fn apply(self, u: f32) -> f32 {
        if u <= 0.0 {
            return 0.0;
        }
        if u >= 1.0 {
            return 1.0;
        }
        let inv = 1.0 - u;
        match self {
            UiEase::Linear => u,
            UiEase::Smooth => u * u * (3.0 - 2.0 * u),
            UiEase::Step => 0.0,
            UiEase::InQuad => u * u,
            UiEase::OutQuad => u * (2.0 - u),
            UiEase::InOutQuad if u < 0.5 => 2.0 * u * u,
            UiEase::InOutQuad => 1.0 - 2.0 * inv * inv,
            UiEase::InCubic => u * u * u,
            UiEase::OutCubic => 1.0 - inv * inv * inv,
            UiEase::InOutCubic if u < 0.5 => 4.0 * u * u * u,
            UiEase::InOutCubic => 1.0 - 4.0 * inv * inv * inv,
            UiEase::OutBack => {
                const C1: f32 = 1.70158;
                const C3: f32 = C1 + 1.0;
                let d = u - 1.0;
                1.0 + C3 * d * d * d + C1 * d * d
            }
        }
    }
}

/// What a [`UiTweenTrack`] animates. The number is the arity of `from` and `to`.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UiTweenField {
    /// Multiplied into the alpha of every colour the element draws (1). Every element.
    Opacity,
    /// Added to the element's `offset`, canvas units (2). Every element.
    Offset,
    /// Scales the drawn element about the centre of its box (1). `UiRect` and `UiText`.
    Scale,
    /// Replaces a `UiRect`'s `size`, canvas units (2). `UiRect` only.
    Size,
    /// Replaces the element's linear RGBA colour (4). `UiRect`, `UiText` and a `UiShape` without a
    /// `gradient`.
    Color,
    /// Added to the element's `rotation`, degrees (1). `UiRect`, `UiText` and `UiGroup`.
    Rotation,
    /// Replaces a `UiShape`'s `glow.color`, linear RGBA (4). A `UiShape` with a `glow` only.
    GlowColor,
    /// Replaces a `UiShape`'s `glow.width`, canvas units (1); a sampled value below 0 draws no glow.
    /// A `UiShape` with a `glow` only.
    GlowWidth,
}

impl UiTweenField {
    /// How many numbers `from` and `to` hold for this field.
    pub fn arity(self) -> usize {
        match self {
            UiTweenField::Opacity
            | UiTweenField::Scale
            | UiTweenField::Rotation
            | UiTweenField::GlowWidth => 1,
            UiTweenField::Offset | UiTweenField::Size => 2,
            UiTweenField::Color | UiTweenField::GlowColor => 4,
        }
    }
}

/// What a [`UiTweenTrack`] does when it reaches its end.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum UiTweenRepeat {
    /// Plays once, then holds `to`.
    #[default]
    Once,
    /// Restarts at `from` every `duration`.
    Loop,
    /// Plays forward, then backward, then forward again.
    PingPong,
}

/// Which frame count a [`UiTweenTrack`] measures against.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum UiClock {
    /// The sim frame: keeps running while a `GameClock` holds the game. The default, so a pause menu
    /// can animate over a held game.
    #[default]
    Real,
    /// The gameplay frame: stands still while a `GameClock` holds the game.
    Game,
}

/// One animated field of a [`UiTween`].
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct UiTweenTrack {
    /// What the track animates.
    pub field: UiTweenField,
    /// The value at `start`: `field.arity()` numbers.
    pub from: Vec<f32>,
    /// The value at `start + duration`: `field.arity()` numbers.
    pub to: Vec<f32>,
    /// The frame the track starts at, on its `clock` (default `0`). Before it the track holds `from`.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub start: u64,
    /// Length in seconds, `>= 0` (default `1`). `0` jumps to `to` at `start`.
    #[serde(default = "one_f32", skip_serializing_if = "is_one_f32")]
    #[schemars(range(min = 0.0))]
    pub duration: f32,
    /// The easing curve (default `linear`).
    #[serde(default, skip_serializing_if = "is_default_ease")]
    pub ease: UiEase,
    /// What happens after `duration` (default `once`).
    #[serde(default, skip_serializing_if = "is_default_repeat")]
    pub repeat: UiTweenRepeat,
    /// The frame count `start` is measured on (default `real`).
    #[serde(default, skip_serializing_if = "is_default_clock")]
    pub clock: UiClock,
}

/// Animates a screen-space element (`UiRect`, `UiText` or `UiList` on the same entity) closed-form
/// from a frame stamp. Nothing is written per tick: `extract` samples each track at the current
/// frame, so an element with no tween draws exactly as before.
///
/// Tracks apply in list order; a later track on the same field wins. A track whose field the element
/// cannot take is skipped with `L2300`. A wrong arity, non-finite value or negative `duration` is
/// `L1610`.
///
/// ```yaml
/// components:
///   UiRect:
///     anchor: center
///     size:
///       - 200.0
///       - 40.0
///   UiTween:
///     tracks:
///       - field: opacity
///         from:
///           - 0.0
///         to:
///           - 1.0
///         start: 0
///         duration: 0.25
///         ease: out_quad
///       - field: offset
///         from:
///           - 0.0
///           - 24.0
///         to:
///           - 0.0
///           - 0.0
///         duration: 0.25
///         ease: out_back
/// ```
///
/// ```
/// use ludion_components::ui::{UiTween, UiTweenField};
///
/// let tween: UiTween = serde_json::from_value(serde_json::json!({
///     "tracks": [{ "field": "opacity", "from": [0.0], "to": [1.0] }]
/// })).unwrap();
/// assert_eq!(tween.tracks[0].field, UiTweenField::Opacity);
/// assert_eq!(tween.tracks[0].duration, 1.0);
/// ```
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
pub struct UiTween {
    /// The animated fields (default none).
    #[serde(default)]
    pub tracks: Vec<UiTweenTrack>,
}

/// When a [`UiWorldAnchor`] draws its element.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum UiAnchorShow {
    /// Always (default).
    #[default]
    Always,
    /// Only while the target projects inside the screen margin.
    OnScreen,
    /// Only while the target is off the screen, as an edge marker.
    OffScreen,
}

/// What a [`UiWorldAnchor`] does with a target behind the camera.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum UiAnchorBehind {
    /// Pins the element to the screen edge in the target's direction (default).
    #[default]
    Clamp,
    /// Draws nothing.
    Hide,
}

/// Pins a screen-space element to a 3D target: `extract` projects the target through the camera as
/// drawn and moves the element there, its `anchor` becoming its pivot on the projected point (the
/// `offset` still adds, in canvas units). Off screen it clamps to the edge, inset by `margin`.
/// A target that is dead or has no pose draws nothing. A `fill: true` rect ignores anchors (`L2300`).
///
/// ```yaml
/// components:
///   UiRect:
///     anchor: bottom_center
///     offset:
///       - 0.0
///       - -12.0
///     size:
///       - 80.0
///       - 8.0
///   UiWorldAnchor:
///     # The entity the element follows.
///     target:
///       index: 3
///       generation: 0
///     world_offset:
///       - 0.0
///       - 2.0
///       - 0.0
///     fade:
///       - 20.0
///       - 40.0
///     distance_scale:
///       - 5.0
///       - 40.0
///       - 1.0
///       - 0.5
/// ```
///
/// ```
/// use ludion_components::ui::{UiAnchorBehind, UiWorldAnchor};
///
/// let anchor: UiWorldAnchor = serde_json::from_value(serde_json::json!({ "target": { "index": 1, "generation": 0 } })).unwrap();
/// assert_eq!(anchor.margin, 48.0);
/// assert_eq!(anchor.behind, UiAnchorBehind::Clamp);
/// ```
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct UiWorldAnchor {
    /// The entity the element follows.
    #[schemars(with = "ludion_ecs::EntityRefSchema")]
    pub target: EntityId,
    /// Added to the target's world position, in world axes (default the origin).
    #[serde(default, skip_serializing_if = "is_zero_vec3")]
    pub world_offset: [f32; 3],
    /// When the element draws (default `always`).
    #[serde(default, skip_serializing_if = "is_default_show")]
    pub show: UiAnchorShow,
    /// What happens behind the camera (default `clamp`).
    #[serde(default, skip_serializing_if = "is_default_behind")]
    pub behind: UiAnchorBehind,
    /// Edge inset when clamping, canvas units, `>= 0` (default `48`).
    #[serde(default = "margin_default", skip_serializing_if = "is_margin_default")]
    #[schemars(range(min = 0.0))]
    pub margin: f32,
    /// `[near, far]` metres: opacity 1 at `near`, 0 at `far`, multiplied into alpha (default none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fade: Option<[f32; 2]>,
    /// Turns the element so its local "up" points at the target when it is clamped to an edge
    /// (default false). Adds to the element's rotation; a `UiList` ignores it (`L2300`).
    #[serde(default, skip_serializing_if = "is_false")]
    pub rotate_toward: bool,
    /// `[near, far, scale_near, scale_far]`: a linear scale between the two distances (metres),
    /// pivoting on the projected point (default none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub distance_scale: Option<[f32; 4]>,
    /// A `Camera` + `RenderView` entity: project through that view into the box of the `UiRect` that
    /// shows it, instead of through the main camera (default the main camera).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<ludion_ecs::EntityRefSchema>")]
    pub camera: Option<EntityId>,
}

impl UiWorldAnchor {
    /// An anchor on `target` with every other field at its default.
    pub fn new(target: EntityId) -> Self {
        Self {
            target,
            world_offset: [0.0; 3],
            show: UiAnchorShow::default(),
            behind: UiAnchorBehind::default(),
            margin: margin_default(),
            fade: None,
            rotate_toward: false,
            distance_scale: None,
            camera: None,
        }
    }
}

/// What a nine-slice does with its middle piece.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum UiSliceCenter {
    /// The centre stretches over the rect (default).
    #[default]
    Stretch,
    /// The centre is not drawn, leaving a frame.
    Hidden,
}

/// A nine-slice frame for a textured [`UiRect`](crate::UiRect): the corners keep their size, the
/// edges stretch along one axis and the centre stretches or is hidden.
///
/// ```
/// use ludion_components::ui::{UiSlice, UiSliceCenter};
///
/// let slice: UiSlice = serde_json::from_value(serde_json::json!({ "border": [4, 4, 4, 4] })).unwrap();
/// assert_eq!(slice.scale, 1.0);
/// assert_eq!(slice.center, UiSliceCenter::Stretch);
/// ```
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct UiSlice {
    /// `[left, top, right, bottom]` in source texels of the texture or atlas region, each `>= 0`.
    pub border: [f32; 4],
    /// Canvas units per source texel for the corners, `> 0` (default `1`).
    #[serde(default = "one_f32", skip_serializing_if = "is_one_f32")]
    pub scale: f32,
    /// What the middle piece does (default `stretch`).
    #[serde(default, skip_serializing_if = "is_default_center")]
    pub center: UiSliceCenter,
}

/// A screen-space box that other UI elements anchor inside, scale, fade and hide as one unit. It
/// draws nothing: it resolves like a [`UiRect`](crate::UiRect) (`anchor`, `offset`, `size`), and a
/// `UiRect`, `UiText`, `UiList` or another `UiGroup` with `group: <this entity>` anchors against that
/// box instead of the canvas. `scale` (about the box centre), `opacity` and `visible: false` compose
/// onto every descendant through nesting of up to 8 groups. `order` stays global; a group never
/// reorders its children. `UiTween` (offset, size, scale, opacity) and `UiWorldAnchor` work on a
/// group.
///
/// ```yaml
/// components:
///   UiGroup:
///     anchor: top_right
///     offset:
///       - -24.0
///       - 24.0
///     size:
///       - 360.0
///       - 360.0
///     opacity: 0.9
/// ```
///
/// ```
/// use ludion_components::UiGroup;
///
/// let group: UiGroup = serde_json::from_value(serde_json::json!({})).unwrap();
/// assert_eq!(group, UiGroup::default());
/// assert_eq!(group.size, [100.0, 100.0]);
/// assert!(group.visible);
/// ```
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct UiGroup {
    /// Which canvas point (or outer group box point) the group is placed at (default `top_left`).
    #[serde(default)]
    pub anchor: crate::Anchor,
    /// Offset from the anchor point, in canvas units, **+Y down** (default `[0, 0]`).
    #[serde(default)]
    pub offset: [f32; 2],
    /// Size `[width, height]` in canvas units (default `[100, 100]`).
    #[serde(default = "crate::hundred2")]
    pub size: [f32; 2],
    /// Uniform scale about the box centre, composed onto every descendant, `> 0` (default `1`).
    #[serde(default = "one_f32", skip_serializing_if = "is_one_f32")]
    pub scale: f32,
    /// Rotation about the box centre in degrees, clockwise on screen, composed onto every descendant and
    /// its clip (default `0`).
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub rotation: f32,
    /// Opacity multiplied into every descendant's alpha, `0..=1` (default `1`).
    #[serde(default = "one_f32", skip_serializing_if = "is_one_f32")]
    pub opacity: f32,
    /// Whether the group's descendants draw at all (default `true`).
    #[serde(default = "crate::yes", skip_serializing_if = "is_true")]
    pub visible: bool,
    /// The outer group this one nests in (default none: it sits on the canvas).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<ludion_ecs::EntityRefSchema>")]
    pub group: Option<EntityId>,
    /// Cuts every descendant's pixels to the group's box, scaled with the group (default `none`).
    #[serde(default, skip_serializing_if = "UiClipShape::is_none")]
    pub clip: UiClipShape,
}

/// The shape a [`UiGroup`] clips its descendants to, externally tagged: `clip: rect`,
/// `clip: circle` (the circle inscribed in the group's box) or
/// `clip: { rounded_rect: { corner_radius: 12.0 } }` (canvas units, `>= 0`).
///
/// ```
/// use ludion_components::UiClipShape;
///
/// let clip: UiClipShape = serde_json::from_value(serde_json::json!("rect")).unwrap();
/// assert_eq!(clip, UiClipShape::Rect);
/// assert!(UiClipShape::default().is_none());
/// ```
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, Default, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum UiClipShape {
    /// No clip.
    #[default]
    None,
    /// The group's box.
    Rect,
    /// The circle inscribed in the group's box.
    Circle,
    /// The group's box with rounded corners.
    RoundedRect {
        /// Corner radius in canvas units, finite and `>= 0`.
        corner_radius: f32,
    },
}

impl UiClipShape {
    /// Whether this is [`UiClipShape::None`].
    pub fn is_none(&self) -> bool {
        matches!(self, UiClipShape::None)
    }
}

impl Default for UiGroup {
    fn default() -> Self {
        UiGroup {
            anchor: crate::Anchor::TopLeft,
            offset: [0.0, 0.0],
            size: [100.0, 100.0],
            scale: 1.0,
            rotation: 0.0,
            opacity: 1.0,
            visible: true,
            group: None,
            clip: UiClipShape::None,
        }
    }
}

fn is_true(value: &bool) -> bool {
    *value
}

impl SemanticValidate for UiGroup {
    /// Rejects a `size` axis that is not strictly positive and finite (`L1118`, `/size/{i}`), a
    /// `scale` that is non-finite or not above 0, an `opacity` that is non-finite or outside
    /// `0..=1`, and a `rounded_rect` `corner_radius` that is non-finite or negative (`L1614`,
    /// `/scale`, `/opacity`, `/clip/rounded_rect/corner_radius`).
    fn validate_semantics(value: &Value) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        if let Some(size) = value.get("size").and_then(Value::as_array) {
            for (index, element) in size.iter().enumerate().take(2) {
                if let Some(extent) = element.as_f64().map(engine_number) {
                    crate::require_positive_finite_ui_size(
                        extent,
                        &format!("/size/{index}"),
                        &mut out,
                    );
                }
            }
        }
        let mut reject = |pointer: &str, what: &str| {
            out.push(
                Diagnostic::new(code::UI_GROUP_INVALID, what.to_string())
                    .with_path(pointer)
                    .with_help("fix the field; `ludion explain L1614`"),
            );
        };
        if let Some(scale) = value
            .get("scale")
            .and_then(Value::as_f64)
            .map(engine_number)
            && !(scale.is_finite() && scale > 0.0)
        {
            reject("/scale", "the `UiGroup` scale must be finite and above 0");
        }
        if let Some(opacity) = value
            .get("opacity")
            .and_then(Value::as_f64)
            .map(engine_number)
            && !(opacity.is_finite() && (0.0..=1.0).contains(&opacity))
        {
            reject(
                "/opacity",
                "the `UiGroup` opacity must be finite and within 0..1",
            );
        }
        if let Some(radius) = value
            .get("clip")
            .and_then(|clip| clip.get("rounded_rect"))
            .and_then(|shape| shape.get("corner_radius"))
            .and_then(Value::as_f64)
            .map(engine_number)
            && !(radius.is_finite() && radius >= 0.0)
        {
            reject(
                "/clip/rounded_rect/corner_radius",
                "the `UiGroup` clip corner_radius must be finite and at least 0",
            );
        }
        validate_rotation(value, &mut out);
        out
    }
}

/// Arranges the direct children of the [`UiGroup`] on the same entity in a column, a row or a grid.
/// Slots pack from the top-left of the group box inset by `padding`, `gap` apart; a child resolves
/// inside its slot as it would inside a group box, so its own anchor aligns it there. `fit` sizes the
/// group to its content on the chosen axes, and `scroll` offsets the slots along the scroll axis (x
/// for `row`, y for `column` and `grid`); the group's `clip` cuts the overflow. Without a `UiGroup`
/// on the entity it has no effect (`L1617`). Extract and `ui_hit` place the group's children by it
/// every frame, so what draws and what hits share one slot.
///
/// ```yaml
/// components:
///   UiGroup:
///     anchor: top_left
///     offset:
///       - 24.0
///       - 24.0
///     size:
///       - 400.0
///       - 400.0
///     clip: rect
///   UiLayout:
///     direction: grid
///     columns: 6
///     gap: 8.0
///     padding: 12.0
///     fit: both
/// ```
///
/// ```
/// use ludion_components::{UiLayout, UiLayoutDirection};
///
/// let layout: UiLayout = serde_json::from_value(serde_json::json!({})).unwrap();
/// assert_eq!(layout, UiLayout::default());
/// assert_eq!(layout.direction, UiLayoutDirection::Column);
/// assert_eq!(layout.columns, 1);
/// ```
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct UiLayout {
    /// How slots are arranged (default `column`).
    #[serde(default)]
    pub direction: UiLayoutDirection,
    /// Cells per row of a `grid`, at least 1 (default `1`); ignored by `row` and `column`.
    #[serde(default = "crate::one_u32", skip_serializing_if = "crate::is_one_u32")]
    pub columns: u32,
    /// Canvas units between neighbouring slots on both axes, finite and `>= 0` (default `0`).
    #[serde(default)]
    pub gap: f32,
    /// Uniform inset of the group box before the first slot, finite and `>= 0` (default `0`).
    #[serde(default)]
    pub padding: f32,
    /// The axes on which the group's size becomes content + 2 × `padding`, replacing
    /// `UiGroup.size` there (default `none`).
    #[serde(default, skip_serializing_if = "UiLayoutFit::is_none")]
    pub fit: UiLayoutFit,
    /// Canvas units the slots move back along the scroll axis, clamped to
    /// `[0, max(0, content − inner)]` when applied (default `0`).
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub scroll: f32,
    /// Canvas units scrolled per wheel notch when the group clips and its content overflows; finite
    /// and `>= 0`, `0` opts the group out of the wheel (default `40`).
    #[serde(
        default = "default_wheel_step",
        skip_serializing_if = "is_default_wheel_step"
    )]
    pub wheel_step: f32,
}

const WHEEL_STEP: f32 = 40.0;

fn default_wheel_step() -> f32 {
    WHEEL_STEP
}

fn is_default_wheel_step(step: &f32) -> bool {
    *step == WHEEL_STEP
}

/// A scroll bar on the trailing edge of a scrolling [`UiLayout`] group: a track and a thumb showing
/// the visible fraction and the position. The edge is the right for `column` and `grid`, the bottom
/// for `row`. The gutter (`width` + the layout's `gap`, inside the padding) is always reserved, with
/// or without overflow; the track and thumb draw only while the content overflows. Without a
/// `UiGroup` and a `UiLayout` on the entity it has no effect (`L1617`). The bar draws right after the
/// topmost element the group holds, and a pointer over it hits the group's entity. Pressing the thumb
/// and dragging scrolls the list; pressing the track centres the thumb there and drags on. The bar
/// holds the pointer until release and never focuses, activates or drags a row.
///
/// ```yaml
/// components:
///   UiGroup:
///     anchor: top_left
///     offset:
///       - 24.0
///       - 24.0
///     size:
///       - 400.0
///       - 300.0
///     clip: rect
///   UiLayout:
///     gap: 4.0
///     padding: 8.0
///   UiScrollBar:
///     width: 8.0
///     min_thumb: 24.0
/// ```
///
/// ```
/// use ludion_components::UiScrollBar;
///
/// let bar: UiScrollBar = serde_json::from_value(serde_json::json!({})).unwrap();
/// assert_eq!(bar, UiScrollBar::default());
/// assert_eq!(bar.width, 8.0);
/// ```
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct UiScrollBar {
    /// Canvas units across the scroll axis, finite and above 0 (default `8`).
    #[serde(default = "default_bar_width")]
    pub width: f32,
    /// Shortest thumb along the scroll axis, finite and `>= 0` (default `24`); a view shorter than
    /// this caps it.
    #[serde(default = "default_bar_min_thumb")]
    pub min_thumb: f32,
    /// Canvas units rounding the track and thumb, finite and `>= 0` (default `4`); at most half the
    /// shorter side.
    #[serde(default = "default_bar_corner_radius")]
    pub corner_radius: f32,
    /// Linear straight RGBA of the track (default `[0, 0, 0, 0.4]`).
    #[serde(default = "default_bar_track_color")]
    pub track_color: [f32; 4],
    /// Linear straight RGBA of the thumb (default `[1, 1, 1, 0.6]`).
    #[serde(default = "default_bar_thumb_color")]
    pub thumb_color: [f32; 4],
}

fn default_bar_width() -> f32 {
    8.0
}

fn default_bar_min_thumb() -> f32 {
    24.0
}

fn default_bar_corner_radius() -> f32 {
    4.0
}

fn default_bar_track_color() -> [f32; 4] {
    [0.0, 0.0, 0.0, 0.4]
}

fn default_bar_thumb_color() -> [f32; 4] {
    [1.0, 1.0, 1.0, 0.6]
}

impl Default for UiScrollBar {
    fn default() -> Self {
        UiScrollBar {
            width: default_bar_width(),
            min_thumb: default_bar_min_thumb(),
            corner_radius: default_bar_corner_radius(),
            track_color: default_bar_track_color(),
            thumb_color: default_bar_thumb_color(),
        }
    }
}

impl SemanticValidate for UiScrollBar {
    /// Rejects a `width` that is non-finite or not above 0, a `min_thumb` or `corner_radius` that is
    /// non-finite or negative, and a non-finite colour channel (`L1698`, `/width`, `/min_thumb`,
    /// `/corner_radius`, `/track_color`, `/thumb_color`).
    fn validate_semantics(value: &Value) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        let mut reject = |pointer: &str, what: &str| {
            out.push(
                Diagnostic::new(code::UI_SCROLL_BAR_INVALID, what.to_string())
                    .with_path(pointer)
                    .with_help("fix the field; `ludion explain L1698`"),
            );
        };
        let number = |field: &str| value.get(field).and_then(Value::as_f64).map(engine_number);
        if let Some(width) = number("width")
            && !(width.is_finite() && width > 0.0)
        {
            reject(
                "/width",
                "the `UiScrollBar` width must be finite and above 0",
            );
        }
        for field in ["min_thumb", "corner_radius"] {
            if let Some(extent) = number(field)
                && !(extent.is_finite() && extent >= 0.0)
            {
                reject(
                    &format!("/{field}"),
                    &format!("the `UiScrollBar` {field} must be finite and at least 0"),
                );
            }
        }
        for field in ["track_color", "thumb_color"] {
            if let Some(color) = value.get(field).and_then(Value::as_array)
                && color
                    .iter()
                    .filter_map(Value::as_f64)
                    .map(engine_number)
                    .any(|channel| !channel.is_finite())
            {
                reject(
                    &format!("/{field}"),
                    &format!("the `UiScrollBar` {field} must have finite channels"),
                );
            }
        }
        out
    }
}

/// The place of a laid-out child among its [`UiLayout`] siblings: lower `order` takes an earlier
/// slot, and equal orders (an absent `UiSlot` counts as `0`) fall back to ascending entity id.
/// Outside a laid-out group it has no effect.
///
/// `grow` is the child's weight for the room left in a `row` or `column`: the inner main-axis
/// length left after packing is shared among the slots by weight. A grown `UiRect` or nested
/// `UiGroup` takes its slot's main-axis length; text and lists keep their size and sit in the wider
/// slot by their anchor. A `grid` ignores `grow`, nothing shrinks, and `grow` is the one way to
/// size a laid-out child from outside: its `UiSpan` is ignored. A grown axis is not fitted: the slot
/// length wins over the child's own `UiLayout.fit` on that axis.
///
/// ```yaml
/// components:
///   UiSlot:
///     order: 3
/// ```
///
/// ```
/// use ludion_components::UiSlot;
///
/// let slot: UiSlot = serde_json::from_value(serde_json::json!({})).unwrap();
/// assert_eq!(slot.order, 0);
/// ```
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, Default, PartialEq)]
pub struct UiSlot {
    /// Sort key among the group's children, negative allowed (default `0`).
    #[serde(default)]
    pub order: i32,
    /// The weight this slot takes of the leftover main-axis length, `>= 0`, `row` and `column` only
    /// (default `0`: the child keeps its size).
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub grow: f32,
}

impl SemanticValidate for UiSlot {
    /// Rejects a `grow` that is non-finite or negative (`L1623`, `/grow`).
    fn validate_semantics(value: &Value) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        if let Some(grow) = value.get("grow").and_then(Value::as_f64).map(engine_number)
            && !(grow.is_finite() && grow >= 0.0)
        {
            out.push(
                Diagnostic::new(
                    code::UI_LAYOUT_INVALID,
                    "the `UiSlot` grow must be finite and at least 0".to_string(),
                )
                .with_path("/grow")
                .with_help("fix the field; `ludion explain L1623`"),
            );
        }
        out
    }
}

/// Stretches a [`UiGroup`] across its parent box (the canvas for a top-level group): each given axis
/// is `[start_inset, end_inset]` in canvas units from the parent's left and right (`x`) or top and
/// bottom (`y`) edges. On that axis it replaces `anchor`, `offset`, `size` and a size or offset tween;
/// the other axis is placed as usual. Insets may be any finite number, and a negative one bleeds
/// past the parent. A span whose length comes out below 0 draws 0 long and reports `L2309`.
///
/// A spanned axis is not fitted: `UiSpan` wins over the group's own `UiLayout.fit` there (`L1617`).
/// On a child of a laid-out group the span is ignored, because the slot places it
/// (`L1617`); size it from outside with [`UiSlot::grow`]. Focus and `ui_scroll_by` measure spans on
/// the 1920×1080 reference canvas, so hashed state never depends on the render extent.
///
/// ```yaml
/// components:
///   UiGroup: {}
///   UiSpan:
///     x:
///       - 24.0
///       - 320.0
/// ```
///
/// ```
/// use ludion_components::UiSpan;
///
/// let span: UiSpan = serde_json::from_value(serde_json::json!({ "x": [24.0, 320.0] })).unwrap();
/// assert_eq!(span.x, Some([24.0, 320.0]));
/// assert_eq!(span.y, None);
/// ```
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, Default, PartialEq)]
pub struct UiSpan {
    /// `[left_inset, right_inset]` (default none: `anchor`, `offset` and `size` place the x axis).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<[f32; 2]>,
    /// `[top_inset, bottom_inset]` (default none: `anchor`, `offset` and `size` place the y axis).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<[f32; 2]>,
}

impl SemanticValidate for UiSpan {
    /// Rejects a non-finite inset (`L1614`, `/x/{0|1}`, `/y/{0|1}`).
    fn validate_semantics(value: &Value) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for axis in ["x", "y"] {
            let Some(insets) = value.get(axis).and_then(Value::as_array) else {
                continue;
            };
            for (index, inset) in insets.iter().enumerate().take(2) {
                if let Some(inset) = inset.as_f64().map(engine_number)
                    && !inset.is_finite()
                {
                    out.push(
                        Diagnostic::new(
                            code::UI_GROUP_INVALID,
                            format!("the `UiSpan` {axis} insets must be finite"),
                        )
                        .with_path(format!("/{axis}/{index}"))
                        .with_help("fix the field; `ludion explain L1614`"),
                    );
                }
            }
        }
        out
    }
}

/// Marks a laid-out child of a [`UiFocusGroup`] panel as an item the focus can reach. Anywhere else
/// it has no effect (`L1625`).
///
/// ```yaml
/// components:
///   UiGroup:
///     # The panel: a `UiGroup` with `UiLayout` and `UiFocusGroup`.
///     group:
///       index: 12
///       generation: 0
///     size:
///       - 140.0
///       - 180.0
///   UiFocusable: {}
/// ```
///
/// ```
/// use ludion_components::UiFocusable;
///
/// let item: UiFocusable = serde_json::from_value(serde_json::json!({})).unwrap();
/// assert_eq!(item, UiFocusable {});
/// ```
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, Default, PartialEq, Eq)]
// A zero-field struct's derived schema omits `properties`, and the unknown-field check only fires
// when it is present; forcing the empty map keeps `UiFocusable: { x: 1 }` an ordinary `L1014`.
#[schemars(extend("properties" = serde_json::json!({})))]
pub struct UiFocusable {}

/// Makes a [`UiLayout`] a focus panel: its [`UiFocusable`] laid-out children are its items, in slot
/// order. Panels are ordered by `order`, then entity id. Needs `UiGroup` + `UiLayout` on the same
/// entity (`L1625`).
///
/// ```yaml
/// components:
///   UiGroup:
///     size:
///       - 900.0
///       - 400.0
///     clip: rect
///   UiLayout:
///     direction: grid
///     columns: 6
///   UiFocusGroup:
///     order: 1
/// ```
///
/// ```
/// use ludion_components::UiFocusGroup;
///
/// let panel: UiFocusGroup = serde_json::from_value(serde_json::json!({})).unwrap();
/// assert_eq!(panel, UiFocusGroup::default());
/// assert_eq!(panel.last, None);
/// ```
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UiFocusGroup {
    /// Sort key among panels, negative allowed (default `0`).
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub order: i32,
    /// The item focused when the focus last left this panel; entering lands there while it is still
    /// an item (default none). Engine-written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<ludion_ecs::EntityRefSchema>")]
    pub last: Option<EntityId>,
}

/// A focus cursor's tunables: the held-direction repeat and the stick deadzone. One entity with
/// `UiFocus` is one cursor; the engine writes its [`UiFocusState`] beside it.
///
/// ```yaml
/// components:
///   UiFocus:
///     repeat_delay: 0.4
///     repeat_interval: 0.1
///     deadzone: 0.5
/// ```
///
/// ```
/// use ludion_components::UiFocus;
///
/// let focus: UiFocus = serde_json::from_value(serde_json::json!({})).unwrap();
/// assert_eq!(focus, UiFocus::default());
/// assert_eq!(focus.repeat_delay, 0.4);
/// ```
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq)]
#[serde(default)]
pub struct UiFocus {
    /// Seconds a direction is held before it repeats, finite and `>= 0` (default `0.4`).
    pub repeat_delay: f32,
    /// Seconds between repeats once repeating, finite and `> 0` (default `0.1`).
    pub repeat_interval: f32,
    /// Stick magnitude below which the stick is ignored, in `[0, 1)` (default `0.5`).
    pub deadzone: f32,
}

impl Default for UiFocus {
    fn default() -> Self {
        UiFocus {
            repeat_delay: 0.4,
            repeat_interval: 0.1,
            deadzone: 0.5,
        }
    }
}

impl SemanticValidate for UiFocus {
    /// Rejects a non-finite or negative `repeat_delay`, a `repeat_interval` that is not finite and
    /// above 0, and a `deadzone` outside `[0, 1)` (`L1624`, `/repeat_delay`, `/repeat_interval`,
    /// `/deadzone`).
    fn validate_semantics(value: &Value) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        let mut reject = |pointer: &str, what: &str| {
            out.push(
                Diagnostic::new(code::UI_FOCUS_INVALID, what.to_string())
                    .with_path(pointer)
                    .with_help("fix the field; `ludion explain L1624`"),
            );
        };
        let number = |field: &str| value.get(field).and_then(Value::as_f64).map(engine_number);
        if let Some(delay) = number("repeat_delay")
            && !(delay.is_finite() && delay >= 0.0)
        {
            reject(
                "/repeat_delay",
                "the `UiFocus` repeat_delay must be finite and at least 0",
            );
        }
        if let Some(interval) = number("repeat_interval")
            && !(interval.is_finite() && interval > 0.0)
        {
            reject(
                "/repeat_interval",
                "the `UiFocus` repeat_interval must be finite and above 0",
            );
        }
        if let Some(deadzone) = number("deadzone")
            && !(deadzone.is_finite() && (0.0..1.0).contains(&deadzone))
        {
            reject("/deadzone", "the `UiFocus` deadzone must be in [0, 1)");
        }
        out
    }
}

/// What the engine writes beside a [`UiFocus`]: the focused item and the held-direction repeat
/// latch. Hashed sim state, so a rerun and a snapshot restore repeat identically. Engine-written; a
/// game reads `focused` to style the highlight, and may write it, for example when it opens a
/// submenu; the step neither scrolls to that write nor records [`UiFocusGroup::last`] for it, so a
/// game that needs them sets `UiLayout.scroll` and `last` itself.
///
/// ```
/// use ludion_components::UiFocusState;
///
/// let state: UiFocusState = serde_json::from_value(serde_json::json!({})).unwrap();
/// assert_eq!(state, UiFocusState::default());
/// ```
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, Default, PartialEq)]
pub struct UiFocusState {
    /// The focused item, or a focused `UiList` (default none). A game may write it; a direction
    /// held over the write does not step a `UiValue` it lands on, and the step neither scrolls to
    /// the item nor records `UiFocusGroup.last`, which a game that needs them sets itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<ludion_ecs::EntityRefSchema>")]
    pub focused: Option<EntityId>,
    /// The direction held on the last call (default none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held: Option<UiFocusDir>,
    /// Ticks the direction has been held since it first fired (default `0`).
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub held_ticks: u32,
    /// The last `ui_focus_step` moved content under the pointer (it scrolled a panel or moved a
    /// `UiList` window), so a still mouse does not take focus for it. Content moved by `ui_scroll_by`
    /// or a game writing `scroll` is not seen here. `ui_pointer_step` clears it once read, and the
    /// next `ui_focus_step` does too (default `false`).
    #[serde(default, skip_serializing_if = "is_false")]
    pub scrolled: bool,
    /// The `UiValue` control the held direction has changed and whose edit is not yet committed
    /// (default none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<ludion_ecs::EntityRefSchema>")]
    pub edited: Option<EntityId>,
    /// The value `ui_focus_step` last reported for `edited` (default none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edited_value: Option<f64>,
    /// The `UiValue` control the held direction was pressed on, the only one it steps. Cleared once
    /// focus is seen elsewhere, whoever moved it (a game may write `focused`), until the direction
    /// is released or changes (default none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<ludion_ecs::EntityRefSchema>")]
    pub held_on: Option<EntityId>,
    /// The control the mouse holds, a `UiSlider` or a step button's target, which the next
    /// `ui_focus_step` reads once and never steps: a direction or an `activate` on it is spent.
    /// `ui_pointer_step` writes it on every call of the press (default none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<ludion_ecs::EntityRefSchema>")]
    pub grabbed: Option<EntityId>,
}

/// What `ui_pointer_step` writes on a pointer cursor: the element under the pointer, its focus
/// item and `UiList` line, the element the button went down on, and whether UI took the pointer this
/// tick. Hashed sim state driven by recorded input, so a rerun and a snapshot restore repeat
/// identically. Engine-written; a game reads `consumed` to skip its world pick.
///
/// ```yaml
/// UiPointerState:
///   hovered:
///     index: 12
///     generation: 0
///   item:
///     index: 12
///     generation: 0
///   consumed: true
/// ```
///
/// ```
/// use ludion_components::UiPointerState;
///
/// let state: UiPointerState = serde_json::from_value(serde_json::json!({})).unwrap();
/// assert_eq!(state, UiPointerState::default());
/// ```
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, Default, PartialEq)]
pub struct UiPointerState {
    /// The topmost element under the pointer (default none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<ludion_ecs::EntityRefSchema>")]
    pub hovered: Option<EntityId>,
    /// The focus item `hovered` belongs to (default none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<ludion_ecs::EntityRefSchema>")]
    pub item: Option<EntityId>,
    /// The hovered `UiList` line (default none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    /// The topmost element when the button went down, while it is held (default none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<ludion_ecs::EntityRefSchema>")]
    pub press: Option<EntityId>,
    /// UI took the pointer this tick, so world picking skips it (default `false`).
    #[serde(default, skip_serializing_if = "is_false")]
    pub consumed: bool,
    /// The draggable item pressed, while the button is held (default none). Without `drag_from`
    /// the press is cancelled: the item lost its `UiDraggable`, and the release does nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<ludion_ecs::EntityRefSchema>")]
    pub drag_source: Option<EntityId>,
    /// The render pixel the draggable was pressed at, while the button is held (default none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drag_from: Option<[f32; 2]>,
    /// The press has moved past the draggable's threshold (default `false`).
    #[serde(default, skip_serializing_if = "is_false")]
    pub dragging: bool,
    /// The accepting drop target under the pointer while dragging (default none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<ludion_ecs::EntityRefSchema>")]
    pub drop_hover: Option<EntityId>,
    /// The ghost group the engine is showing, to hide when the drag ends (default none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<ludion_ecs::EntityRefSchema>")]
    pub drag_ghost: Option<EntityId>,
    /// A scroller or a control took this tick's wheel, even at its end, so a camera zoom skips it;
    /// separate from `consumed` (default `false`).
    #[serde(default, skip_serializing_if = "is_false")]
    pub wheel_consumed: bool,
    /// The part of a `UiValue` step the wheel has turned on the hovered control and not taken yet,
    /// below 1 in size (default `0`).
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub wheel_rest: f32,
    /// While a press on a scroll bar or a `UiSlider` is held: the distance along the track, in
    /// canvas units, from the thumb's start (a slider's minimum end) to the pointer (default none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumb_grab: Option<f32>,
    /// The `UiSlider` that press holds; none for a scroll bar (default none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<ludion_ecs::EntityRefSchema>")]
    pub grabbed_slider: Option<EntityId>,
    /// The `UiValue` control a drag, the wheel or a step button has changed and whose edit is not
    /// yet committed (default none). It may outlive the press by one call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<ludion_ecs::EntityRefSchema>")]
    pub edited: Option<EntityId>,
    /// The value `ui_pointer_step` last reported for `edited` (default none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edited_value: Option<f64>,
    /// The `UiValueStep` button the press holds (default none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<ludion_ecs::EntityRefSchema>")]
    pub step_button: Option<EntityId>,
    /// Calls the held button has been under the pointer since the press, the repeat clock
    /// (default `0`).
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub step_ticks: u32,
}

/// Makes a focus item draggable: a press on it that moves past `threshold` is a drag carrying
/// `payload`. The item needs `UiFocusable` (`L1629`).
///
/// ```yaml
/// components:
///   UiFocusable: {}
///   UiDraggable:
///     payload: shoot
///     threshold: 12.0
/// ```
///
/// ```
/// use ludion_components::UiDraggable;
///
/// let card: UiDraggable = serde_json::from_value(serde_json::json!({ "payload": "shoot" })).unwrap();
/// assert_eq!(card.threshold, 8.0);
/// assert_eq!(card.ghost, None);
/// ```
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct UiDraggable {
    /// What is being dragged, matched exactly against a target's `accepts`; not empty.
    pub payload: String,
    /// Pointer travel that turns the press into a drag, in canvas units (1080 tall), finite and
    /// `> 0` (default `8.0`).
    #[serde(
        default = "default_drag_threshold",
        skip_serializing_if = "is_default_drag_threshold"
    )]
    pub threshold: f32,
    /// A top-level `UiGroup` shown centred on the pointer while dragging (default none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<ludion_ecs::EntityRefSchema>")]
    pub ghost: Option<EntityId>,
}

const DRAG_THRESHOLD: f32 = 8.0;

fn default_drag_threshold() -> f32 {
    DRAG_THRESHOLD
}

fn is_default_drag_threshold(threshold: &f32) -> bool {
    *threshold == DRAG_THRESHOLD
}

impl SemanticValidate for UiDraggable {
    /// Rejects an empty `payload` and a `threshold` that is not finite and above 0 (`L1628`,
    /// `/payload`, `/threshold`).
    fn validate_semantics(value: &Value) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        if value.get("payload").and_then(Value::as_str) == Some("") {
            out.push(drag_invalid(
                "/payload",
                "the `UiDraggable` payload must not be empty",
            ));
        }
        let threshold = value
            .get("threshold")
            .and_then(Value::as_f64)
            .map(engine_number);
        if let Some(threshold) = threshold
            && !(threshold.is_finite() && threshold > 0.0)
        {
            out.push(drag_invalid(
                "/threshold",
                "the `UiDraggable` threshold must be finite and above 0",
            ));
        }
        out
    }
}

/// Marks a UI element, or a group of them, as accepting drops of the listed payloads.
///
/// ```yaml
/// components:
///   UiDropTarget:
///     accepts:
///       - shoot
///       - wait
/// ```
///
/// ```
/// use ludion_components::UiDropTarget;
///
/// let cell: UiDropTarget =
///     serde_json::from_value(serde_json::json!({ "accepts": ["shoot"] })).unwrap();
/// assert_eq!(cell.accepts, ["shoot"]);
/// ```
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct UiDropTarget {
    /// The payloads accepted, at least one, none empty.
    pub accepts: Vec<String>,
}

impl SemanticValidate for UiDropTarget {
    /// Rejects an empty `accepts` and an empty string in it (`L1628`, `/accepts`, `/accepts/{i}`).
    fn validate_semantics(value: &Value) -> Vec<Diagnostic> {
        let Some(accepts) = value.get("accepts").and_then(Value::as_array) else {
            return Vec::new();
        };
        if accepts.is_empty() {
            return vec![drag_invalid(
                "/accepts",
                "the `UiDropTarget` accepts list must not be empty",
            )];
        }
        accepts
            .iter()
            .enumerate()
            .filter(|(_, payload)| payload.as_str() == Some(""))
            .map(|(i, _)| {
                drag_invalid(
                    &format!("/accepts/{i}"),
                    "a `UiDropTarget` payload must not be empty",
                )
            })
            .collect()
    }
}

fn drag_invalid(pointer: &str, what: &str) -> Diagnostic {
    Diagnostic::new(code::UI_DRAG_INVALID, what.to_string())
        .with_path(pointer)
        .with_help("fix the field; `ludion explain L1628`")
}

/// A focus direction, on screen: `up` is toward the top.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UiFocusDir {
    /// Toward the top of the screen.
    Up,
    /// Toward the bottom of the screen.
    Down,
    /// Toward the left of the screen.
    Left,
    /// Toward the right of the screen.
    Right,
}

/// The arrangement of a [`UiLayout`]'s slots.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UiLayoutDirection {
    /// Left to right; each slot spans the inner height and the child's width.
    Row,
    /// Top to bottom; each slot spans the inner width and the child's height.
    #[default]
    Column,
    /// Uniform cells of the largest child width × height, filled row-major `columns` wide.
    Grid,
}

/// The axes on which a [`UiLayout`] sizes its group to the content.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UiLayoutFit {
    /// The group keeps `UiGroup.size` on both axes.
    #[default]
    None,
    /// The width follows the content.
    Width,
    /// The height follows the content.
    Height,
    /// Both axes follow the content.
    Both,
}

impl UiLayoutFit {
    /// Whether this is [`UiLayoutFit::None`].
    pub fn is_none(&self) -> bool {
        matches!(self, UiLayoutFit::None)
    }

    /// Whether the width follows the content.
    pub fn fits_x(&self) -> bool {
        matches!(self, UiLayoutFit::Width | UiLayoutFit::Both)
    }

    /// Whether the height follows the content.
    pub fn fits_y(&self) -> bool {
        matches!(self, UiLayoutFit::Height | UiLayoutFit::Both)
    }
}

impl Default for UiLayout {
    fn default() -> Self {
        UiLayout {
            direction: UiLayoutDirection::Column,
            columns: 1,
            gap: 0.0,
            padding: 0.0,
            fit: UiLayoutFit::None,
            scroll: 0.0,
            wheel_step: WHEEL_STEP,
        }
    }
}

impl SemanticValidate for UiLayout {
    /// Rejects a `gap`, `padding` or `wheel_step` that is non-finite or negative, a non-finite
    /// `scroll`, and `columns: 0` on a `grid` (`L1623`, `/gap`, `/padding`, `/wheel_step`,
    /// `/scroll`, `/columns`).
    fn validate_semantics(value: &Value) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        let mut reject = |pointer: &str, what: &str| {
            out.push(
                Diagnostic::new(code::UI_LAYOUT_INVALID, what.to_string())
                    .with_path(pointer)
                    .with_help("fix the field; `ludion explain L1623`"),
            );
        };
        let number = |field: &str| value.get(field).and_then(Value::as_f64).map(engine_number);
        for field in ["gap", "padding", "wheel_step"] {
            if let Some(extent) = number(field)
                && !(extent.is_finite() && extent >= 0.0)
            {
                reject(
                    &format!("/{field}"),
                    &format!("the `UiLayout` {field} must be finite and at least 0"),
                );
            }
        }
        if let Some(scroll) = number("scroll")
            && !scroll.is_finite()
        {
            reject("/scroll", "the `UiLayout` scroll must be finite");
        }
        let grid = value.get("direction").and_then(Value::as_str) == Some("grid");
        if grid && value.get("columns").and_then(Value::as_u64) == Some(0) {
            reject("/columns", "a `UiLayout` grid needs at least 1 column");
        }
        out
    }
}

/// An outline drawn under the glyphs of a [`UiText`](crate::UiText) or [`UiList`]. A `width` of `0`,
/// or a `color` alpha of `0`, draws nothing.
///
/// ```
/// use ludion_components::TextOutline;
///
/// let outline: TextOutline =
///     serde_json::from_value(serde_json::json!({ "width": 2.0, "color": [0.0, 0.0, 0.0, 1.0] })).unwrap();
/// assert_eq!(outline.width, 2.0);
/// ```
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq)]
pub struct TextOutline {
    /// Outline thickness in canvas units, finite and `>= 0`. Clamped to what the face can draw
    /// (`L2304`).
    pub width: f32,
    /// Linear straight RGBA of the outline.
    pub color: [f32; 4],
}

/// Rejects an `outline` with a `width` that is non-finite or negative, or a non-finite `color`
/// channel (`L1618`, `/outline/width`, `/outline/color`). Shared by `UiText` and `UiList`.
pub(crate) fn validate_text_outline(value: &Value, out: &mut Vec<Diagnostic>) {
    let Some(outline) = value.get("outline") else {
        return;
    };
    let mut reject = |pointer: &str, what: &str| {
        out.push(
            Diagnostic::new(code::UI_TEXT_OUTLINE_INVALID, what.to_string())
                .with_path(pointer)
                .with_help("fix the field; `ludion explain L1618`"),
        );
    };
    if let Some(width) = outline
        .get("width")
        .and_then(Value::as_f64)
        .map(engine_number)
        && !(width.is_finite() && width >= 0.0)
    {
        reject(
            "/outline/width",
            "the text outline width must be finite and at least 0",
        );
    }
    if let Some(color) = outline.get("color").and_then(Value::as_array)
        && color
            .iter()
            .filter_map(Value::as_f64)
            .map(engine_number)
            .any(|channel| !channel.is_finite())
    {
        reject(
            "/outline/color",
            "the text outline color must have finite channels",
        );
    }
}

/// A copy of the text's ink (the fill, plus the outline when there is one) drawn under it, moved by
/// `offset`. A `color` alpha of `0` draws nothing.
///
/// ```
/// use ludion_components::TextShadow;
///
/// let shadow: TextShadow = serde_json::from_value(
///     serde_json::json!({ "offset": [2.0, 2.0], "color": [0.0, 0.0, 0.0, 0.6] }),
/// )
/// .unwrap();
/// assert_eq!(shadow.softness, 0.0);
/// ```
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq)]
pub struct TextShadow {
    /// Canvas units, +Y down. Turns and scales with the text. Finite.
    pub offset: [f32; 2],
    /// Linear straight RGBA of the shadow.
    pub color: [f32; 4],
    /// Blur as a fraction (`0..=1`) of the face's field band (default `0`: a hard copy). Only an SDF
    /// face can blur; a bitmap face draws it hard and warns (`L2307`).
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub softness: f32,
}

/// Rejects a `shadow` with a non-finite `offset` or `color` channel, or a `softness` that is
/// non-finite or outside `[0, 1]` (`L1622`, `/shadow/offset`, `/shadow/color`, `/shadow/softness`).
/// Shared by `UiText` and `UiList`.
pub(crate) fn validate_text_shadow(value: &Value, out: &mut Vec<Diagnostic>) {
    let Some(shadow) = value.get("shadow") else {
        return;
    };
    let mut reject = |pointer: &str, what: &str| {
        out.push(
            Diagnostic::new(code::UI_TEXT_SHADOW_INVALID, what.to_string())
                .with_path(pointer)
                .with_help("fix the field; `ludion explain L1622`"),
        );
    };
    let non_finite = |field: &str| {
        shadow
            .get(field)
            .and_then(Value::as_array)
            .is_some_and(|items| {
                items
                    .iter()
                    .filter_map(Value::as_f64)
                    .map(engine_number)
                    .any(|channel| !channel.is_finite())
            })
    };
    if non_finite("offset") {
        reject(
            "/shadow/offset",
            "the text shadow offset must have finite components",
        );
    }
    if non_finite("color") {
        reject(
            "/shadow/color",
            "the text shadow color must have finite channels",
        );
    }
    if let Some(softness) = shadow
        .get("softness")
        .and_then(Value::as_f64)
        .map(engine_number)
        && !(softness.is_finite() && (0.0..=1.0).contains(&softness))
    {
        reject(
            "/shadow/softness",
            "the text shadow softness must be finite and within 0..1",
        );
    }
}

/// An underline or strike bar of a [`UiText`](crate::UiText): one per wrapped row, as wide as the
/// row. Ink only: layout and hit tests ignore it.
///
/// ```
/// use ludion_components::TextDecoration;
///
/// let strike: TextDecoration =
///     serde_json::from_value(serde_json::json!({ "thickness": 3.0 })).unwrap();
/// assert_eq!(strike.color, None);
/// assert_eq!(strike.thickness, Some(3.0));
/// ```
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, Default, PartialEq)]
pub struct TextDecoration {
    /// Linear straight RGBA of the bar (default: the text colour, tweens and opacity included).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<[f32; 4]>,
    /// Bar thickness in canvas units, finite and `>= 0` (default `size / 16`). `0` draws nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thickness: Option<f32>,
}

/// Rejects an `underline` or `strike` with a `thickness` that is non-finite or negative, or a
/// non-finite `color` channel (`L1639`, `/underline/thickness`, `/strike/color`, ...).
pub(crate) fn validate_text_decorations(value: &Value, out: &mut Vec<Diagnostic>) {
    for name in ["underline", "strike"] {
        let Some(decoration) = value.get(name) else {
            continue;
        };
        let mut reject = |field: &str, what: String| {
            out.push(
                Diagnostic::new(code::UI_TEXT_DECORATION_INVALID, what)
                    .with_path(format!("/{name}/{field}"))
                    .with_help("fix the field; `ludion explain L1639`"),
            );
        };
        if let Some(thickness) = decoration
            .get("thickness")
            .and_then(Value::as_f64)
            .map(engine_number)
            && !(thickness.is_finite() && thickness >= 0.0)
        {
            reject(
                "thickness",
                format!("the text {name} thickness must be finite and at least 0"),
            );
        }
        if let Some(color) = decoration.get("color").and_then(Value::as_array)
            && color
                .iter()
                .filter_map(Value::as_f64)
                .map(engine_number)
                .any(|channel| !channel.is_finite())
        {
            reject(
                "color",
                format!("the text {name} color must have finite channels"),
            );
        }
    }
}

/// Rejects a `rotation` that is not finite (`L1620`, `/rotation`). Shared by `UiRect`, `UiText` and
/// `UiGroup`.
pub(crate) fn validate_rotation(value: &Value, out: &mut Vec<Diagnostic>) {
    if let Some(rotation) = value
        .get("rotation")
        .and_then(Value::as_f64)
        .map(engine_number)
        && !rotation.is_finite()
    {
        out.push(
            Diagnostic::new(
                code::UI_ROTATION_INVALID,
                "the UI rotation must be finite".to_string(),
            )
            .with_path("/rotation")
            .with_help("give `rotation` a finite number of degrees; `ludion explain L1620`"),
        );
    }
}

fn is_zero_f32(value: &f32) -> bool {
    value.to_bits() == 0.0f32.to_bits()
}

fn is_zero_i32(value: &i32) -> bool {
    *value == 0
}

fn is_zero_u32(value: &u32) -> bool {
    *value == 0
}

fn is_default_center(value: &UiSliceCenter) -> bool {
    *value == UiSliceCenter::default()
}

pub(crate) fn is_zero_u64(value: &u64) -> bool {
    *value == 0
}
pub(crate) fn one_f32() -> f32 {
    1.0
}
pub(crate) fn is_one_f32(value: &f32) -> bool {
    value.to_bits() == 1.0f32.to_bits()
}
fn margin_default() -> f32 {
    48.0
}
fn is_margin_default(value: &f32) -> bool {
    value.to_bits() == 48.0f32.to_bits()
}
fn is_false(value: &bool) -> bool {
    !*value
}
fn is_zero_vec3(value: &[f32; 3]) -> bool {
    value.iter().all(|c| c.to_bits() == 0)
}
pub(crate) fn is_default_ease(value: &UiEase) -> bool {
    *value == UiEase::default()
}
pub(crate) fn is_default_repeat(value: &UiTweenRepeat) -> bool {
    *value == UiTweenRepeat::default()
}
fn is_default_clock(value: &UiClock) -> bool {
    *value == UiClock::default()
}
fn is_default_show(value: &UiAnchorShow) -> bool {
    *value == UiAnchorShow::default()
}
fn is_default_behind(value: &UiAnchorBehind) -> bool {
    *value == UiAnchorBehind::default()
}

fn non_finite(value: &Value) -> bool {
    value
        .as_f64()
        .map(engine_number)
        .is_some_and(|n| !n.is_finite())
}

fn arity_of(field: &str) -> Option<usize> {
    match field {
        "opacity" | "scale" | "rotation" | "glow_width" => Some(1),
        "offset" | "size" => Some(2),
        "color" | "glow_color" => Some(4),
        _ => None,
    }
}

impl SemanticValidate for UiTween {
    /// Rejects a track whose `from`/`to` length is not its field's arity, a non-finite number, or a
    /// negative `duration` (`L1610`, pointers `/tracks/{n}/from`, `/tracks/{n}/to/{i}`,
    /// `/tracks/{n}/duration`). A wrong *shape* is the schema's job.
    fn validate_semantics(value: &Value) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        let mut reject = |pointer: String, what: String| {
            out.push(
                Diagnostic::new(code::UI_TWEEN_INVALID, what)
                    .with_path(pointer)
                    .with_help("fix the track; `ludion explain L1610`"),
            );
        };
        let tracks = value.get("tracks").and_then(Value::as_array);
        for (n, track) in tracks.into_iter().flatten().enumerate() {
            let arity = track
                .get("field")
                .and_then(Value::as_str)
                .and_then(arity_of);
            for key in ["from", "to"] {
                let Some(items) = track.get(key).and_then(Value::as_array) else {
                    continue;
                };
                if let Some(arity) = arity
                    && items.len() != arity
                {
                    reject(
                        format!("/tracks/{n}/{key}"),
                        format!(
                            "track {n} `{key}` has {} numbers but its field takes {arity}",
                            items.len()
                        ),
                    );
                }
                for (i, _) in items.iter().enumerate().filter(|(_, v)| non_finite(v)) {
                    reject(
                        format!("/tracks/{n}/{key}/{i}"),
                        format!("track {n} `{key}` component {i} must be finite"),
                    );
                }
            }
            if let Some(duration) = track.get("duration").and_then(Value::as_f64) {
                let duration = engine_number(duration);
                if !duration.is_finite() || duration < 0.0 {
                    reject(
                        format!("/tracks/{n}/duration"),
                        format!("track {n} `duration` must be finite and at least 0 seconds"),
                    );
                }
            }
        }
        out
    }
}

impl SemanticValidate for UiWorldAnchor {
    /// Rejects a non-finite `world_offset` or `margin`, a negative `margin`, and a `fade` that is not
    /// `0 <= near < far`, and a bad `distance_scale` (`L1611`, pointers `/world_offset/{i}`,
    /// `/margin`, `/fade`, `/distance_scale`). A wrong *shape*
    /// is the schema's job.
    fn validate_semantics(value: &Value) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        let mut reject = |pointer: String, what: String| {
            out.push(
                Diagnostic::new(code::UI_WORLD_ANCHOR_INVALID, what)
                    .with_path(pointer)
                    .with_help("fix the field; `ludion explain L1611`"),
            );
        };
        for (i, _) in value
            .get("world_offset")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .enumerate()
            .filter(|(_, v)| non_finite(v))
        {
            reject(
                format!("/world_offset/{i}"),
                format!("the `UiWorldAnchor` world_offset component {i} must be finite"),
            );
        }
        if let Some(margin) = value.get("margin").and_then(Value::as_f64) {
            let margin = engine_number(margin);
            if !margin.is_finite() || margin < 0.0 {
                reject(
                    "/margin".into(),
                    "the `UiWorldAnchor` margin must be finite and at least 0".into(),
                );
            }
        }
        if let Some(fade) = value.get("fade").and_then(Value::as_array)
            && let [near, far] = fade.as_slice()
            && let (Some(near), Some(far)) = (near.as_f64(), far.as_f64())
        {
            let (near, far) = (engine_number(near), engine_number(far));
            if !(near.is_finite() && far.is_finite() && near >= 0.0 && near < far) {
                reject(
                    "/fade".into(),
                    "the `UiWorldAnchor` fade must be `[near, far]` with 0 <= near < far".into(),
                );
            }
        }
        if let Some(scale) = value.get("distance_scale").and_then(Value::as_array)
            && let [near, far, scale_near, scale_far] = scale.as_slice()
            && let (Some(near), Some(far), Some(scale_near), Some(scale_far)) = (
                near.as_f64(),
                far.as_f64(),
                scale_near.as_f64(),
                scale_far.as_f64(),
            )
        {
            let [near, far, scale_near, scale_far] =
                [near, far, scale_near, scale_far].map(engine_number);
            let finite = [near, far, scale_near, scale_far]
                .iter()
                .all(|v| v.is_finite());
            if !(finite && near >= 0.0 && near < far && scale_near > 0.0 && scale_far > 0.0) {
                reject(
                    "/distance_scale".into(),
                    "the `UiWorldAnchor` distance_scale must be `[near, far, scale_near, scale_far]` \
                     with 0 <= near < far and both scales above 0"
                        .into(),
                );
            }
        }
        out
    }
}

/// `L1612` / `L1613` for a `UiRect`'s `uv_rect` and `slice`, pushed onto `out`. Pointers are relative
/// to the component (`/uv_rect/{i}`, `/slice/border/{i}`, `/slice/scale`, `/uv_rect`, `/slice`).
pub(crate) fn ui_rect_sampling_diagnostics(
    object: &serde_json::Map<String, Value>,
    out: &mut Vec<Diagnostic>,
) {
    let present = |field: &str| object.get(field).is_some_and(|v| !v.is_null());
    let number = |value: &Value| value.as_f64().map(engine_number);
    let mut invalid = |pointer: String, what: String| {
        out.push(
            Diagnostic::new(code::UI_RECT_SAMPLING_INVALID, what)
                .with_path(pointer)
                .with_help("fix the field; `ludion explain L1612`"),
        );
    };
    if let Some(uv) = object.get("uv_rect").and_then(Value::as_array) {
        let values: Vec<Option<f64>> = uv.iter().map(number).collect();
        for (i, value) in values.iter().enumerate() {
            if let Some(v) = value
                && !(v.is_finite() && (0.0..=1.0).contains(v))
            {
                invalid(
                    format!("/uv_rect/{i}"),
                    format!("`uv_rect` component {i} must be finite and within 0..1"),
                );
            }
        }
        if let [Some(u0), Some(v0), Some(u1), Some(v1)] = values.as_slice() {
            for (axis, lo, hi, at) in [("u", u0, u1, 0), ("v", v0, v1, 1)] {
                if lo >= hi {
                    invalid(
                        format!("/uv_rect/{at}"),
                        format!("`uv_rect` needs {axis}0 < {axis}1 so the sub-rect has an area"),
                    );
                }
            }
        }
    }
    if let Some(slice) = object.get("slice").and_then(Value::as_object) {
        let border = slice.get("border").and_then(Value::as_array);
        for (i, v) in border.into_iter().flatten().enumerate() {
            if let Some(v) = number(v)
                && !(v.is_finite() && v >= 0.0)
            {
                invalid(
                    format!("/slice/border/{i}"),
                    format!("`slice.border` component {i} must be finite and at least 0"),
                );
            }
        }
        if let Some(scale) = slice.get("scale").and_then(number)
            && !(scale.is_finite() && scale > 0.0)
        {
            invalid(
                "/slice/scale".into(),
                "`slice.scale` must be finite and above 0".into(),
            );
        }
    }
    let mut ignored = |pointer: &str, what: String, help: &str| {
        out.push(
            Diagnostic::new(code::UI_RECT_SAMPLING_IGNORED, what)
                .with_path(pointer)
                .with_help(help),
        );
    };
    if present("uv_rect") && present("slice") {
        ignored(
            "/uv_rect",
            "this `UiRect` has both `uv_rect` and `slice`; `slice` wins and `uv_rect` is ignored"
                .into(),
            "keep one of the two",
        );
    }
    if !present("texture") && !present("atlas") && !present("view") {
        for field in ["uv_rect", "slice"].into_iter().filter(|f| present(f)) {
            ignored(
                &format!("/{field}"),
                format!("this `UiRect` has no `texture` or `atlas`, so `{field}` is ignored"),
                "add a `texture`, or an `atlas` and `frame`, or remove the field",
            );
        }
    }
}

/// `L1617` for a `UiRect`'s `fill_group` and `fill` beside `group`, pushed onto `out`. Pointers are
/// relative to the component (`/fill_group`, `/fill`).
pub(crate) fn ui_rect_group_diagnostics(
    object: &serde_json::Map<String, Value>,
    out: &mut Vec<Diagnostic>,
) {
    let present = |field: &str| object.get(field).is_some_and(|v| !v.is_null());
    let flag = |field: &str| object.get(field).and_then(Value::as_bool) == Some(true);
    let mut ignored = |pointer: &str, what: &str, help: &str| {
        out.push(
            Diagnostic::new(code::UI_GROUP_IGNORED, what.to_string())
                .with_path(pointer)
                .with_help(help.to_string()),
        );
    };
    if flag("fill_group") && !present("group") {
        ignored(
            "/fill_group",
            "this `UiRect` has `fill_group: true` but no `group`, so it is ignored",
            "set `group`, or drop `fill_group`",
        );
    }
    if flag("fill") && (present("group") || flag("fill_group")) {
        ignored(
            "/fill",
            "this `UiRect` has `fill: true`, so its `group` and `fill_group` are ignored",
            "keep either `fill` or the group fields",
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn group_diag(value: Value) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        ui_rect_group_diagnostics(value.as_object().unwrap(), &mut out);
        out
    }

    #[test]
    fn group_round_trips_and_skips_defaults() {
        let empty: UiGroup = serde_json::from_value(json!({})).unwrap();
        assert_eq!(empty, UiGroup::default());
        assert_eq!(
            serde_json::to_value(&empty).unwrap(),
            json!({ "anchor": "top_left", "offset": [0.0, 0.0], "size": [100.0, 100.0] })
        );
        let full = json!({
            "anchor": "top_right", "offset": [-24.0, 24.0], "size": [360.0, 360.0],
            "scale": 0.5, "opacity": 0.25, "visible": false,
            "group": { "index": 2, "generation": 0 }
        });
        let parsed: UiGroup = serde_json::from_value(full.clone()).unwrap();
        assert_eq!(serde_json::to_value(&parsed).unwrap(), full);
    }

    #[test]
    fn group_clip_round_trips_in_both_spellings() {
        for clip in [
            json!("rect"),
            json!("circle"),
            json!({ "rounded_rect": { "corner_radius": 12.0 } }),
        ] {
            let value = json!({
                "anchor": "top_left", "offset": [0.0, 0.0], "size": [100.0, 100.0], "clip": clip
            });
            let parsed: UiGroup = serde_json::from_value(value.clone()).unwrap();
            assert!(!parsed.clip.is_none());
            assert_eq!(serde_json::to_value(&parsed).unwrap(), value);
        }
        let absent = serde_json::to_value(UiGroup::default()).unwrap();
        assert!(absent.get("clip").is_none());
    }

    #[test]
    fn group_clip_corner_radius_is_l1614() {
        for radius in [-1.0, -0.001] {
            let value = json!({ "clip": { "rounded_rect": { "corner_radius": radius } } });
            let out = UiGroup::validate_semantics(&value);
            assert_eq!(
                pointers(&out, "L1614"),
                ["/clip/rounded_rect/corner_radius"],
                "{value}"
            );
        }
        let ok = json!({ "clip": { "rounded_rect": { "corner_radius": 0.0 } } });
        assert!(UiGroup::validate_semantics(&ok).is_empty());
    }

    #[test]
    fn a_non_finite_span_inset_is_l1614_and_a_negative_one_is_fine() {
        let out = UiSpan::validate_semantics(&json!({ "x": [0.0, 1e300], "y": [-1e300, 0.0] }));
        assert_eq!(pointers(&out, "L1614"), ["/x/1", "/y/0"]);
        let bleed = json!({ "x": [-20.0, -20.0] });
        assert!(UiSpan::validate_semantics(&bleed).is_empty());
    }

    #[test]
    fn a_non_finite_or_negative_slot_grow_is_l1623() {
        for bad in [json!(-1.0), json!(1e300)] {
            let out = UiSlot::validate_semantics(&json!({ "grow": bad }));
            assert_eq!(pointers(&out, "L1623"), ["/grow"]);
        }
        assert!(UiSlot::validate_semantics(&json!({ "grow": 0.0 })).is_empty());
    }

    #[test]
    fn layout_round_trips_and_skips_defaults() {
        let empty: UiLayout = serde_json::from_value(json!({})).unwrap();
        assert_eq!(empty, UiLayout::default());
        assert_eq!(
            serde_json::to_value(&empty).unwrap(),
            json!({ "direction": "column", "gap": 0.0, "padding": 0.0 })
        );
        let full = json!({
            "direction": "grid", "columns": 6, "gap": 8.0, "padding": 12.0,
            "fit": "both", "scroll": 40.0
        });
        let parsed: UiLayout = serde_json::from_value(full.clone()).unwrap();
        assert_eq!(serde_json::to_value(&parsed).unwrap(), full);
        assert!(UiLayout::validate_semantics(&full).is_empty());
        assert!(UiLayout::validate_semantics(&json!({})).is_empty());
    }

    #[test]
    fn layout_gap_padding_and_wheel_step_are_l1623() {
        for field in ["gap", "padding", "wheel_step"] {
            for bad in [json!(-1.0), json!(1e300)] {
                let value = json!({ field: bad });
                let out = UiLayout::validate_semantics(&value);
                assert_eq!(pointers(&out, "L1623"), [format!("/{field}")], "{value}");
            }
            assert!(UiLayout::validate_semantics(&json!({ field: 0.0 })).is_empty());
        }
    }

    #[test]
    fn scroll_bar_empty_is_the_default_and_valid() {
        let empty: UiScrollBar = serde_json::from_value(json!({})).unwrap();
        assert_eq!(empty, UiScrollBar::default());
        assert!(UiScrollBar::validate_semantics(&json!({})).is_empty());
        let full = json!({
            "width": 6.0, "min_thumb": 0.0, "corner_radius": 0.0,
            "track_color": [0.0, 0.0, 0.0, 0.0], "thumb_color": [1.0, 0.5, 0.0, 1.0]
        });
        let parsed: UiScrollBar = serde_json::from_value(full.clone()).unwrap();
        assert_eq!(serde_json::to_value(&parsed).unwrap(), full);
        assert!(UiScrollBar::validate_semantics(&full).is_empty());
    }

    #[test]
    fn scroll_bar_bad_fields_are_l1698() {
        for (field, bad) in [
            ("width", json!(0.0)),
            ("width", json!(-2.0)),
            ("width", json!(1e300)),
            ("min_thumb", json!(-1.0)),
            ("min_thumb", json!(1e300)),
            ("corner_radius", json!(-0.5)),
            ("corner_radius", json!(1e300)),
            ("track_color", json!([0.0, 0.0, 0.0, 1e300])),
            ("thumb_color", json!([1e300, 0.0, 0.0, 1.0])),
        ] {
            let value = json!({ field: bad });
            let out = UiScrollBar::validate_semantics(&value);
            assert_eq!(pointers(&out, "L1698"), [format!("/{field}")], "{value}");
        }
        for field in ["min_thumb", "corner_radius"] {
            assert!(UiScrollBar::validate_semantics(&json!({ field: 0.0 })).is_empty());
        }
    }

    #[test]
    fn layout_wheel_step_round_trips_and_skips_its_default() {
        for step in [0.0, 25.0] {
            let value =
                json!({ "direction": "column", "gap": 0.0, "padding": 0.0, "wheel_step": step });
            let parsed: UiLayout = serde_json::from_value(value.clone()).unwrap();
            assert_eq!(parsed.wheel_step, step);
            assert_eq!(serde_json::to_value(&parsed).unwrap(), value);
        }
        let explicit: UiLayout = serde_json::from_value(json!({ "wheel_step": 40.0 })).unwrap();
        assert_eq!(explicit, UiLayout::default());
        assert!(
            serde_json::to_value(&explicit)
                .unwrap()
                .get("wheel_step")
                .is_none()
        );
    }

    #[test]
    fn layout_non_finite_scroll_is_l1623() {
        let out = UiLayout::validate_semantics(&json!({ "scroll": 1e300 }));
        assert_eq!(pointers(&out, "L1623"), ["/scroll"]);
        assert!(UiLayout::validate_semantics(&json!({ "scroll": -50.0 })).is_empty());
    }

    #[test]
    fn layout_zero_columns_is_l1623_only_on_a_grid() {
        let out = UiLayout::validate_semantics(&json!({ "direction": "grid", "columns": 0 }));
        assert_eq!(pointers(&out, "L1623"), ["/columns"]);
        for value in [
            json!({ "columns": 0 }),
            json!({ "direction": "column", "columns": 0 }),
            json!({ "direction": "row", "columns": 0 }),
        ] {
            assert!(UiLayout::validate_semantics(&value).is_empty(), "{value}");
        }
    }

    #[test]
    fn rect_without_group_fields_serializes_as_before() {
        let rect = serde_json::to_value(crate::UiRect::default()).unwrap();
        assert!(rect.get("group").is_none() && rect.get("fill_group").is_none());
        let text = serde_json::to_value(crate::UiText::default()).unwrap();
        assert!(text.get("group").is_none());
        let list = serde_json::to_value(crate::UiList::default()).unwrap();
        assert!(list.get("group").is_none());
    }

    #[test]
    fn group_scale_and_opacity_are_l1614() {
        for (value, pointer) in [
            (json!({ "scale": 0.0 }), "/scale"),
            (json!({ "scale": -1.0 }), "/scale"),
            (json!({ "opacity": 1.5 }), "/opacity"),
            (json!({ "opacity": -0.1 }), "/opacity"),
        ] {
            let out = UiGroup::validate_semantics(&value);
            assert_eq!(pointers(&out, "L1614"), [pointer], "{value}");
        }
        let out = UiGroup::validate_semantics(&json!({ "size": [0.0, 10.0] }));
        assert_eq!(pointers(&out, "L1118"), ["/size/0"]);
        assert!(UiGroup::validate_semantics(&json!({ "scale": 2.0, "opacity": 0.0 })).is_empty());
        assert!(UiGroup::validate_semantics(&json!({})).is_empty());
    }

    #[test]
    fn fill_group_without_group_and_fill_beside_group_are_l1617() {
        let d = group_diag(json!({ "fill_group": true }));
        assert_eq!(pointers(&d, "L1617"), ["/fill_group"]);
        let d = group_diag(json!({ "fill": true, "group": { "index": 1, "generation": 0 } }));
        assert_eq!(pointers(&d, "L1617"), ["/fill"]);
        let d = group_diag(json!({
            "fill_group": true, "group": { "index": 1, "generation": 0 }
        }));
        assert!(d.is_empty());
        assert!(group_diag(json!({})).is_empty());
    }

    fn sampling(value: Value) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        ui_rect_sampling_diagnostics(value.as_object().unwrap(), &mut out);
        out
    }

    fn pointers(diagnostics: &[Diagnostic], code: &str) -> Vec<String> {
        diagnostics
            .iter()
            .filter(|d| d.code.as_str() == code)
            .map(|d| d.path.clone().unwrap_or_default())
            .collect()
    }

    #[test]
    fn slice_round_trips_and_skips_defaults() {
        let parsed: UiSlice =
            serde_json::from_value(json!({ "border": [1.0, 2.0, 3.0, 4.0] })).unwrap();
        assert_eq!(parsed.scale, 1.0);
        assert_eq!(parsed.center, UiSliceCenter::Stretch);
        assert_eq!(
            serde_json::to_value(&parsed).unwrap(),
            json!({ "border": [1.0, 2.0, 3.0, 4.0] })
        );
        let full = json!({ "border": [1.0, 2.0, 3.0, 4.0], "scale": 2.0, "center": "hidden" });
        let parsed: UiSlice = serde_json::from_value(full.clone()).unwrap();
        assert_eq!(serde_json::to_value(&parsed).unwrap(), full);
    }

    #[test]
    fn sampling_valid_fields_add_nothing() {
        assert!(
            sampling(json!({ "texture": "a.png", "uv_rect": [0.0, 0.0, 0.5, 1.0] })).is_empty()
        );
        assert!(
            sampling(
                json!({ "atlas": "a.atlas", "slice": { "border": [4, 4, 4, 4], "scale": 2.0 } })
            )
            .is_empty()
        );
        assert!(sampling(json!({})).is_empty());
    }

    #[test]
    fn sampling_invalid_pointers() {
        let d = sampling(json!({ "texture": "a.png", "uv_rect": [0.0, 0.0, 1.5, 1.0] }));
        assert_eq!(pointers(&d, "L1612"), ["/uv_rect/2"]);
        let d = sampling(json!({ "texture": "a.png", "uv_rect": [0.5, 0.0, 0.5, 0.2] }));
        assert_eq!(pointers(&d, "L1612"), ["/uv_rect/0"]);
        let d = sampling(json!({ "texture": "a.png", "uv_rect": [0.0, 0.5, 1.0, 0.25] }));
        assert_eq!(pointers(&d, "L1612"), ["/uv_rect/1"]);
        let d = sampling(
            json!({ "texture": "a.png", "slice": { "border": [1, -1, 1, 1], "scale": 0.0 } }),
        );
        assert_eq!(pointers(&d, "L1612"), ["/slice/border/1", "/slice/scale"]);
    }

    #[test]
    fn sampling_ignored_cases() {
        let d = sampling(json!({
            "texture": "a.png",
            "uv_rect": [0.0, 0.0, 0.5, 1.0],
            "slice": { "border": [1, 1, 1, 1] }
        }));
        assert_eq!(pointers(&d, "L1613"), ["/uv_rect"]);
        let d = sampling(
            json!({ "uv_rect": [0.0, 0.0, 0.5, 1.0], "slice": { "border": [1, 1, 1, 1] } }),
        );
        assert_eq!(pointers(&d, "L1613"), ["/uv_rect", "/uv_rect", "/slice"]);
    }

    #[test]
    fn from_actions_reads_the_map_and_falls_back_per_field() {
        use ludion_core::time::TickRate;
        use ludion_sim::InputEvent;
        use ludion_sim::actions::{ActionMap, InputActionsDoc};

        let doc: InputActionsDoc = serde_json::from_value(json!({
            "actions": { "ui_next": { "kind": "button", "bindings": [{ "key": "S" }] } }
        }))
        .unwrap();
        let mut actions = Actions::new(ActionMap::compile(&doc, TickRate::DEFAULT).unwrap());
        let mut input = InputState::default();
        input.begin_tick();
        input.apply(InputEvent::KeyDown { key: Key::S });
        input.apply(InputEvent::KeyDown { key: Key::Up });
        actions.resolve(&input);
        let nav = UiNav::from_actions(&actions, &input);
        assert!(nav.next, "the rebound key reads");
        assert!(
            nav.prev,
            "an undefined `ui_prev` falls back to the default Up key"
        );
        assert!(!nav.activate);
        assert!(
            actions.take_unknown().is_empty(),
            "from_actions never reports L4270"
        );
    }

    #[test]
    fn from_actions_reads_ui_back() {
        use ludion_core::time::TickRate;
        use ludion_sim::InputEvent;
        use ludion_sim::actions::{ActionMap, InputActionsDoc};

        let doc: InputActionsDoc = serde_json::from_value(json!({
            "actions": { "ui_back": { "kind": "button", "bindings": [{ "key": "B" }] } }
        }))
        .unwrap();
        let mut actions = Actions::new(ActionMap::compile(&doc, TickRate::DEFAULT).unwrap());
        let mut input = InputState::default();
        input.begin_tick();
        input.apply(InputEvent::KeyDown { key: Key::B });
        actions.resolve(&input);
        assert!(
            UiNav::from_actions(&actions, &input).back,
            "the rebound key reads"
        );

        // Escape is the default only while `ui_back` is undefined.
        let mut input = InputState::default();
        input.begin_tick();
        input.apply(InputEvent::KeyDown { key: Key::Escape });
        actions.resolve(&input);
        assert!(!UiNav::from_actions(&actions, &input).back);
    }

    #[test]
    fn focus_components_round_trip_and_skip_defaults() {
        let focus: UiFocus = serde_json::from_value(json!({})).unwrap();
        assert_eq!(focus, UiFocus::default());
        let group: UiFocusGroup = serde_json::from_value(json!({})).unwrap();
        assert_eq!(serde_json::to_value(group).unwrap(), json!({}));
        let state: UiFocusState = serde_json::from_value(json!({})).unwrap();
        assert_eq!(serde_json::to_value(state).unwrap(), json!({}));
        let full = json!({
            "focused": { "index": 7, "generation": 0 }, "held": "left", "held_ticks": 3,
            "scrolled": true, "edited": { "index": 7, "generation": 0 }, "edited_value": 0.5,
            "held_on": { "index": 7, "generation": 0 }, "grabbed": { "index": 7, "generation": 0 }
        });
        let parsed: UiFocusState = serde_json::from_value(full.clone()).unwrap();
        assert_eq!(parsed.held, Some(UiFocusDir::Left));
        assert_eq!(parsed.edited, parsed.focused);
        assert_eq!(parsed.edited_value, Some(0.5));
        assert_eq!(parsed.held_on, parsed.focused);
        assert_eq!(parsed.grabbed, parsed.focused);
        assert_eq!(serde_json::to_value(parsed).unwrap(), full);
        let item: UiFocusable = serde_json::from_value(json!({})).unwrap();
        assert_eq!(serde_json::to_value(item).unwrap(), json!({}));
        assert!(UiFocus::validate_semantics(&json!({})).is_empty());
    }

    #[test]
    fn pointer_state_round_trips_and_skips_defaults() {
        let state: UiPointerState = serde_json::from_value(json!({})).unwrap();
        assert_eq!(state, UiPointerState::default());
        assert_eq!(serde_json::to_value(state).unwrap(), json!({}));
        let full = json!({
            "hovered": { "index": 4, "generation": 0 },
            "item": { "index": 3, "generation": 0 },
            "line": 2,
            "press": { "index": 4, "generation": 0 },
            "consumed": true,
            "drag_source": { "index": 3, "generation": 0 },
            "drag_from": [12.0, 34.0],
            "dragging": true,
            "drop_hover": { "index": 7, "generation": 0 },
            "drag_ghost": { "index": 8, "generation": 0 },
            "thumb_grab": 4.0,
            "grabbed_slider": { "index": 9, "generation": 0 },
            "edited": { "index": 9, "generation": 0 },
            "edited_value": 0.5,
            "wheel_rest": -0.25
        });
        let parsed: UiPointerState = serde_json::from_value(full.clone()).unwrap();
        assert!(parsed.consumed);
        assert_eq!(parsed.line, Some(2));
        assert_eq!(parsed.drag_from, Some([12.0, 34.0]));
        assert!(parsed.dragging);
        assert_eq!(parsed.grabbed_slider, parsed.edited);
        assert_eq!(parsed.edited_value, Some(0.5));
        assert_eq!(serde_json::to_value(parsed).unwrap(), full);
    }

    #[test]
    fn drag_bad_fields_are_l1628() {
        for (field, bad) in [
            ("payload", json!("")),
            ("threshold", json!(0.0)),
            ("threshold", json!(-1.0)),
            ("threshold", json!(1e300)),
        ] {
            let mut value = json!({ "payload": "shoot" });
            value[field] = bad;
            let out = UiDraggable::validate_semantics(&value);
            assert_eq!(pointers(&out, "L1628"), [format!("/{field}")], "{value}");
        }
        let ok = json!({ "payload": "shoot", "threshold": 0.5 });
        assert!(UiDraggable::validate_semantics(&ok).is_empty());

        let none = UiDropTarget::validate_semantics(&json!({ "accepts": [] }));
        assert_eq!(pointers(&none, "L1628"), ["/accepts"]);
        let blank = UiDropTarget::validate_semantics(&json!({ "accepts": ["shoot", ""] }));
        assert_eq!(pointers(&blank, "L1628"), ["/accepts/1"]);
        assert!(UiDropTarget::validate_semantics(&json!({ "accepts": ["shoot"] })).is_empty());
    }

    #[test]
    fn draggable_skips_its_default_threshold() {
        let value = json!({ "payload": "shoot" });
        let parsed: UiDraggable = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(parsed).unwrap(), value);
    }

    #[test]
    fn pointer_from_input_reads_left_button_edges_and_level() {
        use ludion_sim::{InputEvent, MouseButton};

        let mut input = InputState::default();
        input.begin_tick();
        input.apply(InputEvent::MouseMove {
            position: [12.0, 34.0],
        });
        input.apply(InputEvent::MouseDown {
            button: MouseButton::Left,
        });
        let down = UiPointer::from_input(&input, (1920, 1080));
        assert_eq!(down.position, [12.0, 34.0]);
        assert_eq!(down.viewport, (1920, 1080));
        assert!(down.pressed && down.held && !down.released);

        input.begin_tick();
        let held = UiPointer::from_input(&input, (1920, 1080));
        assert!(!held.pressed && held.held && !held.released);

        input.begin_tick();
        input.apply(InputEvent::MouseUp {
            button: MouseButton::Left,
        });
        let up = UiPointer::from_input(&input, (1920, 1080));
        assert!(!up.pressed && !up.held && up.released);

        input.begin_tick();
        input.apply(InputEvent::MouseDown {
            button: MouseButton::Right,
        });
        let right = UiPointer::from_input(&input, (1920, 1080));
        assert!(!right.pressed && !right.held && !right.released);
        assert!(!right.coarse);

        input.apply(InputEvent::KeyDown { key: Key::Shift });
        assert!(UiPointer::from_input(&input, (1920, 1080)).coarse);
        input.apply(InputEvent::KeyUp { key: Key::Shift });
        input.apply(InputEvent::GamepadButtonDown {
            button: GamepadButton::LeftTrigger,
        });
        assert!(UiPointer::from_input(&input, (1920, 1080)).coarse);
    }

    #[test]
    fn pointer_from_input_leaves_outside_the_window_unless_the_button_is_down() {
        use ludion_sim::{InputEvent, MouseButton};

        let read = |input: &InputState| UiPointer::from_input(input, (1920, 1080));
        let gone = |p: UiPointer| p.position.iter().all(|c| c.is_nan()) && p.wheel == [0.0; 2];
        let button = MouseButton::Left;
        let mut input = InputState::default();
        input.begin_tick();
        input.apply(InputEvent::MouseMove {
            position: [12.0, 34.0],
        });
        input.apply(InputEvent::CursorInside { inside: false });
        input.apply(InputEvent::MouseWheel { delta: [0.0, -1.0] });
        assert!(gone(read(&input)));

        input.begin_tick();
        input.apply(InputEvent::MouseDown { button });
        assert_eq!(read(&input).position, [12.0, 34.0]);
        input.begin_tick();
        assert_eq!(read(&input).position, [12.0, 34.0]);
        input.begin_tick();
        input.apply(InputEvent::MouseUp { button });
        let up = read(&input);
        assert!(up.released);
        assert_eq!(up.position, [12.0, 34.0]);
        input.begin_tick();
        assert!(gone(read(&input)));

        input.apply(InputEvent::MouseDown { button });
        input.apply(InputEvent::MouseUp { button });
        assert_eq!(read(&input).position, [12.0, 34.0], "a tap");

        input.begin_tick();
        input.apply(InputEvent::CursorInside { inside: true });
        assert_eq!(read(&input).position, [12.0, 34.0]);
    }

    #[test]
    fn focus_bad_numbers_are_l1624() {
        let cases = [
            ("repeat_delay", json!(-0.1)),
            ("repeat_delay", json!(1e300)),
            ("repeat_interval", json!(0.0)),
            ("repeat_interval", json!(-1.0)),
            ("deadzone", json!(1.0)),
            ("deadzone", json!(-0.1)),
        ];
        for (field, bad) in cases {
            let value = json!({ field: bad });
            let out = UiFocus::validate_semantics(&value);
            assert_eq!(pointers(&out, "L1624"), [format!("/{field}")], "{value}");
        }
        let ok = json!({ "repeat_delay": 0.0, "repeat_interval": 0.01, "deadzone": 0.99 });
        assert!(UiFocus::validate_semantics(&ok).is_empty());
    }

    #[test]
    fn focus_nav_shift_tab_is_prev_not_next() {
        use ludion_sim::InputEvent;

        let mut input = InputState::default();
        input.begin_tick();
        input.apply(InputEvent::KeyDown { key: Key::Tab });
        let nav = UiFocusNav::from_input(&input);
        assert!(nav.next_group && !nav.prev_group);

        let mut input = InputState::default();
        input.begin_tick();
        input.apply(InputEvent::KeyDown { key: Key::Shift });
        input.apply(InputEvent::KeyDown { key: Key::Tab });
        let nav = UiFocusNav::from_input(&input);
        assert!(nav.prev_group && !nav.next_group);

        let mut input = InputState::default();
        input.begin_tick();
        input.apply(InputEvent::GamepadButtonDown {
            button: GamepadButton::LeftShoulder,
        });
        assert!(UiFocusNav::from_input(&input).prev_group);
    }

    #[test]
    fn focus_nav_directions_are_levels_and_edges_are_edges() {
        use ludion_sim::{GamepadAxis, InputEvent};

        let mut input = InputState::default();
        input.begin_tick();
        input.apply(InputEvent::GamepadButtonDown {
            button: GamepadButton::DpadLeft,
        });
        input.apply(InputEvent::KeyDown { key: Key::Enter });
        input.apply(InputEvent::GamepadAxis {
            axis: GamepadAxis::LeftStickX,
            value: 0.75,
        });
        let first = UiFocusNav::from_input(&input);
        assert!(first.left && first.activate);
        assert_eq!(first.stick[0], 0.75);
        input.begin_tick();
        let second = UiFocusNav::from_input(&input);
        assert!(
            second.left,
            "a held direction is a level on the second tick"
        );
        assert!(!second.activate, "activate is an edge");
    }

    #[test]
    fn focus_nav_from_actions_falls_back_per_field() {
        use ludion_core::time::TickRate;
        use ludion_sim::InputEvent;
        use ludion_sim::actions::{ActionMap, InputActionsDoc};

        let doc: InputActionsDoc = serde_json::from_value(json!({
            "actions": {
                "ui_right": { "kind": "button", "bindings": [{ "key": "D" }] },
                "ui_next_group": { "kind": "button", "bindings": [{ "key": "E" }] }
            }
        }))
        .unwrap();
        let mut actions = Actions::new(ActionMap::compile(&doc, TickRate::DEFAULT).unwrap());
        let mut input = InputState::default();
        input.begin_tick();
        input.apply(InputEvent::KeyDown { key: Key::D });
        input.apply(InputEvent::KeyDown { key: Key::E });
        input.apply(InputEvent::KeyDown { key: Key::Up });
        input.apply(InputEvent::KeyDown { key: Key::Shift });
        actions.resolve(&input);
        let nav = UiFocusNav::from_actions(&actions, &input);
        assert!(nav.right && nav.next_group, "the rebound keys read");
        assert!(nav.up, "an undefined `ui_prev` falls back to the Up key");
        assert!(nav.coarse, "an undefined `ui_coarse` falls back to Shift");
        input.begin_tick();
        actions.resolve(&input);
        let nav = UiFocusNav::from_actions(&actions, &input);
        assert!(nav.right, "`ui_right` is read as held");
        assert!(!nav.next_group, "`ui_next_group` is read as pressed");

        // Tab is the default only while `ui_next_group` is undefined.
        let mut input = InputState::default();
        input.begin_tick();
        input.apply(InputEvent::KeyDown { key: Key::Tab });
        actions.resolve(&input);
        assert!(!UiFocusNav::from_actions(&actions, &input).next_group);

        // A defined `ui_coarse` replaces Shift.
        let doc: InputActionsDoc = serde_json::from_value(json!({
            "actions": { "ui_coarse": { "kind": "button", "bindings": [{ "key": "C" }] } }
        }))
        .unwrap();
        let mut actions = Actions::new(ActionMap::compile(&doc, TickRate::DEFAULT).unwrap());
        let mut input = InputState::default();
        input.begin_tick();
        input.apply(InputEvent::KeyDown { key: Key::Shift });
        actions.resolve(&input);
        assert!(!UiFocusNav::from_actions(&actions, &input).coarse);
        input.begin_tick();
        input.apply(InputEvent::KeyDown { key: Key::C });
        actions.resolve(&input);
        assert!(UiFocusNav::from_actions(&actions, &input).coarse);
    }

    #[test]
    fn shift_and_the_left_trigger_are_coarse() {
        use ludion_sim::{GamepadAxis, InputEvent, TRIGGER_THRESHOLD};

        let coarse = |event: InputEvent| {
            let mut input = InputState::default();
            input.begin_tick();
            input.apply(event);
            UiFocusNav::from_input(&input).coarse
        };
        let trigger = |value: f32| InputEvent::GamepadAxis {
            axis: GamepadAxis::LeftTrigger,
            value,
        };
        assert!(!UiFocusNav::from_input(&InputState::default()).coarse);
        assert!(coarse(InputEvent::KeyDown { key: Key::Shift }));
        assert!(coarse(trigger(TRIGGER_THRESHOLD)));
        assert!(coarse(trigger(1.0)));
        assert!(!coarse(trigger(TRIGGER_THRESHOLD - 0.01)));

        let mut input = InputState::default();
        input.begin_tick();
        input.apply(InputEvent::KeyDown { key: Key::Shift });
        input.apply(InputEvent::KeyDown { key: Key::Tab });
        let nav = UiFocusNav::from_input(&input);
        assert!(nav.prev_group && !nav.next_group && nav.coarse);
    }

    fn tween(track: Value) -> Value {
        json!({ "tracks": [track] })
    }

    #[test]
    fn tween_round_trips_and_skips_defaults() {
        let value =
            json!({ "tracks": [{ "field": "offset", "from": [0.0, 1.0], "to": [2.0, 3.0] }] });
        let parsed: UiTween = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(parsed.tracks[0].duration, 1.0);
        assert_eq!(parsed.tracks[0].clock, UiClock::Real);
        assert_eq!(serde_json::to_value(&parsed).unwrap(), value);
    }

    #[test]
    fn anchor_round_trips_and_skips_defaults() {
        let value = json!({ "target": { "index": 4, "generation": 0 } });
        let parsed: UiWorldAnchor = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(&parsed).unwrap(), value);
        let full = json!({
            "target": { "index": 4, "generation": 0 }, "world_offset": [0.0, 2.0, 0.0], "show": "on_screen",
            "behind": "hide", "margin": 10.0, "fade": [1.0, 5.0]
        });
        let parsed: UiWorldAnchor = serde_json::from_value(full.clone()).unwrap();
        assert_eq!(serde_json::to_value(&parsed).unwrap(), full);
    }

    #[test]
    fn anchor_w7_fields_round_trip_and_new_serializes_only_the_target() {
        let full = json!({
            "target": { "index": 4, "generation": 0 }, "rotate_toward": true,
            "distance_scale": [0.0, 20.0, 1.0, 0.5], "camera": { "index": 9, "generation": 1 }
        });
        let parsed: UiWorldAnchor = serde_json::from_value(full.clone()).unwrap();
        assert!(parsed.rotate_toward);
        assert_eq!(parsed.distance_scale, Some([0.0, 20.0, 1.0, 0.5]));
        assert_eq!(serde_json::to_value(&parsed).unwrap(), full);
        let target = parsed.target;
        assert_eq!(
            serde_json::to_value(UiWorldAnchor::new(target)).unwrap(),
            json!({ "target": { "index": 4, "generation": 0 } })
        );
    }

    #[test]
    fn anchor_distance_scale_is_l1611() {
        let at = |scale: Value| json!({ "target": { "index": 1, "generation": 0 }, "distance_scale": scale });
        for value in [
            at(json!([1.0, 1.0, 1.0, 1.0])),
            at(json!([5.0, 2.0, 1.0, 1.0])),
            at(json!([-1.0, 2.0, 1.0, 1.0])),
            at(json!([0.0, 2.0, 0.0, 1.0])),
            at(json!([0.0, 2.0, 1.0, -1.0])),
            at(json!([0.0, 1e60, 1.0, 1.0])),
        ] {
            let out = UiWorldAnchor::validate_semantics(&value);
            assert_eq!(out.len(), 1, "{value}");
            assert_eq!(out[0].code, code::UI_WORLD_ANCHOR_INVALID);
            assert_eq!(out[0].path.as_deref(), Some("/distance_scale"));
        }
        assert!(UiWorldAnchor::validate_semantics(&at(json!([0.0, 20.0, 1.0, 0.5]))).is_empty());
    }

    #[test]
    fn tween_arity_non_finite_and_duration_are_l1610() {
        let bad = [
            tween(json!({ "field": "color", "from": [0.0], "to": [1.0, 1.0, 1.0, 1.0] })),
            tween(json!({ "field": "opacity", "from": [0.0], "to": [1.0], "duration": -1.0 })),
        ];
        for value in bad {
            let out = UiTween::validate_semantics(&value);
            assert_eq!(out.len(), 1, "{value}");
            assert_eq!(out[0].code, code::UI_TWEEN_INVALID);
        }
        let out = UiTween::validate_semantics(&tween(
            json!({ "field": "opacity", "from": [0.0], "to": [1.0], "duration": 0.0 }),
        ));
        assert!(out.is_empty());
        let out = UiTween::validate_semantics(&tween(
            json!({ "field": "color", "from": [0.0], "to": [1.0, 1.0] }),
        ));
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].path.as_deref(), Some("/tracks/0/from"));
    }

    #[test]
    fn a_glow_width_track_parses_with_arity_one() {
        let value = tween(json!({ "field": "glow_width", "from": [0.0], "to": [12.0] }));
        let parsed: UiTween = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(parsed.tracks[0].field, UiTweenField::GlowWidth);
        assert_eq!(parsed.tracks[0].field.arity(), 1);
        assert_eq!(UiTweenField::GlowColor.arity(), 4);
        assert_eq!(serde_json::to_value(&parsed).unwrap(), value);
        assert!(UiTween::validate_semantics(&value).is_empty());
        let bad = tween(json!({ "field": "glow_width", "from": [0.0, 1.0], "to": [12.0] }));
        assert_eq!(UiTween::validate_semantics(&bad).len(), 1);
    }

    #[test]
    fn a_two_number_rotation_track_is_l1610() {
        let out = UiTween::validate_semantics(&tween(
            json!({ "field": "rotation", "from": [0.0, 0.0], "to": [90.0] }),
        ));
        assert_eq!(out.len(), 1, "{out:?}");
        assert_eq!(out[0].code, code::UI_TWEEN_INVALID);
        assert_eq!(out[0].path.as_deref(), Some("/tracks/0/from"));
    }

    #[test]
    fn anchor_margin_and_fade_are_l1611() {
        for value in [
            json!({ "target": { "index": 1, "generation": 0 }, "margin": -1.0 }),
            json!({ "target": { "index": 1, "generation": 0 }, "fade": [5.0, 5.0] }),
            json!({ "target": { "index": 1, "generation": 0 }, "fade": [-1.0, 5.0] }),
        ] {
            let out = UiWorldAnchor::validate_semantics(&value);
            assert_eq!(out.len(), 1, "{value}");
            assert_eq!(out[0].code, code::UI_WORLD_ANCHOR_INVALID);
        }
        assert!(
            UiWorldAnchor::validate_semantics(
                &json!({ "target": { "index": 1, "generation": 0 }, "fade": [0.0, 5.0] })
            )
            .is_empty()
        );
    }

    #[test]
    fn every_ease_is_exact_at_its_ends() {
        for ease in [
            UiEase::Linear,
            UiEase::Smooth,
            UiEase::Step,
            UiEase::InQuad,
            UiEase::OutQuad,
            UiEase::InOutQuad,
            UiEase::InCubic,
            UiEase::OutCubic,
            UiEase::InOutCubic,
            UiEase::OutBack,
        ] {
            assert_eq!(ease.apply(0.0), 0.0, "{ease:?}");
            assert_eq!(ease.apply(1.0), 1.0, "{ease:?}");
        }
        assert_eq!(UiEase::Step.apply(0.99), 0.0);
        assert_eq!(UiEase::Smooth.apply(0.5), 0.5);
        assert_eq!(UiEase::InOutQuad.apply(0.5), 0.5);
        assert_eq!(UiEase::InOutCubic.apply(0.5), 0.5);
    }
}
