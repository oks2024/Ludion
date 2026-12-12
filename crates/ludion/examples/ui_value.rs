//! A settings page with a level slider, a quantity stepper and a scrolling list of sliders: the
//! copyable pattern for `UiValue`, driven by the mouse and by a pad.
//!
//! The level is a focusable slider with its number to the right of it. The quantity is one focus
//! item whose minus, plus and "+10" children are `UiValueStep` buttons: the pad uses left and right,
//! the mouse the buttons. Its upper bound is live, standing for a stock someone else draws from. The
//! list is a clipped `UiLayout` column of sliders, where the wheel scrolls and never steps a row.
//! One system runs `ui_focus_step` and `ui_pointer_step`, writes the number texts, colours the
//! buttons and, when the focus changed, moves the focused look: each control has a `fill_group`
//! backdrop drawn under it, so the look covers the whole row and hides neither track nor button.
//!
//! The headless `main` drives a scripted mouse run and a scripted pad run over the engine's real
//! input route and prints every change of a value, of the list's scroll or of the commit count.
//!
//! ```text
//! cargo run -p ludion --example ui_value
//! ```

use ludion::prelude::*;
use std::process::ExitCode;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

// --- The game (copyable) -------------------------------------------------------------------------

/// The rows of the list.
pub const ROWS: usize = 8;
const ROW_HEIGHT: f32 = 40.0;
const BUTTON_IDLE: [f32; 4] = [0.12, 0.14, 0.2, 0.9];
pub const BUTTON_PRESSED: [f32; 4] = [0.95, 0.75, 0.2, 1.0];
pub const BUTTON_DISABLED: [f32; 4] = [0.12, 0.14, 0.2, 0.3];
/// A button's label: dark on the bright pressed colour, faded on the disabled one.
const LABEL_IDLE: [f32; 4] = [1.0; 4];
const LABEL_PRESSED: [f32; 4] = [0.02, 0.02, 0.03, 1.0];
const LABEL_DISABLED: [f32; 4] = [1.0, 1.0, 1.0, 0.2];
/// The backdrop of the focused control, and of every other one.
pub const FOCUSED: [f32; 4] = [0.1, 0.3, 0.8, 0.75];
pub const UNFOCUSED: [f32; 4] = [0.02, 0.03, 0.05, 0.6];

/// On the quantity: what is left to take, the live upper bound of its `UiValue`.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, Default, PartialEq)]
pub struct Stock {
    pub left: u32,
}

/// On a text: the control whose value it shows, and with how many decimals.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq)]
pub struct Readout {
    #[schemars(with = "EntityRefSchema")]
    pub control: EntityId,
    pub decimals: u32,
}

/// Game state on the cursor entity: the control last highlighted, so the backdrops are written only
/// when the focus changes.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, Default, PartialEq)]
pub struct Highlight {
    #[schemars(with = "Option<EntityRefSchema>")]
    pub item: Option<EntityId>,
}

/// Game state on the cursor entity: what the two steps reported.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, Default, PartialEq)]
pub struct Edits {
    pub previews: u32,
    pub commits: u32,
    pub activations: u32,
    /// The value of the last commit: what a game would save.
    pub saved: f64,
}

/// This tick's value changes, for whatever applies or saves them.
#[derive(Default)]
pub struct Changes(pub Vec<UiValueChange>);

pub fn game() -> EngineBuilder {
    Engine::builder()
        .components(|reg| {
            reg.register::<Stock>("Stock")?;
            reg.register::<Readout>("Readout")?;
            reg.register::<Highlight>("Highlight")?;
            reg.register::<Edits>("Edits")
        })
        .system("settings_system", settings_system)
}

fn settings_system(world: &mut World, ctx: &SystemCtx) {
    let Some(input) = world.resource::<InputState>() else {
        return;
    };
    let extent = world
        .resource::<RenderExtent>()
        .map_or((1920, 1080), |extent| extent.size());
    let nav = UiFocusNav::from_input(input);
    let pointer = UiPointer::from_input(input, extent);
    let taken = input.was_pressed(Key::K);
    // The range before the steps: they clamp the value into it and report the clamp themselves.
    if taken {
        restock(world);
    }
    let cursors: Vec<EntityId> = world.query_ids::<(&UiFocus,)>().map(|(id, _)| id).collect();
    let mut changes = Vec::new();
    for cursor in cursors {
        let keys = ui_focus_step(world, cursor, nav, ctx.time.rate());
        let mouse = ui_pointer_step(world, cursor, pointer, ctx.time);
        // After both steps: either one can move the focus.
        restyle(world, cursor);
        let Ok(Some(edits)) = world.get_mut::<Edits>(cursor) else {
            continue;
        };
        edits.activations += u32::from(keys.activation.is_some());
        edits.activations += u32::from(mouse.activation.is_some());
        for change in keys.value.into_iter().chain(mouse.value) {
            if change.committed {
                edits.commits += 1;
                edits.saved = change.value;
            } else {
                edits.previews += 1;
            }
            changes.push(change);
        }
    }
    write_texts(world);
    style_buttons(world);
    world.insert_resource(Changes(changes));
}

