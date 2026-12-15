//! Input scripts and per-tick input state.
//!
//! Input reaches the simulation as **data addressed to frame indices**, never as live OS events:
//! an [`InputScript`] is a serializable list of [`ScriptedInput`]s ("frame 10: key `W` down"),
//! and the driver applies every event addressed to frame *N* at the start of tick *N*, before any
//! system runs. Systems then read the resulting [`InputState`] resource. Because the script is
//! plain data and application happens at a fixed point in the tick, a scripted run is exactly
//! reproducible — this is the substrate `ludion replay` and scripted gameplay tests stand on.
//!
//! This module is deliberately serde-only: no YAML, no OS input backend, no wall clock. Types
//! serialize to JSON-compatible shapes so scripts can travel through the wire protocol and the
//! replay format unchanged.

use core::f32::consts::FRAC_1_SQRT_2;
use ludion_core::codes::code;
use ludion_core::collections::StableSet;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::math;
use ludion_core::time::FrameIndex;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// A key on the keyboard, as an abstract, layout-independent name.
///
/// This is the full keyboard (letters, digits, arrows, function keys, punctuation, editing and
/// numpad keys, and the folded modifiers); variants are only ever appended. A new variant changes the
/// replay content hash (it covers the input event schema), so every committed replay is re-recorded with it. The serde form
/// is the variant name as a string (`"W"`, `"Left"`, `"Space"`), which is what appears in scripts
/// and on the wire.
///
/// # Example
/// ```
/// use ludion_sim::Key;
/// assert_eq!(serde_json::to_string(&Key::Left).unwrap(), "\"Left\"");
/// ```
#[derive(
    Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize, JsonSchema,
)]
pub enum Key {
    /// The `A` key.
    A,
    /// The `B` key.
    B,
    /// The `C` key.
    C,
    /// The `D` key.
    D,
    /// The `E` key.
    E,
    /// The `F` key.
    F,
    /// The `G` key.
    G,
    /// The `H` key.
    H,
    /// The `I` key.
    I,
    /// The `J` key.
    J,
    /// The `K` key.
    K,
    /// The `L` key.
    L,
    /// The `M` key.
    M,
    /// The `N` key.
    N,
    /// The `O` key.
    O,
    /// The `P` key.
    P,
    /// The `Q` key.
    Q,
    /// The `R` key.
    R,
    /// The `S` key.
    S,
    /// The `T` key.
    T,
    /// The `U` key.
    U,
    /// The `V` key.
    V,
    /// The `W` key.
    W,
    /// The `X` key.
    X,
    /// The `Y` key.
    Y,
    /// The `Z` key.
    Z,
    /// The `0` key on the main row.
    Digit0,
    /// The `1` key on the main row.
    Digit1,
    /// The `2` key on the main row.
    Digit2,
    /// The `3` key on the main row.
    Digit3,
    /// The `4` key on the main row.
    Digit4,
    /// The `5` key on the main row.
    Digit5,
    /// The `6` key on the main row.
    Digit6,
    /// The `7` key on the main row.
    Digit7,
    /// The `8` key on the main row.
    Digit8,
    /// The `9` key on the main row.
    Digit9,
    /// The up arrow.
    Up,
    /// The down arrow.
    Down,
    /// The left arrow.
    Left,
    /// The right arrow.
    Right,
    /// The space bar.
    Space,
    /// The enter/return key.
    Enter,
    /// The escape key.
    Escape,
    /// Either Shift key (left and right fold into one; held while either is down).
    Shift,
    /// Either Ctrl key (left and right fold into one; held while either is down).
    Ctrl,
    /// Either Alt key (Option on macOS; left and right fold into one; held while either is down).
    Alt,
    /// The tab key.
    Tab,
    /// The backspace key.
    Backspace,
    /// The caps lock key.
    CapsLock,
    /// The `F1` function key.
    F1,
    /// The `F2` function key.
    F2,
    /// The `F3` function key.
    F3,
    /// The `F4` function key.
    F4,
    /// The `F5` function key.
    F5,
    /// The `F6` function key.
    F6,
    /// The `F7` function key.
    F7,
    /// The `F8` function key.
    F8,
    /// The `F9` function key.
    F9,
    /// The `F10` function key.
    F10,
    /// The `F11` function key.
    F11,
    /// The `F12` function key.
    F12,
    /// The `-` key on the main row.
    Minus,
    /// The `=` key on the main row.
    Equal,
    /// The `[` key.
    BracketLeft,
    /// The `]` key.
    BracketRight,
    /// The `` key.
    Backslash,
    /// The `;` key.
    Semicolon,
    /// The `'` key.
    Quote,
    /// The `` ` `` key (backtick / tilde).
    Backquote,
    /// The `,` key.
    Comma,
    /// The `.` key.
    Period,
    /// The `/` key.
    Slash,
    /// The insert key.
    Insert,
    /// The forward delete key.
    Delete,
    /// The home key.
    Home,
    /// The end key.
    End,
    /// The page up key.
    PageUp,
    /// The page down key.
    PageDown,
    /// The `0` key on the numeric keypad.
    Numpad0,
    /// The `1` key on the numeric keypad.
    Numpad1,
    /// The `2` key on the numeric keypad.
    Numpad2,
    /// The `3` key on the numeric keypad.
    Numpad3,
    /// The `4` key on the numeric keypad.
    Numpad4,
    /// The `5` key on the numeric keypad.
    Numpad5,
    /// The `6` key on the numeric keypad.
    Numpad6,
    /// The `7` key on the numeric keypad.
    Numpad7,
    /// The `8` key on the numeric keypad.
    Numpad8,
    /// The `9` key on the numeric keypad.
    Numpad9,
    /// The `+` key on the numeric keypad.
    NumpadAdd,
    /// The `-` key on the numeric keypad.
    NumpadSubtract,
    /// The `*` key on the numeric keypad.
    NumpadMultiply,
    /// The `/` key on the numeric keypad.
    NumpadDivide,
    /// The `.` key on the numeric keypad.
    NumpadDecimal,
    /// The enter key on the numeric keypad.
    NumpadEnter,
}

/// A mouse button, as an abstract name. The serde form is `snake_case`
/// (`"left"`, `"right"`, `"middle"`) — deliberately distinct from [`Key`]'s bare-variant-name form,
/// since these are new surface with no shipped-format compatibility to preserve.
#[derive(
    Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    /// The primary (usually left) button.
    Left,
    /// The secondary (usually right) button.
    Right,
    /// The middle button, often the scroll wheel click.
    Middle,
    /// The back side button (browser back; usually the first thumb button).
    Back,
    /// The forward side button (browser forward; usually the second thumb button).
    Forward,
}

/// A gamepad button, as an abstract, layout-independent name (the SDL/standard face, shoulder,
/// d-pad, stick-click, start/select set). Face buttons are named by position (`South`/`East`/
/// `West`/`North`), not by any one controller brand's letter, since the mapping is layout-agnostic.
#[derive(
    Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum GamepadButton {
    /// The bottom face button (Xbox `A`, PlayStation ✕).
    South,
    /// The right face button (Xbox `B`, PlayStation ○).
    East,
    /// The left face button (Xbox `X`, PlayStation ▢).
    West,
    /// The top face button (Xbox `Y`, PlayStation △).
    North,
    /// The left shoulder button.
    LeftShoulder,
    /// The right shoulder button.
    RightShoulder,
    /// The left stick click.
    LeftStick,
    /// The right stick click.
    RightStick,
    /// The start/menu button.
    Start,
    /// The select/back/share button.
    Select,
    /// D-pad up.
    DpadUp,
    /// D-pad down.
    DpadDown,
    /// D-pad left.
    DpadLeft,
    /// D-pad right.
    DpadRight,
    /// The left trigger, pressed while its analog value is at or past [`TRIGGER_THRESHOLD`];
    /// synthesised from [`GamepadAxis::LeftTrigger`].
    LeftTrigger,
    /// The right trigger, pressed while its analog value is at or past [`TRIGGER_THRESHOLD`];
    /// synthesised from [`GamepadAxis::RightTrigger`].
    RightTrigger,
}

/// The kind of controller a connected gamepad is, as the host read it from the USB vendor id.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GamepadFamily {
    /// A Microsoft (Xbox) pad.
    Xbox,
    /// A Sony (PlayStation) pad.
    Playstation,
    /// A Nintendo pad.
    Nintendo,
    /// Any other pad, or one that reports no vendor.
    #[default]
    Generic,
}

/// The kind of device the player last touched; see [`InputState::last_device`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Device {
    /// The keyboard or the mouse.
    #[default]
    KeyboardMouse,
    /// The gamepad.
    Gamepad,
}

/// What a session knows about its devices, as opposed to what is held on them: the part of an
/// [`InputState`] that outlives a rebuilt world. See [`InputState::devices`].
///
/// # Example
/// ```
/// use ludion_sim::{DeviceFacts, GamepadFamily, InputEvent, InputState};
///
/// let mut live = InputState::default();
/// live.apply(InputEvent::GamepadConnected { family: GamepadFamily::Xbox });
///
/// let mut rebuilt = InputState::default();
/// rebuilt.set_devices(live.devices());
/// assert!(rebuilt.gamepad().connected());
/// assert!(!rebuilt.device_changed());
/// assert_ne!(rebuilt.devices(), DeviceFacts::default());
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceFacts {
    /// The primary gamepad's family, or `None` when none is connected.
    pub pad: Option<GamepadFamily>,
    /// The device the player last touched.
    pub last_device: Device,
    /// Whether the window has keyboard focus.
    pub focused: bool,
    /// Whether the cursor is inside the window.
    #[serde(default = "inside_default", skip_serializing_if = "is_inside")]
    pub cursor_inside: bool,
}

// Omitted when true, so a header written without the field stays byte-identical and reads inside.
fn inside_default() -> bool {
    true
}

fn is_inside(inside: &bool) -> bool {
    *inside
}

impl Default for DeviceFacts {
    /// No pad, the keyboard and mouse, focused, cursor inside: what a headless session knows.
    fn default() -> Self {
        DeviceFacts {
            pad: None,
            last_device: Device::KeyboardMouse,
            focused: true,
            cursor_inside: true,
        }
    }
}