/// Moves the focused look to the cursor's focused control when it is not already there.
fn restyle(world: &mut World, cursor: EntityId) {
    let focused = world
        .get::<UiFocusState>(cursor)
        .ok()
        .flatten()
        .and_then(|state| state.focused);
    let Some(highlight) = world.get::<Highlight>(cursor).ok().flatten().copied() else {
        return;
    };
    if highlight.item == focused {
        return;
    }
    for (item, color) in [(highlight.item, UNFOCUSED), (focused, FOCUSED)] {
        if let Some(rect) = item.and_then(|item| backdrop_of(world, item))
            && let Ok(Some(rect)) = world.get_mut::<UiRect>(rect)
        {
            rect.color = color;
        }
    }
    put(world, cursor, Highlight { item: focused });
}

/// The `fill_group` rect behind a control.
fn backdrop_of(world: &World, item: EntityId) -> Option<EntityId> {
    world.entities().find(|&id| {
        world
            .get::<UiRect>(id)
            .ok()
            .flatten()
            .is_some_and(|rect| rect.fill_group && rect.group == Some(item))
    })
}

/// Someone else takes 40: the stock drops, and the quantity's range with it.
fn restock(world: &mut World) {
    let stocked: Vec<EntityId> = world.query_ids::<(&Stock,)>().map(|(id, _)| id).collect();
    for id in stocked {
        let Ok(Some(stock)) = world.get_mut::<Stock>(id) else {
            continue;
        };
        stock.left = stock.left.saturating_sub(40);
        let max = f64::from(stock.left);
        if let Ok(Some(value)) = world.get_mut::<UiValue>(id)
            && value.max != max
        {
            value.max = max;
        }
    }
}

/// Every number shows its control's value, so a clamp nobody reports still shows.
fn write_texts(world: &mut World) {
    let readouts: Vec<(EntityId, Readout)> = world
        .query_ids::<(&Readout,)>()
        .map(|(id, (readout,))| (id, *readout))
        .collect();
    for (id, readout) in readouts {
        let Ok(Some(control)) = world.get::<UiValue>(readout.control) else {
            continue;
        };
        let shown = format!("{:.*}", readout.decimals as usize, control.value);
        if let Ok(Some(text)) = world.get::<UiText>(id)
            && text.text != shown
            && let Ok(Some(text)) = world.get_mut::<UiText>(id)
        {
            text.text = shown;
        }
    }
}

/// A button is disabled where one press would change nothing, pressed while the mouse holds it.
fn style_buttons(world: &mut World) {
    let held: Vec<EntityId> = world
        .query_ids::<(&UiPointerState,)>()
        .filter_map(|(_, (state,))| state.step_button)
        .collect();
    let buttons: Vec<(EntityId, UiValueStep)> = world
        .query_ids::<(&UiValueStep,)>()
        .map(|(id, (button,))| (id, *button))
        .collect();
    for (id, button) in buttons {
        let Ok(Some(value)) = world.get::<UiValue>(button.target) else {
            continue;
        };
        let (color, label) = if !value.enabled || button.next(value, false) == value.value {
            (BUTTON_DISABLED, LABEL_DISABLED)
        } else if held.contains(&id) {
            (BUTTON_PRESSED, LABEL_PRESSED)
        } else {
            (BUTTON_IDLE, LABEL_IDLE)
        };
        if let Ok(Some(rect)) = world.get::<UiRect>(id)
            && rect.color != color
            && let Ok(Some(rect)) = world.get_mut::<UiRect>(id)
        {
            rect.color = color;
        }
        if let Ok(Some(text)) = world.get::<UiText>(id)
            && text.color != label
            && let Ok(Some(text)) = world.get_mut::<UiText>(id)
        {
            text.color = label;
        }
    }
}

/// The page's entities.
pub struct Page {
    pub level: EntityId,
    pub quantity: EntityId,
    pub minus: EntityId,
    pub plus: EntityId,
    pub ten: EntityId,
    pub level_text: EntityId,
    pub quantity_text: EntityId,
    pub list: EntityId,
    pub rows: Vec<EntityId>,
    pub cursor: EntityId,
}

fn spawn_with<C: Component>(world: &mut World, component: C) -> EntityId {
    let id = world.spawn();
    put(world, id, component);
    id
}

fn put<C: Component>(world: &mut World, id: EntityId, component: C) {
    world.insert(id, component).unwrap();
}

/// A box of `size` laid out by `parent`'s `UiLayout`.
fn slot(world: &mut World, parent: EntityId, size: [f32; 2]) -> EntityId {
    spawn_with(
        world,
        UiGroup {
            size,
            group: Some(parent),
            ..UiGroup::default()
        },
    )
}

/// A panel at `offset` with a column layout and its place in the focus order.
fn panel(world: &mut World, group: UiGroup, layout: UiLayout, order: i32) -> EntityId {
    let id = spawn_with(world, group);
    put(world, id, layout);
    put(world, id, UiFocusGroup { order, last: None });
    id
}

/// The rect that shows whether `control` is focused. Its `order` keeps it under the slider and the
/// buttons, so it takes no press from them.
fn backdrop(world: &mut World, control: EntityId) {
    spawn_with(
        world,
        UiRect {
            color: UNFOCUSED,
            order: -1,
            group: Some(control),
            fill_group: true,
            ..UiRect::default()
        },
    );
}

/// A text showing `control`'s value, placed in `parent`'s box and over whatever it draws.
fn readout(
    world: &mut World,
    parent: EntityId,
    control: EntityId,
    decimals: u32,
    anchor: Anchor,
    offset: [f32; 2],
) -> EntityId {
    let id = spawn_with(
        world,
        UiText {
            anchor,
            offset,
            group: Some(parent),
            order: 1,
            ..UiText::default()
        },
    );
    put(world, id, Readout { control, decimals });
    id
}

/// One entity: the backdrop, the label and the step.
fn button(world: &mut World, row: EntityId, label: &str, step: UiValueStep) -> EntityId {
    let id = spawn_with(
        world,
        UiRect {
            size: [ROW_HEIGHT, ROW_HEIGHT],
            color: BUTTON_IDLE,
            group: Some(row),
            ..UiRect::default()
        },
    );
    put(
        world,
        id,
        UiText {
            anchor: Anchor::Center,
            text: label.to_string(),
            size: if label.len() == 1 { 28.0 } else { 12.0 },
            order: 1,
            group: Some(row),
            ..UiText::default()
        },
    );
    put(world, id, step);
    id
}

/// Spawns the settings panel, the list and the cursor.
pub fn spawn_page(world: &mut World) -> Page {
    let settings = panel(
        world,
        UiGroup {
            anchor: Anchor::TopLeft,
            offset: [100.0, 100.0],
            size: [400.0, 88.0],
            ..UiGroup::default()
        },
        UiLayout {
            gap: 8.0,
            ..UiLayout::default()
        },
        0,
    );

    let level = slot(world, settings, [400.0, ROW_HEIGHT]);
    put(world, level, UiFocusable {});
    put(
        world,
        level,
        UiValue {
            max: 1.0,
            step: 0.05,
            big_step: Some(0.25),
            value: 0.5,
            wheel_steps: 1,
            ..UiValue::default()
        },
    );
    put(world, level, UiSlider::default());
    backdrop(world, level);
    // Right of the box, where the track does not cross the digits.
    let level_text = readout(world, level, level, 2, Anchor::CenterRight, [110.0, 0.0]);

    let quantity = slot(world, settings, [400.0, ROW_HEIGHT]);
    put(world, quantity, UiFocusable {});
    put(
        world,
        quantity,
        UiValue {
            max: 99.0,
            ..UiValue::default()
        },
    );
    put(world, quantity, Stock { left: 99 });
    put(
        world,
        quantity,
        UiLayout {
            direction: UiLayoutDirection::Row,
            gap: 8.0,
            ..UiLayout::default()
        },
    );
    backdrop(world, quantity);
    let step = |steps, big| UiValueStep {
        target: quantity,
        steps,
        big,
    };
    let minus = button(world, quantity, "-", step(-1, false));
    let number = slot(world, quantity, [120.0, ROW_HEIGHT]);
    let quantity_text = readout(world, number, quantity, 0, Anchor::Center, [0.0, 0.0]);
    let plus = button(world, quantity, "+", step(1, false));
    let ten = button(world, quantity, "+10", step(1, true));

    let list = panel(
        world,
        UiGroup {
            anchor: Anchor::TopLeft,
            offset: [100.0, 240.0],
            size: [400.0, 160.0],
            clip: UiClipShape::Rect,
            ..UiGroup::default()
        },
        UiLayout::default(),
        1,
    );
    put(world, list, UiScrollBar::default());
    let rows = (0..ROWS)
        .map(|_| {
            // The list's width minus the bar's gutter.
            let row = slot(world, list, [392.0, ROW_HEIGHT]);
            put(world, row, UiFocusable {});
            let value = UiValue {
                value: 50.0,
                wheel_steps: 1,
                ..UiValue::default()
            };
            put(world, row, value);
            put(world, row, UiSlider::default());
            backdrop(world, row);
            row
        })
        .collect();

    let cursor = spawn_with(world, UiFocus::default());
    put(world, cursor, Edits::default());
    put(world, cursor, Highlight::default());
    Page {
        level,
        quantity,
        minus,
        plus,
        ten,
        level_text,
        quantity_text,
        list,
        rows,
        cursor,
    }
}