impl InputEvent {
    /// Checks the analog payload of a wire-supplied event: mouse positions, wheel and motion deltas
    /// must be finite, a gamepad axis finite and inside its range (sticks `[-1, 1]`, triggers
    /// `[0, 1]`, bounds inclusive; `-0.0` is valid). Key and button events are always valid.
    ///
    /// # Errors
    /// Returns an `L3005` diagnostic naming the event, field, value and allowed range.
    pub fn validate(&self) -> Result<(), Diagnostic> {
        match *self {
            InputEvent::MouseMove { position } => {
                check_finite("mouse_move", "position_bits", position)
            }
            InputEvent::MouseWheel { delta } => check_finite("mouse_wheel", "delta_bits", delta),
            InputEvent::MouseMotion { delta } => check_finite("mouse_motion", "delta_bits", delta),
            InputEvent::GamepadAxis { axis, value } => {
                let (low, range) = match axis {
                    GamepadAxis::LeftTrigger | GamepadAxis::RightTrigger => (0.0, "[0, 1]"),
                    _ => (-1.0, "[-1, 1]"),
                };
                if value.is_finite() && (low..=1.0).contains(&value) {
                    Ok(())
                } else {
                    let name = serde_json::to_value(axis)
                        .ok()
                        .and_then(|v| v.as_str().map(str::to_owned))
                        .unwrap_or_else(|| format!("{axis:?}"));
                    Err(invalid_input(format!(
                        "gamepad_axis `{name}` `value_bits` decodes to {value:?}, which is not \
                         a finite value in {range}"
                    )))
                }
            }
            _ => Ok(()),
        }
    }
}

fn check_finite(kind: &str, field: &str, value: [f32; 2]) -> Result<(), Diagnostic> {
    if value.iter().all(|v| v.is_finite()) {
        Ok(())
    } else {
        Err(invalid_input(format!(
            "{kind} `{field}` decodes to {value:?}, which is not finite"
        )))
    }
}

fn invalid_input(message: String) -> Diagnostic {
    Diagnostic::new(code::PROTOCOL_INVALID_INPUT, message).with_help(
        "send the IEEE-754 bit pattern of a finite, in-range value, e.g. 1.0 is 1065353216",
    )
}

/// A gamepad analog axis, as an abstract name. Each [`InputEvent::GamepadAxis`] names one of
/// these and carries its new level value — one generic event rather than six per-axis variants.
#[derive(
    Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum GamepadAxis {
    /// The left stick's horizontal axis, in `[-1, 1]`.
    LeftStickX,
    /// The left stick's vertical axis, in `[-1, 1]`.
    LeftStickY,
    /// The right stick's horizontal axis, in `[-1, 1]`.
    RightStickX,
    /// The right stick's vertical axis, in `[-1, 1]`.
    RightStickY,
    /// The left (analog) trigger, in `[0, 1]`.
    LeftTrigger,
    /// The right (analog) trigger, in `[0, 1]`.
    RightTrigger,
}

/// The engine's standard radial stick deadzone, used by [`InputState::move_vector`]. Pass your own
/// to [`GamepadState::left_stick_dz`] / [`GamepadState::right_stick_dz`] to override.
pub const STICK_DEADZONE: f32 = 0.2;

/// The fixed level at which a trigger's analog value presses its synthesised button (`>=`
/// presses, below releases; no hysteresis — read `left_trigger()` for your own).
pub const TRIGGER_THRESHOLD: f32 = 0.5;

/// The raw mouse motion, in device counts accumulated over one tick, that must be exceeded for
/// the mouse to become the [`last_device`](InputState::last_device): sensor noise stays under it.
pub const MOUSE_DEVICE_THRESHOLD: f32 = 4.0;

/// Serde helper: encodes an `f32` as its IEEE-754 bit pattern (a `u32`), never as a JSON number.
///
/// `serde_json` parses a JSON number through `f64` and casts down to `f32`; that decimal →
/// `f64` → `f32` double rounding is not guaranteed to reproduce the original bits. Analog input
/// must replay bit-exact, so every analog field crossing serde uses this instead of the natural
/// `f32` encoding — bit-exact by construction, not by a parser's luck.
mod f32_bits {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(value: &f32, serializer: S) -> Result<S::Ok, S::Error> {
        value.to_bits().serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<f32, D::Error> {
        u32::deserialize(deserializer).map(f32::from_bits)
    }
}

/// Serde helper: the two-`f32` sibling of [`f32_bits`], for `[f32; 2]` fields (mouse position and
/// wheel delta). Encodes as `[u32; 2]`, one bit pattern per component.
mod f32x2_bits {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(value: &[f32; 2], serializer: S) -> Result<S::Ok, S::Error> {
        [value[0].to_bits(), value[1].to_bits()].serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<[f32; 2], D::Error> {
        let bits = <[u32; 2]>::deserialize(deserializer)?;
        Ok([f32::from_bits(bits[0]), f32::from_bits(bits[1])])
    }
}

/// One input event, as data.
///
/// The serde form is externally recognizable and hand-writable for keys:
/// `{"kind": "key_down", "key": "W"}`. Analog mouse/gamepad fields (positions, deltas, axis
/// values) encode as IEEE-754 bit patterns under a `*_bits` field name (the private `f32_bits`
/// serde helper) — not as
/// JSON numbers — so replay of analog input is bit-exact by construction, e.g.
/// `{"kind": "gamepad_axis", "axis": "left_stick_x", "value_bits": 1056964608}`.
///
/// # Example
/// ```
/// use ludion_sim::{InputEvent, Key};
///
/// let event = InputEvent::KeyDown { key: Key::W };
/// let json = serde_json::to_value(&event).unwrap();
/// assert_eq!(json, serde_json::json!({"kind": "key_down", "key": "W"}));
/// ```
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InputEvent {
    /// A key transitioned (or was reasserted) down.
    KeyDown {
        /// Which key.
        key: Key,
    },
    /// A key was released.
    KeyUp {
        /// Which key.
        key: Key,
    },
    /// The mouse moved to a new render-target-pixel position (origin top-left, +Y down).
    MouseMove {
        /// The new position.
        #[serde(rename = "position_bits", with = "f32x2_bits")]
        #[schemars(with = "[u32; 2]")]
        position: [f32; 2],
    },
    /// A mouse button transitioned (or was reasserted) down.
    MouseDown {
        /// Which button.
        button: MouseButton,
    },
    /// A mouse button was released.
    MouseUp {
        /// Which button.
        button: MouseButton,
    },
    /// The mouse wheel moved; `delta` accumulates into this frame's
    /// [`MouseState::wheel`](crate::input::MouseState::wheel).
    MouseWheel {
        /// The wheel delta to accumulate.
        #[serde(rename = "delta_bits", with = "f32x2_bits")]
        #[schemars(with = "[u32; 2]")]
        delta: [f32; 2],
    },
    /// Raw mouse motion in device counts; `delta` accumulates into this tick's
    /// [`MouseState::delta`](crate::input::MouseState::delta) and never moves the position.
    MouseMotion {
        /// The motion to accumulate.
        #[serde(rename = "delta_bits", with = "f32x2_bits")]
        #[schemars(with = "[u32; 2]")]
        delta: [f32; 2],
    },
    /// A gamepad analog axis was set to a new level value.
    GamepadAxis {
        /// Which axis.
        axis: GamepadAxis,
        /// The new value.
        #[serde(rename = "value_bits", with = "f32_bits")]
        #[schemars(with = "u32")]
        value: f32,
    },
    /// A gamepad button transitioned (or was reasserted) down. A trigger button sets that
    /// trigger's axis to `1`.
    GamepadButtonDown {
        /// Which button.
        button: GamepadButton,
    },
    /// A gamepad button was released. A trigger button sets that trigger's axis to `0`.
    GamepadButtonUp {
        /// Which button.
        button: GamepadButton,
    },
    /// The primary gamepad became available: plugged in, present at the start of the session, or
    /// promoted after the previous one left.
    GamepadConnected {
        /// What kind of pad it is.
        family: GamepadFamily,
    },
    /// The primary gamepad left. The host sends the releases for what it held before this event.
    GamepadDisconnected,
    /// The window gained or lost keyboard focus. On a loss the host sends the releases for
    /// everything held before this event.
    Focus {
        /// Whether the window now has focus.
        gained: bool,
    },
    /// The cursor entered (`true`) or left (`false`) the window. The last position is kept while
    /// it is outside.
    CursorInside {
        /// Whether the cursor is now inside the window.
        inside: bool,
    },
}

/// One scripted input: an [`InputEvent`] addressed to the [`FrameIndex`] at which it applies.
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize, JsonSchema)]
pub struct ScriptedInput {
    /// The frame at whose tick boundary the event applies (before that frame's systems run).
    pub frame: FrameIndex,
    /// The event itself.
    pub event: InputEvent,
}

/// A deterministic, serializable sequence of input events addressed to frame indices.
///
/// # Invariant
///
/// Events are always held **sorted by frame, stably** — events addressed to the same frame keep
/// their relative order. Every construction path (empty + [`push`](InputScript::push),
/// `From<Vec<ScriptedInput>>`, deserialization) canonicalizes to that order, so the driver can
/// apply events with a simple cursor and two scripts with the same events always behave — and
/// serialize — identically.
///
/// # Example
/// ```
/// use ludion_core::time::FrameIndex;
/// use ludion_sim::{InputEvent, InputScript, Key};
///
/// let mut script = InputScript::new();
/// script.push(FrameIndex::new(10), InputEvent::KeyDown { key: Key::W });
/// script.push(FrameIndex::new(30), InputEvent::KeyUp { key: Key::W });
///
/// // Round-trips through JSON as a plain array of {frame, event} records.
/// let json = serde_json::to_string(&script).unwrap();
/// let back: InputScript = serde_json::from_str(&json).unwrap();
/// assert_eq!(script, back);
/// ```
#[derive(Clone, PartialEq, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(from = "Vec<ScriptedInput>", into = "Vec<ScriptedInput>")]
#[schemars(with = "Vec<ScriptedInput>")]
pub struct InputScript {
    events: Vec<ScriptedInput>,
}

impl InputScript {
    /// Creates an empty script.
    pub const fn new() -> Self {
        InputScript { events: Vec::new() }
    }

    /// Appends an event addressed to `frame`, keeping the script sorted.
    ///
    /// If the script already contains events for `frame`, the new event goes **after** them
    /// (stable order: push order is application order within a frame).
    pub fn push(&mut self, frame: FrameIndex, event: InputEvent) {
        let at = self.events.partition_point(|e| e.frame <= frame);
        self.events.insert(at, ScriptedInput { frame, event });
    }

    /// The events, sorted by frame (stable within a frame).
    pub fn events(&self) -> &[ScriptedInput] {
        &self.events
    }

    /// Removes the first `count` events — an already-applied prefix the driver's cursor has passed.
    ///
    /// The driver calls this at a tick boundary so a long-lived live session that injects an event
    /// every frame does not accumulate the script without bound. Only consumed events are dropped;
    /// the unapplied remainder keeps its sorted order, so the sim (and any replay of it) behaves
    /// identically with or without the compaction — the retained events and their meaning are
    /// unchanged.
    pub(crate) fn drain_applied(&mut self, count: usize) {
        self.events.drain(..count);
    }

    /// The number of events.
    pub fn len(&self) -> usize {
        self.events.len()
    }

    /// Whether the script has no events.
    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }
}

impl From<Vec<ScriptedInput>> for InputScript {
    /// Canonicalizes an arbitrary event list: stable-sorts by frame, preserving the relative order
    /// of events addressed to the same frame.
    fn from(mut events: Vec<ScriptedInput>) -> Self {
        events.sort_by_key(|e| e.frame);
        InputScript { events }
    }
}

impl From<InputScript> for Vec<ScriptedInput> {
    fn from(script: InputScript) -> Self {
        script.events
    }
}

/// Mouse state: level position, edge button sets, and per-frame wheel and raw-motion accumulators.
///
/// Mirrors [`InputState`]'s key vocabulary: [`is_held`](MouseState::is_held) is level,
/// [`was_pressed`](MouseState::was_pressed)/[`was_released`](MouseState::was_released) are
/// one-frame edges. [`wheel`](MouseState::wheel) accumulates every [`InputEvent::MouseWheel`]
/// delta applied this frame and resets to zero on the next [`InputState::begin_tick`] — it reads
/// like an edge (this frame's motion only), not a level. [`delta`](MouseState::delta) does the same
/// for [`InputEvent::MouseMotion`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct MouseState {
    #[serde(with = "f32x2_bits")]
    #[schemars(with = "[u32; 2]")]
    position: [f32; 2],
    #[schemars(with = "Vec<MouseButton>")]
    held: StableSet<MouseButton>,
    #[schemars(with = "Vec<MouseButton>")]
    pressed: StableSet<MouseButton>,
    #[schemars(with = "Vec<MouseButton>")]
    released: StableSet<MouseButton>,
    #[serde(with = "f32x2_bits")]
    #[schemars(with = "[u32; 2]")]
    wheel: [f32; 2],
    // Skipped when zero so engine snapshots written before motion existed stay byte-identical.
    #[serde(with = "f32x2_bits", skip_serializing_if = "all_zero_bits_x2")]
    #[schemars(with = "[u32; 2]")]
    delta: [f32; 2],
    // Stored inverted so the default (inside) is the skipped value.
    #[serde(skip_serializing_if = "is_default")]
    outside: bool,
    #[serde(skip_serializing_if = "is_default")]
    tick_start_outside: bool,
    // Skipped when false so a snapshot taken before any `mouse_move` stays free of the key.
    #[serde(skip_serializing_if = "is_default")]
    position_seen: bool,
}

fn all_zero_bits(values: &[f32]) -> bool {
    values.iter().all(|v| v.to_bits() == 0)
}

fn all_zero_bits_x2(values: &[f32; 2]) -> bool {
    all_zero_bits(values)
}

impl MouseState {
    /// Buttons that went down this tick, in `Ord` order.
    pub(crate) fn pressed_buttons(&self) -> impl Iterator<Item = MouseButton> + '_ {
        self.pressed.iter().copied()
    }

    fn is_idle(&self) -> bool {
        self.held.is_empty()
            && self.pressed.is_empty()
            && self.released.is_empty()
            && all_zero_bits(&self.position)
            && all_zero_bits(&self.wheel)
            && all_zero_bits(&self.delta)
            && !self.outside
            && !self.tick_start_outside
            && !self.position_seen
    }

    /// Whether the cursor is inside the window, as the recorded events say (always, headless).
    /// [`position`](MouseState::position) keeps its last value while outside.
    ///
    /// # Example
    /// ```
    /// use ludion_sim::{InputEvent, InputState};
    ///
    /// let mut input = InputState::default();
    /// input.begin_tick();
    /// input.apply(InputEvent::CursorInside { inside: false });
    /// assert!(!input.mouse().inside());
    /// assert!(input.mouse().inside_changed());
    /// ```
    pub fn inside(&self) -> bool {
        !self.outside
    }

    /// Whether a `mouse_move` has been recorded; false headless until one arrives, so
    /// [`position`](MouseState::position) is not yet a real cursor. Never cleared once set.
    ///
    /// # Example
    /// ```
    /// use ludion_sim::{InputEvent, InputState};
    ///
    /// let mut input = InputState::default();
    /// input.begin_tick();
    /// assert!(!input.mouse().position_seen());
    /// input.apply(InputEvent::MouseMove { position: [0.0, 0.0] });
    /// assert!(input.mouse().position_seen());
    /// ```
    pub fn position_seen(&self) -> bool {
        self.position_seen
    }

    /// Whether [`inside`](MouseState::inside) differs from what it was when the tick started.
    pub fn inside_changed(&self) -> bool {
        self.outside != self.tick_start_outside
    }

    /// The current position, in render-target pixels (origin top-left, +Y down).
    pub fn position(&self) -> [f32; 2] {
        self.position
    }

    /// Whether `button` is currently down.
    pub fn is_held(&self, button: MouseButton) -> bool {
        self.held.contains(&button)
    }

    /// Whether `button` transitioned down this frame.
    pub fn was_pressed(&self, button: MouseButton) -> bool {
        self.pressed.contains(&button)
    }

    /// Whether `button` transitioned up this frame.
    pub fn was_released(&self, button: MouseButton) -> bool {
        self.released.contains(&button)
    }

    /// This frame's accumulated wheel delta (zero if the wheel did not move).
    pub fn wheel(&self) -> [f32; 2] {
        self.wheel
    }

    /// This tick's accumulated raw mouse motion, in device counts (unscaled, not render-target
    /// pixels; +X right, +Y down as the OS reports it), zero when the mouse did not move.
    /// Unbounded: not clamped to the window like `position`. Sensitivity, invert and smoothing
    /// are the game's.
    pub fn delta(&self) -> [f32; 2] {
        self.delta
    }

    /// Whether any button went down this frame. Buttons only: position, wheel and motion never
    /// count.
    pub fn any_pressed(&self) -> bool {
        !self.pressed.is_empty()
    }

    /// Whether any button is currently down. Buttons only, like
    /// [`any_pressed`](MouseState::any_pressed).
    pub fn any_held(&self) -> bool {
        !self.held.is_empty()
    }
}

/// Gamepad state: level analog sticks/triggers and edge button sets.
///
/// Mirrors [`InputState`]'s key vocabulary: sticks and triggers are level (persist across ticks,
/// set by [`InputEvent::GamepadAxis`]); buttons follow the same held/pressed/released edge rules
/// as keys. Each trigger also drives a button ([`GamepadButton::LeftTrigger`] /
/// [`GamepadButton::RightTrigger`]), held while its level is at or past [`TRIGGER_THRESHOLD`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct GamepadState {
    #[serde(with = "f32x2_bits")]
    #[schemars(with = "[u32; 2]")]
    left_stick: [f32; 2],
    #[serde(with = "f32x2_bits")]
    #[schemars(with = "[u32; 2]")]
    right_stick: [f32; 2],
    #[serde(with = "f32_bits")]
    #[schemars(with = "u32")]
    left_trigger: f32,
    #[serde(with = "f32_bits")]
    #[schemars(with = "u32")]
    right_trigger: f32,
    #[schemars(with = "Vec<GamepadButton>")]
    held: StableSet<GamepadButton>,
    #[schemars(with = "Vec<GamepadButton>")]
    pressed: StableSet<GamepadButton>,
    #[schemars(with = "Vec<GamepadButton>")]
    released: StableSet<GamepadButton>,
    // `Some` exactly while a pad is connected; skipped when None so a device-free snapshot is
    // byte-identical.
    #[serde(skip_serializing_if = "Option::is_none")]
    family: Option<GamepadFamily>,
}

fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

fn is_trigger_button(button: GamepadButton) -> bool {
    matches!(
        button,
        GamepadButton::LeftTrigger | GamepadButton::RightTrigger
    )
}