// --- Headless demo `main` ------------------------------------------------------------------------

const SCENE: &str = concat!(
    "format: 1\n",
    "seed: 1\n",
    "entities:\n",
    "  - name: camera\n",
    "    components:\n",
    "      Transform:\n",
    "        translation:\n",
    "          - 0.0\n",
    "          - 0.0\n",
    "          - 10.0\n",
    "      Camera: {}\n",
);

/// One tick of a script: the input events injected before it runs.
pub type Tick = Vec<InputEvent>;

/// Ticks under the name of the step they belong to.
pub type Script = Vec<(&'static str, Tick)>;

fn move_to(position: [f32; 2]) -> InputEvent {
    InputEvent::MouseMove { position }
}

const DOWN: InputEvent = InputEvent::MouseDown {
    button: MouseButton::Left,
};
const UP: InputEvent = InputEvent::MouseUp {
    button: MouseButton::Left,
};

fn key(key: Key) -> [Tick; 2] {
    [
        vec![InputEvent::KeyDown { key }],
        vec![InputEvent::KeyUp { key }],
    ]
}

fn wheel_down() -> InputEvent {
    InputEvent::MouseWheel { delta: [0.0, -1.0] }
}

fn pad_down(button: GamepadButton) -> InputEvent {
    InputEvent::GamepadButtonDown { button }
}

fn pad_up(button: GamepadButton) -> InputEvent {
    InputEvent::GamepadButtonUp { button }
}

fn add(script: &mut Script, label: &'static str, ticks: impl IntoIterator<Item = Tick>) {
    script.extend(ticks.into_iter().map(|tick| (label, tick)));
}

/// `events` in one tick, then `empty` ticks with none.
fn then_wait(events: Tick, empty: usize) -> Vec<Tick> {
    let mut ticks = vec![events];
    ticks.resize(1 + empty, Tick::new());
    ticks
}

/// Where the level's thumb and the list's thumbs are, and the three buttons.
const LEVEL: [f32; 2] = [300.0, 120.0];
const MINUS: [f32; 2] = [120.0, 168.0];
const PLUS: [f32; 2] = [296.0, 168.0];
const TEN: [f32; 2] = [344.0, 168.0];
const AWAY: [f32; 2] = [1200.0, 600.0];

/// The mouse's walk over the whole page.
pub fn mouse_script() -> Script {
    let mut s = Script::new();
    add(&mut s, "press the thumb", [vec![move_to(LEVEL), DOWN]]);
    add(&mut s, "drag right", [vec![move_to([338.4, 120.0])]]);
    add(&mut s, "drop the thumb", [vec![UP]]);
    add(
        &mut s,
        "press the track",
        [vec![move_to([453.6, 120.0]), DOWN]],
    );
    add(
        &mut s,
        "drag past the end",
        [vec![move_to([2000.0, 120.0])]],
    );
    add(&mut s, "release past the end", [vec![UP]]);
    add(
        &mut s,
        "wheel over the level",
        [vec![move_to(LEVEL), wheel_down()]],
    );
    let shift = InputEvent::KeyDown { key: Key::Shift };
    add(&mut s, "shift wheel", [vec![shift, wheel_down()]]);
    add(
        &mut s,
        "shift up",
        [vec![InputEvent::KeyUp { key: Key::Shift }]],
    );
    for _ in 0..3 {
        add(
            &mut s,
            "plus ten thrice",
            [vec![move_to(TEN), DOWN], vec![UP]],
        );
    }
    for _ in 0..7 {
        add(&mut s, "plus seven", [vec![move_to(PLUS), DOWN], vec![UP]]);
    }
    add(&mut s, "hold plus", then_wait(vec![DOWN], 36));
    add(&mut s, "release plus", [vec![UP]]);
    add(&mut s, "press plus", [vec![DOWN]]);
    add(&mut s, "leave plus", then_wait(vec![move_to(AWAY)], 59));
    add(&mut s, "release outside", [vec![UP]]);
    add(&mut s, "hold minus", [vec![move_to(MINUS), DOWN], vec![UP]]);
    add(&mut s, "stock to 59", key(Key::K));
    add(&mut s, "stock to 19", key(Key::K));
    add(&mut s, "plus at the maximum", [vec![move_to(PLUS), DOWN]]);
    add(&mut s, "release at the maximum", [vec![UP]]);
    add(&mut s, "hover the list", [vec![move_to([300.0, 300.0])]]);
    add(&mut s, "wheel over the list", [vec![wheel_down()]]);
    add(&mut s, "press a row", [vec![move_to([296.0, 260.0]), DOWN]]);
    add(
        &mut s,
        "drag the row to its end",
        [vec![move_to([2000.0, 260.0])]],
    );
    add(&mut s, "release the row", [vec![UP]]);
    s
}

/// The same page from a pad alone.
pub fn pad_script() -> Script {
    use GamepadButton::{DpadDown, DpadLeft, DpadRight, LeftTrigger, RightShoulder, South};
    let tap = |button| [vec![pad_down(button)], vec![pad_up(button)]];
    let coarse_right = || {
        [
            vec![pad_down(LeftTrigger), pad_down(DpadRight)],
            vec![pad_up(DpadRight), pad_up(LeftTrigger)],
        ]
    };
    let mut s = Script::new();
    add(&mut s, "focus the level", [Tick::new()]);
    add(&mut s, "right", tap(DpadRight));
    add(
        &mut s,
        "hold right",
        then_wait(vec![pad_down(DpadRight)], 36),
    );
    add(&mut s, "release right", [vec![pad_up(DpadRight)]]);
    add(&mut s, "coarse right", coarse_right());
    add(&mut s, "right at the end", tap(DpadRight));
    add(&mut s, "down to the quantity", tap(DpadDown));
    for _ in 0..3 {
        add(&mut s, "coarse right thrice", coarse_right());
    }
    for _ in 0..7 {
        add(&mut s, "right seven", tap(DpadRight));
    }
    add(&mut s, "hold left", then_wait(vec![pad_down(DpadLeft)], 36));
    add(&mut s, "release left", [vec![pad_up(DpadLeft)]]);
    add(&mut s, "to the list", tap(RightShoulder));
    for _ in 1..ROWS {
        add(&mut s, "down the list", tap(DpadDown));
    }
    add(&mut s, "left on the last row", tap(DpadLeft));
    add(&mut s, "south on the last row", tap(South));
    s
}

/// What one tick left behind.
#[derive(Clone, Debug, PartialEq)]
pub struct Sample {
    pub label: &'static str,
    pub level: f64,
    pub quantity: f64,
    /// The quantity's `max`: what is left in stock.
    pub max: f64,
    pub rows: [f64; ROWS],
    pub level_text: String,
    pub quantity_text: String,
    /// The controls whose backdrop has the focused colour.
    pub highlighted: Vec<EntityId>,
    /// The colours of minus, plus and "+10".
    pub buttons: [[f32; 4]; 3],
    pub scroll: f32,
    pub focused: Option<EntityId>,
    pub edits: Edits,
    /// The value changes this tick reported.
    pub changes: Vec<UiValueChange>,
    pub wheel_consumed: bool,
    pub hash: u64,
}

/// The game without its page: what a snapshot is restored into.
pub fn boot() -> Result<Engine, String> {
    let mut engine = game().build().map_err(|d| d.to_string())?;
    engine.set_render_size(1920, 1080);
    engine
        .load_inline_scene(SCENE)
        .map_err(|ds| format!("{ds:?}"))?;
    Ok(engine)
}

/// The game with its page spawned.
pub fn start() -> Result<(Engine, Page), String> {
    let mut engine = boot()?;
    let page = spawn_page(engine.world_mut());
    Ok((engine, page))
}

/// Injects `events` through `input.inject` — the route the window and the editor use — runs one tick
/// and reads it back.
pub fn tick(
    engine: &mut Engine,
    page: &Page,
    label: &'static str,
    events: &[InputEvent],
) -> Result<Sample, String> {
    for event in events {
        let event = serde_json::to_value(event).map_err(|e| e.to_string())?;
        engine
            .execute(Command::InputInject(command::InputInjectParams {
                frame: None,
                event,
            }))
            .map_err(|e| format!("{e:?}"))?;
    }
    engine
        .execute(Command::SimStep(command::SimStepParams {
            ticks: 1,
            hash: false,
        }))
        .map_err(|e| format!("{e:?}"))?;
    let hash = engine.world_hash().map_err(|d| d.to_string())?.as_u64();
    let world = engine.world();
    let value = |id| world.get::<UiValue>(id).ok().flatten();
    let number = |id| value(id).map_or(f64::NAN, |v| v.value);
    let text = |id| {
        let text = world.get::<UiText>(id).ok().flatten();
        text.map_or_else(String::new, |t| t.text.clone())
    };
    let color = |id| {
        let rect = world.get::<UiRect>(id).ok().flatten();
        rect.map_or([0.0; 4], |r| r.color)
    };
    Ok(Sample {
        label,
        level: number(page.level),
        quantity: number(page.quantity),
        max: value(page.quantity).map_or(f64::NAN, |v| v.max),
        rows: std::array::from_fn(|row| number(page.rows[row])),
        level_text: text(page.level_text),
        quantity_text: text(page.quantity_text),
        highlighted: world
            .entities()
            .filter_map(|id| world.get::<UiRect>(id).ok().flatten())
            .filter(|rect| rect.color == FOCUSED)
            .filter_map(|rect| rect.group)
            .collect(),
        buttons: [page.minus, page.plus, page.ten].map(color),
        scroll: world
            .get::<UiLayout>(page.list)
            .ok()
            .flatten()
            .map_or(0.0, |layout| layout.scroll),
        focused: world
            .get::<UiFocusState>(page.cursor)
            .ok()
            .flatten()
            .and_then(|state| state.focused),
        edits: world
            .get::<Edits>(page.cursor)
            .ok()
            .flatten()
            .copied()
            .unwrap_or_default(),
        changes: world
            .resource::<Changes>()
            .map_or_else(Vec::new, |changes| changes.0.clone()),
        wheel_consumed: world
            .get::<UiPointerState>(page.cursor)
            .ok()
            .flatten()
            .is_some_and(|state| state.wheel_consumed),
        hash,
    })
}

/// Builds the game, spawns the page and runs `script`, one tick per entry.
pub fn run(script: &[(&'static str, Tick)]) -> Result<(Page, Vec<Sample>), String> {
    let (mut engine, page) = start()?;
    let samples = script
        .iter()
        .map(|(label, events)| tick(&mut engine, &page, label, events))
        .collect::<Result<_, _>>()?;
    Ok((page, samples))
}

fn main() -> ExitCode {
    for (name, script) in [("mouse", mouse_script()), ("pad", pad_script())] {
        let samples = match run(&script) {
            Ok((_, samples)) => samples,
            Err(error) => {
                eprintln!("{error}");
                return ExitCode::FAILURE;
            }
        };
        println!("{name}:");
        let mut last = None;
        for (tick, s) in samples.iter().enumerate() {
            let now = (s.level, s.quantity, s.rows, s.scroll, s.edits.commits);
            if last == Some(now) {
                continue;
            }
            last = Some(now);
            println!(
                "tick {tick:3}: {:<24} level {:<4}  quantity {:>2} of {:>2}  scroll {:3}  rows {:?}  commits {:2}",
                s.label, s.level_text, s.quantity_text, s.max, s.scroll, s.rows, s.edits.commits
            );
        }
        let edits = samples.last().map(|s| s.edits).unwrap_or_default();
        println!(
            "{} previews, {} commits, {} activations, last saved {}",
            edits.previews, edits.commits, edits.activations, edits.saved
        );
    }
    ExitCode::SUCCESS
}