impl GamepadState {
    /// Buttons that went down this tick, in `Ord` order.
    pub(crate) fn pressed_buttons(&self) -> impl Iterator<Item = GamepadButton> + '_ {
        self.pressed.iter().copied()
    }

    fn is_idle(&self) -> bool {
        self.held.is_empty()
            && self.pressed.is_empty()
            && self.released.is_empty()
            && all_zero_bits(&self.left_stick)
            && all_zero_bits(&self.right_stick)
            && all_zero_bits(&[self.left_trigger, self.right_trigger])
            && self.family.is_none()
    }

    /// Whether the primary gamepad is plugged in, as the recorded events say (never headless).
    pub fn connected(&self) -> bool {
        self.family.is_some()
    }

    /// The primary gamepad's family, `Some` only while one is connected.
    pub fn family(&self) -> Option<GamepadFamily> {
        self.family
    }

    /// Stores a trigger's level and keeps its button in step: held exactly while the value is
    /// at or past [`TRIGGER_THRESHOLD`].
    fn set_trigger(&mut self, button: GamepadButton, value: f32) {
        match button {
            GamepadButton::LeftTrigger => self.left_trigger = value,
            _ => self.right_trigger = value,
        }
        if value >= TRIGGER_THRESHOLD {
            if self.held.insert(button) {
                self.pressed.insert(button);
            }
        } else if self.held.remove(&button) {
            self.released.insert(button);
        }
    }

    /// The left stick's current `(x, y)`, each component in `[-1, 1]`.
    pub fn left_stick(&self) -> [f32; 2] {
        self.left_stick
    }

    /// The right stick's current `(x, y)`, each component in `[-1, 1]`.
    pub fn right_stick(&self) -> [f32; 2] {
        self.right_stick
    }

    /// The left trigger's current value, in `[0, 1]`.
    pub fn left_trigger(&self) -> f32 {
        self.left_trigger
    }

    /// The right trigger's current value, in `[0, 1]`.
    pub fn right_trigger(&self) -> f32 {
        self.right_trigger
    }

    /// Whether `button` is currently down.
    pub fn is_held(&self, button: GamepadButton) -> bool {
        self.held.contains(&button)
    }

    /// Whether `button` transitioned down this frame.
    pub fn was_pressed(&self, button: GamepadButton) -> bool {
        self.pressed.contains(&button)
    }

    /// Whether `button` transitioned up this frame.
    pub fn was_released(&self, button: GamepadButton) -> bool {
        self.released.contains(&button)
    }

    /// Whether any button went down this frame. Buttons only, the synthesised trigger buttons
    /// included: the sticks are levels and never count — use
    /// [`any_axis_beyond`](GamepadState::any_axis_beyond).
    pub fn any_pressed(&self) -> bool {
        !self.pressed.is_empty()
    }

    /// Whether any button is currently down. Buttons only, like
    /// [`any_pressed`](GamepadState::any_pressed).
    pub fn any_held(&self) -> bool {
        !self.held.is_empty()
    }

    /// Whether either stick's magnitude or either trigger is at or past `threshold`. The caller
    /// owns the threshold.
    pub fn any_axis_beyond(&self, threshold: f32) -> bool {
        math::hypot(self.left_stick[0], self.left_stick[1]) >= threshold
            || math::hypot(self.right_stick[0], self.right_stick[1]) >= threshold
            || self.left_trigger >= threshold
            || self.right_trigger >= threshold
    }

    /// The left stick with a radial deadzone: zero inside `deadzone`, then a ramp that is 0 at the
    /// edge and unit length at full tilt, direction kept, never longer than 1. `deadzone` is in
    /// `[0, 1)`; a negative value is treated as 0 and `1` or more reads as always zero.
    pub fn left_stick_dz(&self, deadzone: f32) -> [f32; 2] {
        radial_deadzone(self.left_stick, deadzone)
    }

    /// The right stick with a radial deadzone; see
    /// [`left_stick_dz`](GamepadState::left_stick_dz).
    pub fn right_stick_dz(&self, deadzone: f32) -> [f32; 2] {
        radial_deadzone(self.right_stick, deadzone)
    }
}

pub(crate) fn radial_deadzone(stick: [f32; 2], deadzone: f32) -> [f32; 2] {
    let deadzone = deadzone.max(0.0);
    let m = math::hypot(stick[0], stick[1]);
    if m <= deadzone || deadzone >= 1.0 {
        return [0.0, 0.0];
    }
    let scale = (m.min(1.0) - deadzone) / ((1.0 - deadzone) * m);
    [stick[0] * scale, stick[1] * scale]
}

/// A game-owned input binding: any of these keys, gamepad buttons or mouse buttons triggers it.
///
/// Constructible in a `const`; rebinding is out of scope, so games hold their bindings as
/// constants and read them with [`InputState::action_pressed`], [`action_held`] and
/// [`action_released`].
///
/// [`action_held`]: InputState::action_held
/// [`action_released`]: InputState::action_released
///
/// # Example
/// ```
/// use ludion_sim::{Action, GamepadButton, InputEvent, InputState, Key};
///
/// const JUMP: Action = Action::new(&[Key::Space], &[GamepadButton::South], &[]);
///
/// let mut input = InputState::default();
/// input.begin_tick();
/// input.apply(InputEvent::GamepadButtonDown { button: GamepadButton::South });
/// assert!(input.action_pressed(&JUMP));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Action {
    /// Keys that trigger the action.
    pub keys: &'static [Key],
    /// Gamepad buttons that trigger the action.
    pub buttons: &'static [GamepadButton],
    /// Mouse buttons that trigger the action.
    pub mouse: &'static [MouseButton],
}

impl Action {
    /// A binding from keys, gamepad buttons and mouse buttons (`const`, so it fits a `const` item).
    pub const fn new(
        keys: &'static [Key],
        buttons: &'static [GamepadButton],
        mouse: &'static [MouseButton],
    ) -> Self {
        Self {
            keys,
            buttons,
            mouse,
        }
    }
}

/// The per-tick input state systems read, maintained by the driver as a `World` resource.
///
/// Before frame *N*'s systems run, the driver clears the edge sets and applies every scripted
/// event addressed to frame *N*. Systems then observe:
///
/// - [`is_held`](InputState::is_held) — the key is currently down (level).
/// - [`was_pressed`](InputState::was_pressed) — the key went down *this frame* (edge; a
///   `KeyDown` for an already-held key is **not** a new press).
/// - [`was_released`](InputState::was_released) — the key went up this frame (edge; a `KeyUp`
///   for a key that was not held is ignored).
///
/// [`mouse`](InputState::mouse) and [`gamepad`](InputState::gamepad) expose the same level/edge
/// vocabulary for those devices, under [`MouseState`] and [`GamepadState`].
///
/// # Example
/// ```
/// use ludion_sim::{InputEvent, InputState, Key};
///
/// let mut input = InputState::default();
/// input.begin_tick();
/// input.apply(InputEvent::KeyDown { key: Key::Space });
/// assert!(input.is_held(Key::Space));
/// assert!(input.was_pressed(Key::Space));
///
/// input.begin_tick(); // next frame: edges clear, level persists
/// assert!(input.is_held(Key::Space));
/// assert!(!input.was_pressed(Key::Space));
/// ```
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct InputState {
    #[schemars(with = "Vec<Key>")]
    held: StableSet<Key>,
    #[schemars(with = "Vec<Key>")]
    pressed: StableSet<Key>,
    #[schemars(with = "Vec<Key>")]
    released: StableSet<Key>,
    mouse: MouseState,
    gamepad: GamepadState,
    #[serde(skip_serializing_if = "is_default")]
    last_device: Device,
    #[serde(skip_serializing_if = "is_default")]
    tick_start_device: Device,
    // Stored inverted so the default (focused) is the skipped value.
    #[serde(skip_serializing_if = "is_default")]
    unfocused: bool,
    #[serde(skip_serializing_if = "is_default")]
    tick_start_unfocused: bool,
}

impl InputState {
    /// Keys that went down this tick, in `Ord` order.
    pub(crate) fn pressed_keys(&self) -> impl Iterator<Item = Key> + '_ {
        self.pressed.iter().copied()
    }

    /// Whether the state equals the default — what a snapshot omits.
    ///
    /// Counts held keys, analogs and the cursor position, so a parked cursor keeps it false. It is
    /// not a "press anything" test: use [`any_pressed`](InputState::any_pressed). A `-0.0` analog
    /// counts as set, so its sign survives a snapshot.
    pub fn is_idle(&self) -> bool {
        self.held.is_empty()
            && self.pressed.is_empty()
            && self.released.is_empty()
            && self.mouse.is_idle()
            && self.gamepad.is_idle()
            && self.last_device == Device::default()
            && self.tick_start_device == Device::default()
            && !self.unfocused
            && !self.tick_start_unfocused
    }

    /// The device the player last touched, [`Device::KeyboardMouse`] until something says
    /// otherwise.
    ///
    /// A key, a mouse button, a wheel turn or more than [`MOUSE_DEVICE_THRESHOLD`] counts of raw
    /// motion in a tick selects the keyboard and mouse; a pad button, a stick or trigger past its
    /// threshold, or a pad connecting selects the gamepad. The cursor and releases select
    /// nothing.
    ///
    /// # Example
    /// ```
    /// use ludion_sim::{Device, GamepadButton, InputEvent, InputState};
    ///
    /// let mut input = InputState::default();
    /// input.begin_tick();
    /// input.apply(InputEvent::GamepadButtonDown { button: GamepadButton::South });
    /// assert_eq!(input.last_device(), Device::Gamepad);
    /// assert!(input.device_changed());
    /// ```
    pub fn last_device(&self) -> Device {
        self.last_device
    }

    /// Whether [`last_device`](InputState::last_device) differs from what it was when the tick
    /// started (a switch and back within one tick is no change).
    pub fn device_changed(&self) -> bool {
        self.last_device != self.tick_start_device
    }

    /// Whether the window has keyboard focus, as the recorded events say (always, headless).
    pub fn focused(&self) -> bool {
        !self.unfocused
    }

    /// Whether [`focused`](InputState::focused) differs from what it was when the tick started.
    pub fn focus_changed(&self) -> bool {
        self.unfocused != self.tick_start_unfocused
    }

    /// The facts about the devices, apart from anything held or pressed.
    pub fn devices(&self) -> DeviceFacts {
        DeviceFacts {
            pad: self.gamepad.family,
            last_device: self.last_device,
            focused: self.focused(),
            cursor_inside: self.mouse.inside(),
        }
    }

    /// Replaces the facts about the devices, with no change reported for them this tick. Keys,
    /// buttons, axes and edges are untouched.
    ///
    /// For a rebuilt world, so it describes the machine or the recording it runs for.
    pub fn set_devices(&mut self, facts: DeviceFacts) {
        self.gamepad.family = facts.pad;
        self.last_device = facts.last_device;
        self.tick_start_device = facts.last_device;
        self.unfocused = !facts.focused;
        self.tick_start_unfocused = !facts.focused;
        self.mouse.outside = !facts.cursor_inside;
        self.mouse.tick_start_outside = !facts.cursor_inside;
    }

    /// Whether `key` is currently down.
    pub fn is_held(&self, key: Key) -> bool {
        self.held.contains(&key)
    }

    /// Whether `key` transitioned down this frame.
    pub fn was_pressed(&self, key: Key) -> bool {
        self.pressed.contains(&key)
    }

    /// Whether `key` transitioned up this frame.
    pub fn was_released(&self, key: Key) -> bool {
        self.released.contains(&key)
    }

    /// Whether any key, mouse button or gamepad button went down this frame — one tick per press
    /// (an edge, like `UiNav`).
    ///
    /// Every key counts, `Escape` and the modifiers included. The cursor, the wheel and the
    /// sticks never count; a trigger counts through its synthesised button once past
    /// [`TRIGGER_THRESHOLD`]. For analog input add
    /// [`gamepad().any_axis_beyond(t)`](GamepadState::any_axis_beyond).
    pub fn any_pressed(&self) -> bool {
        !self.pressed.is_empty() || self.mouse.any_pressed() || self.gamepad.any_pressed()
    }

    /// Whether any key is currently down. Keyboard only: use
    /// [`mouse().any_held()`](MouseState::any_held) and
    /// [`gamepad().any_held()`](GamepadState::any_held) to latch on the other devices.
    pub fn any_key_held(&self) -> bool {
        !self.held.is_empty()
    }

    /// The standard movement vector: arrows, WASD and the D-pad, else the left stick.
    ///
    /// Digital input reads as −1/0/+1 per axis (opposites cancel) and wins over the stick while
    /// either axis is non-zero; two axes at once are scaled by 1/√2. With no digital input the
    /// result is [`left_stick_dz(STICK_DEADZONE)`](GamepadState::left_stick_dz). `+x` is right and
    /// `+y` is up/forward (`W` and stick-up are `+y`); the length never exceeds 1. It feeds
    /// `camera_relative*` / `lane_relative`; a game wanting full speed on any deflection
    /// normalises it itself.
    pub fn move_vector(&self) -> [f32; 2] {
        let axis =
            |pos: [Key; 2], pos_pad: GamepadButton, neg: [Key; 2], neg_pad: GamepadButton| {
                let down = |keys: [Key; 2], pad| {
                    keys.iter().any(|&k| self.is_held(k)) || self.gamepad.is_held(pad)
                };
                f32::from(u8::from(down(pos, pos_pad))) - f32::from(u8::from(down(neg, neg_pad)))
            };
        let x = axis(
            [Key::Right, Key::D],
            GamepadButton::DpadRight,
            [Key::Left, Key::A],
            GamepadButton::DpadLeft,
        );
        let y = axis(
            [Key::Up, Key::W],
            GamepadButton::DpadUp,
            [Key::Down, Key::S],
            GamepadButton::DpadDown,
        );
        match (x != 0.0, y != 0.0) {
            (true, true) => [x * FRAC_1_SQRT_2, y * FRAC_1_SQRT_2],
            (false, false) => self.gamepad.left_stick_dz(STICK_DEADZONE),
            _ => [x, y],
        }
    }

    /// Whether any key, gamepad button or mouse button of `action` went down this frame.
    pub fn action_pressed(&self, action: &Action) -> bool {
        action.keys.iter().any(|&k| self.was_pressed(k))
            || action.buttons.iter().any(|&b| self.gamepad.was_pressed(b))
            || action.mouse.iter().any(|&m| self.mouse.was_pressed(m))
    }

    /// Whether any key, gamepad button or mouse button of `action` is currently down.
    pub fn action_held(&self, action: &Action) -> bool {
        action.keys.iter().any(|&k| self.is_held(k))
            || action.buttons.iter().any(|&b| self.gamepad.is_held(b))
            || action.mouse.iter().any(|&m| self.mouse.is_held(m))
    }

    /// Whether the action's last held input went up this frame: some key or button was released
    /// and none of the action's inputs is still down.
    pub fn action_released(&self, action: &Action) -> bool {
        (action.keys.iter().any(|&k| self.was_released(k))
            || action.buttons.iter().any(|&b| self.gamepad.was_released(b))
            || action.mouse.iter().any(|&m| self.mouse.was_released(m)))
            && !self.action_held(action)
    }

    /// The mouse's state (level position, edge buttons, wheel and motion accumulators).
    pub fn mouse(&self) -> &MouseState {
        &self.mouse
    }

    /// The gamepad's state (level sticks/triggers, edge buttons).
    pub fn gamepad(&self) -> &GamepadState {
        &self.gamepad
    }

    /// Starts a new tick: clears the pressed/released edge sets and the wheel and motion
    /// accumulators. Held
    /// keys/buttons and level analogs (mouse position, gamepad sticks/triggers) persist.
    ///
    /// The driver calls this at every tick boundary before applying that frame's events; it is
    /// public so embedders and tests can drive an `InputState` by hand.
    pub fn begin_tick(&mut self) {
        self.pressed.clear();
        self.released.clear();
        self.mouse.pressed.clear();
        self.mouse.released.clear();
        self.mouse.wheel = [0.0, 0.0];
        self.mouse.delta = [0.0, 0.0];
        self.gamepad.pressed.clear();
        self.gamepad.released.clear();
        self.tick_start_device = self.last_device;
        self.tick_start_unfocused = self.unfocused;
        self.mouse.tick_start_outside = self.mouse.outside;
    }

    /// Applies one event.
    ///
    /// A `*Down` for an already-held key/button changes nothing (no repeat edges); a `*Up` for one
    /// that is not held is ignored. These rules make event application idempotent per level, so a
    /// script's meaning does not depend on OS-style auto-repeat quirks. `MouseMove`/`GamepadAxis`
    /// simply set the named level value; `MouseWheel` and `MouseMotion` accumulate into this frame's
    /// wheel and motion totals.
    pub fn apply(&mut self, event: InputEvent) {
        match event {
            InputEvent::KeyDown { key } => {
                self.last_device = Device::KeyboardMouse;
                if self.held.insert(key) {
                    self.pressed.insert(key);
                }
            }
            InputEvent::KeyUp { key } => {
                if self.held.remove(&key) {
                    self.released.insert(key);
                }
            }
            InputEvent::MouseMove { position } => {
                self.mouse.position = position;
                self.mouse.position_seen = true;
            }
            InputEvent::MouseDown { button } => {
                self.last_device = Device::KeyboardMouse;
                if self.mouse.held.insert(button) {
                    self.mouse.pressed.insert(button);
                }
            }
            InputEvent::MouseUp { button } => {
                if self.mouse.held.remove(&button) {
                    self.mouse.released.insert(button);
                }
            }
            InputEvent::MouseWheel { delta } => {
                self.mouse.wheel[0] += delta[0];
                self.mouse.wheel[1] += delta[1];
                if delta.iter().any(|&v| v != 0.0) {
                    self.last_device = Device::KeyboardMouse;
                }
            }
            InputEvent::MouseMotion { delta } => {
                self.mouse.delta[0] += delta[0];
                self.mouse.delta[1] += delta[1];
                if math::hypot(self.mouse.delta[0], self.mouse.delta[1]) > MOUSE_DEVICE_THRESHOLD {
                    self.last_device = Device::KeyboardMouse;
                }
            }
            InputEvent::GamepadAxis { axis, value } => {
                match axis {
                    GamepadAxis::LeftStickX => self.gamepad.left_stick[0] = value,
                    GamepadAxis::LeftStickY => self.gamepad.left_stick[1] = value,
                    GamepadAxis::RightStickX => self.gamepad.right_stick[0] = value,
                    GamepadAxis::RightStickY => self.gamepad.right_stick[1] = value,
                    GamepadAxis::LeftTrigger => {
                        self.gamepad.set_trigger(GamepadButton::LeftTrigger, value)
                    }
                    GamepadAxis::RightTrigger => {
                        self.gamepad.set_trigger(GamepadButton::RightTrigger, value)
                    }
                }
                let past = |[x, y]: [f32; 2]| math::hypot(x, y) >= STICK_DEADZONE;
                let touched = match axis {
                    GamepadAxis::LeftStickX | GamepadAxis::LeftStickY => {
                        past(self.gamepad.left_stick)
                    }
                    GamepadAxis::RightStickX | GamepadAxis::RightStickY => {
                        past(self.gamepad.right_stick)
                    }
                    GamepadAxis::LeftTrigger | GamepadAxis::RightTrigger => {
                        value >= TRIGGER_THRESHOLD
                    }
                };
                if touched {
                    self.last_device = Device::Gamepad;
                }
            }
            InputEvent::GamepadButtonDown { button } => {
                self.last_device = Device::Gamepad;
                if is_trigger_button(button) {
                    self.gamepad.set_trigger(button, 1.0);
                } else if self.gamepad.held.insert(button) {
                    self.gamepad.pressed.insert(button);
                }
            }
            InputEvent::GamepadButtonUp { button } => {
                if is_trigger_button(button) {
                    self.gamepad.set_trigger(button, 0.0);
                } else if self.gamepad.held.remove(&button) {
                    self.gamepad.released.insert(button);
                }
            }
            InputEvent::GamepadConnected { family } => {
                self.gamepad.family = Some(family);
                self.last_device = Device::Gamepad;
            }
            // No releases are synthesized: the host sends them before this event.
            InputEvent::GamepadDisconnected => {
                self.gamepad.family = None;
                if self.last_device == Device::Gamepad {
                    self.last_device = Device::KeyboardMouse;
                }
            }
            InputEvent::Focus { gained } => self.unfocused = !gained,
            InputEvent::CursorInside { inside } => self.mouse.outside = !inside,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsorted_events_are_canonicalized_stably() {
        let down = |f: u64, key| ScriptedInput {
            frame: FrameIndex::new(f),
            event: InputEvent::KeyDown { key },
        };
        let up = |f: u64, key| ScriptedInput {
            frame: FrameIndex::new(f),
            event: InputEvent::KeyUp { key },
        };

        // Out of frame order, with two same-frame events whose relative order must survive.
        let script = InputScript::from(vec![down(30, Key::A), down(10, Key::W), up(10, Key::S)]);
        assert_eq!(
            script.events(),
            &[down(10, Key::W), up(10, Key::S), down(30, Key::A)]
        );
    }

    #[test]
    fn push_keeps_sorted_order_and_same_frame_push_order() {
        let mut script = InputScript::new();
        script.push(FrameIndex::new(20), InputEvent::KeyUp { key: Key::W });
        script.push(FrameIndex::new(5), InputEvent::KeyDown { key: Key::W });
        script.push(FrameIndex::new(5), InputEvent::KeyDown { key: Key::A });

        let frames: Vec<u64> = script.events().iter().map(|e| e.frame.as_u64()).collect();
        assert_eq!(frames, vec![5, 5, 20]);
        // Same-frame events stay in push order.
        assert_eq!(
            script.events()[1].event,
            InputEvent::KeyDown { key: Key::A }
        );
    }

    #[test]
    fn serde_form_is_a_plain_array_and_sorts_on_deserialize() {
        let json = r#"[
            {"frame": 30, "event": {"kind": "key_up", "key": "W"}},
            {"frame": 10, "event": {"kind": "key_down", "key": "W"}}
        ]"#;
        let script: InputScript = serde_json::from_str(json).unwrap();
        assert_eq!(script.events()[0].frame, FrameIndex::new(10));
        assert_eq!(script.events()[1].frame, FrameIndex::new(30));

        let back = serde_json::to_string(&script).unwrap();
        let reparsed: InputScript = serde_json::from_str(&back).unwrap();
        assert_eq!(script, reparsed);
    }

    #[test]
    fn press_and_release_edges() {
        let mut input = InputState::default();
        input.begin_tick();
        input.apply(InputEvent::KeyDown { key: Key::D });
        assert!(input.is_held(Key::D) && input.was_pressed(Key::D));
        assert!(!input.was_released(Key::D));

        // Repeated KeyDown while held: no new press edge.
        input.begin_tick();
        input.apply(InputEvent::KeyDown { key: Key::D });
        assert!(input.is_held(Key::D));
        assert!(!input.was_pressed(Key::D));

        input.begin_tick();
        input.apply(InputEvent::KeyUp { key: Key::D });
        assert!(!input.is_held(Key::D));
        assert!(input.was_released(Key::D));

        // KeyUp for a key that is not held: ignored.
        input.begin_tick();
        input.apply(InputEvent::KeyUp { key: Key::D });
        assert!(!input.was_released(Key::D));
    }

    #[test]
    fn modifier_keys_edge_like_any_key() {
        let mut input = InputState::default();
        input.begin_tick();
        input.apply(InputEvent::KeyDown { key: Key::Shift });
        assert!(input.is_held(Key::Shift) && input.was_pressed(Key::Shift));

        input.begin_tick();
        assert!(input.is_held(Key::Shift) && !input.was_pressed(Key::Shift));

        input.begin_tick();
        input.apply(InputEvent::KeyUp { key: Key::Shift });
        assert!(!input.is_held(Key::Shift) && input.was_released(Key::Shift));
    }

    #[test]
    fn modifier_keys_serialize_by_variant_name() {
        assert_eq!(serde_json::to_string(&Key::Ctrl).unwrap(), "\"Ctrl\"");
        assert_eq!(serde_json::from_str::<Key>("\"Alt\"").unwrap(), Key::Alt);
    }

    #[test]
    fn mouse_button_press_and_release_edges() {
        let mut input = InputState::default();
        input.begin_tick();
        input.apply(InputEvent::MouseDown {
            button: MouseButton::Left,
        });
        assert!(input.mouse().is_held(MouseButton::Left));
        assert!(input.mouse().was_pressed(MouseButton::Left));
        assert!(!input.mouse().was_released(MouseButton::Left));

        // Repeated MouseDown while held: no new press edge.
        input.begin_tick();
        input.apply(InputEvent::MouseDown {
            button: MouseButton::Left,
        });
        assert!(input.mouse().is_held(MouseButton::Left));
        assert!(!input.mouse().was_pressed(MouseButton::Left));

        input.begin_tick();
        input.apply(InputEvent::MouseUp {
            button: MouseButton::Left,
        });
        assert!(!input.mouse().is_held(MouseButton::Left));
        assert!(input.mouse().was_released(MouseButton::Left));

        // MouseUp for a button that is not held: ignored.
        input.begin_tick();
        input.apply(InputEvent::MouseUp {
            button: MouseButton::Left,
        });
        assert!(!input.mouse().was_released(MouseButton::Left));
    }

    #[test]
    fn mouse_move_sets_position_and_persists_across_ticks() {
        let mut input = InputState::default();
        assert_eq!(input.mouse().position(), [0.0, 0.0]);

        input.begin_tick();
        input.apply(InputEvent::MouseMove {
            position: [12.5, -3.0],
        });
        assert_eq!(input.mouse().position(), [12.5, -3.0]);

        // Level state: still there next tick with no new event.
        input.begin_tick();
        assert_eq!(input.mouse().position(), [12.5, -3.0]);
    }

    #[test]
    fn mouse_wheel_accumulates_within_a_tick_and_clears_on_begin_tick() {
        let mut input = InputState::default();
        input.begin_tick();
        input.apply(InputEvent::MouseWheel { delta: [0.0, 1.0] });
        input.apply(InputEvent::MouseWheel { delta: [0.5, 2.0] });
        assert_eq!(input.mouse().wheel(), [0.5, 3.0]);

        // Next tick, with no new wheel event: cleared like an edge.
        input.begin_tick();
        assert_eq!(input.mouse().wheel(), [0.0, 0.0]);
    }

    #[test]
    fn mouse_motion_accumulates_within_a_tick_and_clears_on_begin_tick() {
        let mut input = InputState::default();
        input.begin_tick();
        input.apply(InputEvent::MouseMotion { delta: [3.0, -2.0] });
        input.apply(InputEvent::MouseMotion { delta: [0.5, 7.0] });
        assert_eq!(input.mouse().delta(), [3.5, 5.0]);
        assert_eq!(input.mouse().position(), [0.0, 0.0]);

        input.begin_tick();
        assert_eq!(input.mouse().delta(), [0.0, 0.0]);

        input.apply(InputEvent::MouseMotion { delta: [-1e6, 1e6] });
        assert_eq!(input.mouse().delta(), [-1e6, 1e6]);
    }

    #[test]
    fn gamepad_button_press_and_release_edges() {
        let mut input = InputState::default();
        input.begin_tick();
        input.apply(InputEvent::GamepadButtonDown {
            button: GamepadButton::South,
        });
        assert!(input.gamepad().is_held(GamepadButton::South));
        assert!(input.gamepad().was_pressed(GamepadButton::South));
        assert!(!input.gamepad().was_released(GamepadButton::South));

        // Repeated GamepadButtonDown while held: no new press edge.
        input.begin_tick();
        input.apply(InputEvent::GamepadButtonDown {
            button: GamepadButton::South,
        });
        assert!(input.gamepad().is_held(GamepadButton::South));
        assert!(!input.gamepad().was_pressed(GamepadButton::South));

        input.begin_tick();
        input.apply(InputEvent::GamepadButtonUp {
            button: GamepadButton::South,
        });
        assert!(!input.gamepad().is_held(GamepadButton::South));
        assert!(input.gamepad().was_released(GamepadButton::South));

        // GamepadButtonUp for a button that is not held: ignored.
        input.begin_tick();
        input.apply(InputEvent::GamepadButtonUp {
            button: GamepadButton::South,
        });
        assert!(!input.gamepad().was_released(GamepadButton::South));
    }

    #[test]
    fn gamepad_axis_sets_and_persists_across_ticks() {
        let mut input = InputState::default();
        input.begin_tick();
        input.apply(InputEvent::GamepadAxis {
            axis: GamepadAxis::LeftStickX,
            value: -0.75,
        });
        input.apply(InputEvent::GamepadAxis {
            axis: GamepadAxis::LeftStickY,
            value: 0.25,
        });
        input.apply(InputEvent::GamepadAxis {
            axis: GamepadAxis::RightTrigger,
            value: 1.0,
        });
        assert_eq!(input.gamepad().left_stick(), [-0.75, 0.25]);
        assert_eq!(input.gamepad().right_trigger(), 1.0);

        // Level state: still there next tick with no new event.
        input.begin_tick();
        assert_eq!(input.gamepad().left_stick(), [-0.75, 0.25]);
        assert_eq!(input.gamepad().right_trigger(), 1.0);
    }

    #[test]
    fn mouse_move_serde_form_is_position_bits() {
        let event = InputEvent::MouseMove {
            position: [1.5, -2.25],
        };
        let json = serde_json::to_value(event).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "kind": "mouse_move",
                "position_bits": [1.5f32.to_bits(), (-2.25f32).to_bits()],
            })
        );
        let back: InputEvent = serde_json::from_value(json).unwrap();
        assert_eq!(back, event);
    }

    #[test]
    fn mouse_down_up_wheel_serde_round_trip() {
        for event in [
            InputEvent::MouseDown {
                button: MouseButton::Right,
            },
            InputEvent::MouseUp {
                button: MouseButton::Middle,
            },
            InputEvent::MouseWheel { delta: [0.0, -1.0] },
            InputEvent::MouseMotion { delta: [1.5, -2.0] },
        ] {
            let json = serde_json::to_value(event).unwrap();
            let back: InputEvent = serde_json::from_value(json).unwrap();
            assert_eq!(back, event);
        }
        assert_eq!(
            serde_json::to_value(InputEvent::MouseMotion { delta: [1.5, -2.0] }).unwrap(),
            serde_json::json!({
                "kind": "mouse_motion",
                "delta_bits": [1.5f32.to_bits(), (-2.0f32).to_bits()],
            })
        );
        let json = serde_json::to_value(InputEvent::MouseDown {
            button: MouseButton::Right,
        })
        .unwrap();
        assert_eq!(
            json,
            serde_json::json!({"kind": "mouse_down", "button": "right"})
        );
    }

    #[test]
    fn gamepad_axis_serde_form_is_value_bits() {
        let event = InputEvent::GamepadAxis {
            axis: GamepadAxis::LeftStickX,
            value: 0.5,
        };
        let json = serde_json::to_value(event).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "kind": "gamepad_axis",
                "axis": "left_stick_x",
                "value_bits": 0.5f32.to_bits(),
            })
        );
        let back: InputEvent = serde_json::from_value(json).unwrap();
        assert_eq!(back, event);
    }

    #[test]
    fn gamepad_button_serde_round_trip() {
        for event in [
            InputEvent::GamepadButtonDown {
                button: GamepadButton::DpadUp,
            },
            InputEvent::GamepadButtonUp {
                button: GamepadButton::Start,
            },
        ] {
            let json = serde_json::to_value(event).unwrap();
            let back: InputEvent = serde_json::from_value(json).unwrap();
            assert_eq!(back, event);
        }
        let json = serde_json::to_value(InputEvent::GamepadButtonDown {
            button: GamepadButton::DpadUp,
        })
        .unwrap();
        assert_eq!(
            json,
            serde_json::json!({"kind": "gamepad_button_down", "button": "dpad_up"})
        );
    }

    fn ticked(events: &[InputEvent]) -> InputState {
        let mut input = InputState::default();
        input.begin_tick();
        for &e in events {
            input.apply(e);
        }
        input
    }

    fn axis(axis: GamepadAxis, value: f32) -> InputEvent {
        InputEvent::GamepadAxis { axis, value }
    }

    #[test]
    fn any_pressed_ignores_levels_and_fires_one_tick_per_press() {
        assert!(!InputState::default().any_pressed());
        let levels = ticked(&[
            InputEvent::MouseMove {
                position: [5.0, 5.0],
            },
            InputEvent::MouseWheel { delta: [0.0, 1.0] },
            InputEvent::MouseMotion { delta: [2.0, 1.0] },
            axis(GamepadAxis::LeftStickX, 1.0),
            axis(GamepadAxis::LeftTrigger, 0.49),
        ]);
        assert!(!levels.any_pressed());

        for event in [
            InputEvent::KeyDown { key: Key::F },
            InputEvent::KeyDown { key: Key::Escape },
            InputEvent::MouseDown {
                button: MouseButton::Left,
            },
            InputEvent::GamepadButtonDown {
                button: GamepadButton::South,
            },
        ] {
            let mut input = ticked(&[event]);
            assert!(input.any_pressed(), "{event:?}");
            input.begin_tick();
            assert!(!input.any_pressed(), "still held: {event:?}");
        }
    }

    /// Applies `events` on a fresh tick of `input`.
    fn tick(input: &mut InputState, events: &[InputEvent]) {
        input.begin_tick();
        for &e in events {
            input.apply(e);
        }
    }

    #[test]
    fn trigger_crossing_presses_once_and_releases_once() {
        let mut input = InputState::default();
        let rt = GamepadButton::RightTrigger;
        let (mut presses, mut releases) = (0, 0);
        for v in [0.2, 0.6, 0.8, 0.3, 0.1] {
            tick(&mut input, &[axis(GamepadAxis::RightTrigger, v)]);
            assert_eq!(input.gamepad().right_trigger(), v);
            presses += input.gamepad().was_pressed(rt) as u32;
            releases += input.gamepad().was_released(rt) as u32;
            if v == 0.6 {
                assert!(input.gamepad().was_pressed(rt));
            }
            if v == 0.8 {
                assert!(input.gamepad().is_held(rt) && !input.gamepad().was_pressed(rt));
            }
            if v == 0.3 {
                assert!(input.gamepad().was_released(rt));
            }
        }
        assert_eq!((presses, releases), (1, 1));
    }

    #[test]
    fn trigger_threshold_is_inclusive_without_hysteresis() {
        let lt = GamepadButton::LeftTrigger;
        let mut input = InputState::default();
        tick(&mut input, &[axis(GamepadAxis::LeftTrigger, 0.5)]);
        assert!(input.gamepad().was_pressed(lt));
        tick(&mut input, &[axis(GamepadAxis::LeftTrigger, 0.49)]);
        assert!(input.gamepad().was_released(lt) && !input.gamepad().is_held(lt));
        tick(&mut input, &[axis(GamepadAxis::LeftTrigger, 0.5)]);
        assert!(input.gamepad().was_pressed(lt));

        let mut input = InputState::default();
        tick(
            &mut input,
            &[
                axis(GamepadAxis::LeftTrigger, 0.6),
                axis(GamepadAxis::LeftTrigger, 0.4),
            ],
        );
        assert!(input.gamepad().was_pressed(lt) && input.gamepad().was_released(lt));
        assert!(!input.gamepad().is_held(lt));

        tick(&mut input, &[axis(GamepadAxis::LeftTrigger, f32::NAN)]);
        assert!(!input.gamepad().is_held(lt));
    }

    #[test]
    fn trigger_counts_in_any_pressed_and_actions() {
        const FIRE: Action = Action {
            keys: &[],
            buttons: &[GamepadButton::RightTrigger],
            mouse: &[],
        };
        let mut input = InputState::default();
        tick(&mut input, &[axis(GamepadAxis::RightTrigger, 1.0)]);
        assert!(input.any_pressed());
        assert!(input.gamepad().any_pressed());
        assert!(input.gamepad().any_held());
        assert!(input.action_pressed(&FIRE));
        tick(&mut input, &[]);
        assert!(input.gamepad().is_held(GamepadButton::RightTrigger));
        assert!(!input.action_pressed(&FIRE));
        tick(&mut input, &[axis(GamepadAxis::RightTrigger, 0.0)]);
        assert!(input.action_released(&FIRE));
    }

    #[test]
    fn trigger_button_event_sets_the_axis() {
        let lt = GamepadButton::LeftTrigger;
        let mut input = InputState::default();
        tick(&mut input, &[InputEvent::GamepadButtonDown { button: lt }]);
        assert_eq!(input.gamepad().left_trigger(), 1.0);
        assert!(input.gamepad().is_held(lt) && input.gamepad().was_pressed(lt));
        tick(&mut input, &[InputEvent::GamepadButtonUp { button: lt }]);
        assert_eq!(input.gamepad().left_trigger(), 0.0);
        assert!(input.gamepad().was_released(lt));
        assert_eq!(serde_json::to_value(lt).unwrap(), "left_trigger");
    }

    #[test]
    fn any_held_is_per_device() {
        let mut input = ticked(&[InputEvent::KeyDown { key: Key::F }]);
        assert!(input.any_key_held());
        assert!(!input.mouse().any_held());
        assert!(!input.gamepad().any_held());
        input.apply(InputEvent::KeyUp { key: Key::F });
        assert!(!input.any_key_held());

        input.apply(InputEvent::MouseDown {
            button: MouseButton::Right,
        });
        assert!(input.mouse().any_held());
        input.apply(InputEvent::MouseUp {
            button: MouseButton::Right,
        });
        assert!(!input.mouse().any_held());

        input.apply(InputEvent::GamepadButtonDown {
            button: GamepadButton::Start,
        });
        assert!(input.gamepad().any_held());
        input.apply(InputEvent::GamepadButtonUp {
            button: GamepadButton::Start,
        });
        assert!(!input.gamepad().any_held());
    }

    #[test]
    fn any_axis_beyond_is_inclusive() {
        let at = |a, v| ticked(&[axis(a, v)]).gamepad().any_axis_beyond(0.5);
        assert!(at(GamepadAxis::LeftStickX, 0.5));
        assert!(at(GamepadAxis::RightTrigger, 0.5));
        assert!(!at(GamepadAxis::LeftStickX, 0.49));
        assert!(!at(GamepadAxis::LeftTrigger, 0.49));
    }

    #[test]
    fn radial_deadzone_ramps_from_the_edge_to_unit_length() {
        let stick = |x, y| {
            ticked(&[
                axis(GamepadAxis::LeftStickX, x),
                axis(GamepadAxis::LeftStickY, y),
            ])
        };
        let dz = |x, y| stick(x, y).gamepad().left_stick_dz(0.2);
        assert_eq!(dz(0.1, 0.1), [0.0, 0.0]);
        assert_eq!(dz(0.2, 0.0), [0.0, 0.0]);
        for (x, y) in [(1.0, 0.0), (1.0, 1.0)] {
            let v = dz(x, y);
            assert!((math::hypot(v[0], v[1]) - 1.0).abs() < 1e-6, "{v:?}");
        }
        let mid = dz(0.6, 0.0);
        assert!((mid[0] - 0.5).abs() < 1e-6 && mid[1] == 0.0, "{mid:?}");
        let right = ticked(&[axis(GamepadAxis::RightStickY, -1.0)])
            .gamepad()
            .right_stick_dz(0.2);
        assert!((right[1] + 1.0).abs() < 1e-6, "{right:?}");
    }

    #[test]
    fn move_vector_reads_keys_dpad_then_stick() {
        let key = |k| InputEvent::KeyDown { key: k };
        assert_eq!(ticked(&[key(Key::W)]).move_vector(), [0.0, 1.0]);

        let diag = ticked(&[key(Key::W), key(Key::D)]).move_vector();
        assert!(diag[0] == FRAC_1_SQRT_2 && diag[1] == FRAC_1_SQRT_2);
        assert!(math::hypot(diag[0], diag[1]) <= 1.0);

        let pad = InputEvent::GamepadButtonDown {
            button: GamepadButton::DpadRight,
        };
        assert_eq!(ticked(&[pad]).move_vector(), [1.0, 0.0]);

        let stick_left = axis(GamepadAxis::LeftStickX, -1.0);
        assert_eq!(
            ticked(&[key(Key::A), key(Key::D), stick_left]).move_vector(),
            [-1.0, 0.0]
        );
        assert_eq!(ticked(&[key(Key::D), stick_left]).move_vector(), [1.0, 0.0]);
        assert_eq!(
            ticked(&[
                axis(GamepadAxis::LeftStickX, 0.1),
                axis(GamepadAxis::LeftStickY, 0.1)
            ])
            .move_vector(),
            [0.0, 0.0]
        );
    }

    #[test]
    fn actions_fire_from_either_input_and_release_with_the_last() {
        const JUMP: Action = Action {
            keys: &[Key::Space],
            buttons: &[GamepadButton::South],
            mouse: &[],
        };
        let key = ticked(&[InputEvent::KeyDown { key: Key::Space }]);
        assert!(key.action_pressed(&JUMP) && key.action_held(&JUMP));
        let pad = ticked(&[InputEvent::GamepadButtonDown {
            button: GamepadButton::South,
        }]);
        assert!(pad.action_pressed(&JUMP));

        let mut input = ticked(&[
            InputEvent::KeyDown { key: Key::Space },
            InputEvent::GamepadButtonDown {
                button: GamepadButton::South,
            },
        ]);
        input.begin_tick();
        input.apply(InputEvent::KeyUp { key: Key::Space });
        assert!(!input.action_released(&JUMP));
        input.begin_tick();
        input.apply(InputEvent::GamepadButtonUp {
            button: GamepadButton::South,
        });
        assert!(input.action_released(&JUMP));
        input.begin_tick();
        assert!(!input.action_released(&JUMP));
    }

    #[test]
    fn actions_bind_mouse_buttons_with_the_same_edges() {
        const FIRE: Action = Action::new(&[Key::Space], &[], &[MouseButton::Left]);
        let mut input = ticked(&[InputEvent::MouseDown {
            button: MouseButton::Left,
        }]);
        assert!(input.action_pressed(&FIRE) && input.action_held(&FIRE));
        input.begin_tick();
        assert!(!input.action_pressed(&FIRE) && input.action_held(&FIRE));
        input.apply(InputEvent::MouseUp {
            button: MouseButton::Left,
        });
        assert!(input.action_released(&FIRE) && !input.action_held(&FIRE));

        let mut both = ticked(&[
            InputEvent::KeyDown { key: Key::Space },
            InputEvent::MouseDown {
                button: MouseButton::Left,
            },
        ]);
        both.begin_tick();
        both.apply(InputEvent::MouseUp {
            button: MouseButton::Left,
        });
        assert!(!both.action_released(&FIRE) && both.action_held(&FIRE));
        both.begin_tick();
        both.apply(InputEvent::KeyUp { key: Key::Space });
        assert!(both.action_released(&FIRE));
    }

    #[test]
    fn validate_refuses_bad_analogs_with_l3005() {
        let stick = GamepadAxis::LeftStickX;
        let trigger = GamepadAxis::RightTrigger;
        let bad = [
            axis(stick, f32::NAN),
            axis(stick, f32::INFINITY),
            axis(stick, f32::NEG_INFINITY),
            axis(stick, 1.000_000_1),
            axis(stick, -1.5),
            axis(trigger, -0.1),
            axis(trigger, 1.5),
            InputEvent::MouseMove {
                position: [f32::NAN, 0.0],
            },
            InputEvent::MouseWheel {
                delta: [0.0, f32::INFINITY],
            },
            InputEvent::MouseMotion {
                delta: [f32::NAN, 0.0],
            },
        ];
        for event in bad {
            let err = event.validate().expect_err("must be refused");
            assert_eq!(err.code, code::PROTOCOL_INVALID_INPUT, "{event:?}");
            assert!(err.message.contains("_bits"), "{}", err.message);
        }
        let err = axis(GamepadAxis::LeftStickX, f32::NAN)
            .validate()
            .unwrap_err();
        assert!(err.message.contains("left_stick_x"), "{}", err.message);
        {}
    }

    #[test]
    fn validate_accepts_in_range_analogs() {
        let ok = [
            axis(GamepadAxis::LeftStickY, 1.0),
            axis(GamepadAxis::LeftStickY, -1.0),
            axis(GamepadAxis::LeftStickY, 0.0),
            axis(GamepadAxis::LeftStickY, -0.0),
            axis(GamepadAxis::LeftTrigger, 1.0),
            axis(GamepadAxis::LeftTrigger, -0.0),
            InputEvent::MouseMove {
                position: [-12.5, 40.0],
            },
            InputEvent::MouseWheel { delta: [-1.0, 3.0] },
            InputEvent::MouseMotion {
                delta: [-500.0, 1e6],
            },
            InputEvent::KeyDown { key: Key::W },
        ];
        for event in ok {
            assert!(event.validate().is_ok(), "{event:?}");
        }
    }

    #[test]
    fn negative_zero_analog_is_not_idle_and_round_trips() {
        let mut input = InputState::default();
        assert!(input.is_idle());
        input.apply(axis(GamepadAxis::LeftStickX, -0.0));
        assert!(!input.is_idle());
        let json = serde_json::to_value(&input).unwrap();
        let back: InputState = serde_json::from_value(json).unwrap();
        assert_eq!(back.gamepad().left_stick()[0].to_bits(), 0x8000_0000);
    }

    #[test]
    fn mouse_state_omits_a_zero_delta_when_serialized() {
        let mut input = InputState::default();
        let json = serde_json::to_value(&input).unwrap();
        assert!(!json.to_string().contains("delta"), "{json}");

        input.apply(InputEvent::MouseMotion { delta: [1.5, -2.0] });
        let json = serde_json::to_value(&input).unwrap();
        assert!(json.to_string().contains("delta"), "{json}");
        let back: InputState = serde_json::from_value(json).unwrap();
        assert_eq!(back.mouse().delta(), [1.5, -2.0]);

        // Accumulating onto +0.0 never yields -0.0, so reach it through a restored document.
        let doc = serde_json::json!({ "mouse": { "delta": [0x8000_0000u32, 0u32] } });
        let input: InputState = serde_json::from_value(doc).unwrap();
        assert!(!input.mouse().is_idle());
        let json = serde_json::to_value(&input).unwrap();
        let back: InputState = serde_json::from_value(json).unwrap();
        assert_eq!(back.mouse().delta()[0].to_bits(), 0x8000_0000);
    }

    #[test]
    fn position_seen_is_false_by_default_and_through_other_events() {
        let mut input = InputState::default();
        assert!(!input.mouse().position_seen());
        input.begin_tick();
        input.apply(InputEvent::KeyDown { key: Key::W });
        input.apply(InputEvent::MouseDown {
            button: MouseButton::Left,
        });
        input.apply(InputEvent::MouseWheel { delta: [0.0, 1.0] });
        input.apply(InputEvent::MouseMotion { delta: [1.0, 1.0] });
        input.apply(InputEvent::CursorInside { inside: false });
        assert!(!input.mouse().position_seen());
    }

    #[test]
    fn a_mouse_move_sets_position_seen_and_nothing_clears_it() {
        let mut input = InputState::default();
        input.begin_tick();
        input.apply(InputEvent::MouseMove {
            position: [0.0, 0.0],
        });
        assert!(input.mouse().position_seen());
        input.begin_tick();
        input.apply(InputEvent::CursorInside { inside: false });
        input.apply(InputEvent::Focus { gained: false });
        input.begin_tick();
        assert!(input.mouse().position_seen());
    }

    #[test]
    fn a_seen_position_at_the_origin_is_not_idle() {
        let mut input = InputState::default();
        assert!(input.is_idle());
        input.apply(InputEvent::MouseMove {
            position: [0.0, 0.0],
        });
        assert!(!input.is_idle());
    }

    #[test]
    fn position_seen_is_omitted_at_its_default_and_round_trips_when_true() {
        let mut input = InputState::default();
        let json = serde_json::to_value(&input).unwrap();
        assert!(!json.to_string().contains("position_seen"), "{json}");

        input.apply(InputEvent::MouseMove {
            position: [3.0, 4.0],
        });
        let json = serde_json::to_value(&input).unwrap();
        assert!(json.to_string().contains("position_seen"), "{json}");
        let back: InputState = serde_json::from_value(json).unwrap();
        assert!(back.mouse().position_seen());
        assert_eq!(back.mouse().position(), [3.0, 4.0]);
    }

    #[test]
    fn pre_existing_key_and_button_names_and_order_are_pinned() {
        let keys = [
            "A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M", "N", "O", "P", "Q",
            "R", "S", "T", "U", "V", "W", "X", "Y", "Z", "Digit0", "Digit1", "Digit2", "Digit3",
            "Digit4", "Digit5", "Digit6", "Digit7", "Digit8", "Digit9", "Up", "Down", "Left",
            "Right", "Space", "Enter", "Escape", "Shift", "Ctrl", "Alt",
        ];
        let parsed: Vec<Key> = keys
            .iter()
            .map(|name| serde_json::from_value(serde_json::json!(name)).unwrap())
            .collect();
        assert!(parsed.windows(2).all(|w| w[0] < w[1]), "Ord order moved");
        for (key, name) in parsed.iter().zip(keys) {
            assert_eq!(serde_json::to_value(key).unwrap(), serde_json::json!(name));
        }
        let buttons = ["left", "right", "middle"];
        let parsed: Vec<MouseButton> = buttons
            .iter()
            .map(|name| serde_json::from_value(serde_json::json!(name)).unwrap())
            .collect();
        assert!(parsed.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn the_appended_keys_and_buttons_round_trip_in_order_after_the_old_set() {
        let keys = [
            "Tab",
            "Backspace",
            "CapsLock",
            "F1",
            "F2",
            "F3",
            "F4",
            "F5",
            "F6",
            "F7",
            "F8",
            "F9",
            "F10",
            "F11",
            "F12",
            "Minus",
            "Equal",
            "BracketLeft",
            "BracketRight",
            "Backslash",
            "Semicolon",
            "Quote",
            "Backquote",
            "Comma",
            "Period",
            "Slash",
            "Insert",
            "Delete",
            "Home",
            "End",
            "PageUp",
            "PageDown",
            "Numpad0",
            "Numpad1",
            "Numpad2",
            "Numpad3",
            "Numpad4",
            "Numpad5",
            "Numpad6",
            "Numpad7",
            "Numpad8",
            "Numpad9",
            "NumpadAdd",
            "NumpadSubtract",
            "NumpadMultiply",
            "NumpadDivide",
            "NumpadDecimal",
            "NumpadEnter",
        ];
        assert_eq!(keys.len(), 48);
        let mut previous = Key::Alt;
        for name in keys {
            let key: Key = serde_json::from_value(serde_json::json!(name)).unwrap();
            assert!(previous < key, "{name} is not appended in order");
            assert_eq!(serde_json::to_value(key).unwrap(), serde_json::json!(name));
            previous = key;
        }
        for (name, button) in [
            ("back", MouseButton::Back),
            ("forward", MouseButton::Forward),
        ] {
            let parsed: MouseButton = serde_json::from_value(serde_json::json!(name)).unwrap();
            assert_eq!(parsed, button);
            assert!(MouseButton::Middle < parsed);
            assert_eq!(
                serde_json::to_value(parsed).unwrap(),
                serde_json::json!(name)
            );
        }
    }
}
