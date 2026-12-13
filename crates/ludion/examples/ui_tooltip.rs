//! Text tooltips on two settings and one shared card for a grid of items: the copyable pattern for
//! `UiTooltip`, driven by the mouse and by a pad.
//!
//! The master volume's tooltip says its value. The voice volume is disabled while the master is at
//! 0, and only then has a tooltip, which says why. Every item names the same `panel`: one card,
//! authored `visible: false`, that the game fills when `ui_tooltip_step` reports a new source. One
//! system runs the steps in the order they need: focus, pointer, whatever writes tooltip text, then
//! the tooltip step.
//!
//! The headless `main` drives a scripted mouse run and a scripted pad run over the engine's real
//! input route and prints every change of what is shown.
//!
//! ```text
//! cargo run -p ludion --example ui_tooltip
//! ```

use ludion::prelude::*;
use std::process::ExitCode;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

// --- The game (copyable) -------------------------------------------------------------------------

/// The card's backdrop.
pub const CARD_BACK: [f32; 4] = [0.05, 0.06, 0.09, 0.97];
/// The backdrop of the focused control or item, and of every other one.
pub const FOCUSED: [f32; 4] = [0.1, 0.3, 0.8, 0.75];
pub const UNFOCUSED: [f32; 4] = [0.02, 0.03, 0.05, 0.6];

/// The items of the grid: name, power, weight and icon colour.
pub const ITEMS: [(&str, u32, u32, [f32; 4]); 6] = [
    ("Lantern", 4, 2, [0.9, 0.7, 0.1, 1.0]),
    ("Rope", 1, 5, [0.6, 0.45, 0.25, 1.0]),
    ("Compass", 2, 1, [0.2, 0.6, 0.9, 1.0]),
    ("Flask", 7, 3, [0.3, 0.8, 0.4, 1.0]),
    ("Chisel", 5, 4, [0.7, 0.7, 0.75, 1.0]),
    ("Bellows", 3, 8, [0.8, 0.3, 0.2, 1.0]),
];

/// On an item: what the card shows for it.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, Default, PartialEq)]
pub struct Item {
    pub title: String,
    pub power: u32,
    pub weight: u32,
    pub color: [f32; 4],
}

/// On the card's `UiGroup`: the elements the game fills.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq)]
pub struct Card {
    #[schemars(with = "EntityRefSchema")]
    pub icon: EntityId,
    #[schemars(with = "EntityRefSchema")]
    pub title: EntityId,
    #[schemars(with = "EntityRefSchema")]
    pub power: EntityId,
    #[schemars(with = "EntityRefSchema")]
    pub weight: EntityId,
}

/// On a volume control: its name, and the volume that silences it at 0.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, Default, PartialEq)]
pub struct Volume {
    pub name: String,
    #[schemars(with = "Option<EntityRefSchema>")]
    pub needs: Option<EntityId>,
}

/// Game state on the cursor entity: what is highlighted, so the backdrops are written only when
/// the focus changes.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, Default, PartialEq)]
pub struct Highlight {
    #[schemars(with = "Option<EntityRefSchema>")]
    pub item: Option<EntityId>,
}

pub fn game() -> EngineBuilder {
    Engine::builder()
        .components(|reg| {
            reg.register::<Item>("Item")?;
            reg.register::<Card>("Card")?;
            reg.register::<Volume>("Volume")?;
            reg.register::<Highlight>("Highlight")
        })
        .system("menu_system", menu_system)
}

fn menu_system(world: &mut World, ctx: &SystemCtx) {
    let Some(input) = world.resource::<InputState>() else {
        return;
    };
    let extent = world
        .resource::<RenderExtent>()
        .map_or((1920, 1080), |extent| extent.size());
    let nav = UiFocusNav::from_input(input);
    let pointer = UiPointer::from_input(input, extent);
    if input.was_pressed(Key::M) {
        mute(world);
    }
    let cursors: Vec<EntityId> = world.query_ids::<(&UiFocus,)>().map(|(id, _)| id).collect();
    for &cursor in &cursors {
        ui_focus_step(world, cursor, nav, ctx.time.rate());
        ui_pointer_step(world, cursor, pointer, ctx.time);
        // After both steps: either one can move the focus.
        restyle(world, cursor);
    }
    // Whatever writes tooltip text comes before the tooltip step, to show the same tick.
    write_volumes(world);
    for &cursor in &cursors {
        let tooltip = ui_tooltip_step(world, cursor, ctx.time);
        // In the same tick, so the card is never drawn with another item's content. A game whose
        // items change under the mouse fills it again when they do.
        if tooltip.changed
            && let Some(source) = tooltip.source
        {
            fill_card(world, source);
        }
    }
}

/// Fills the panel of `source`'s tooltip with that item.
fn fill_card(world: &mut World, source: EntityId) {
    let Some(item) = world.get::<Item>(source).ok().flatten().cloned() else {
        return;
    };
    let panel = world
        .get::<UiTooltip>(source)
        .ok()
        .flatten()
        .and_then(|tooltip| tooltip.panel);
    let Some(card) = panel.and_then(|panel| world.get::<Card>(panel).ok().flatten().copied())
    else {
        return;
    };
    if let Ok(Some(icon)) = world.get_mut::<UiRect>(card.icon) {
        icon.color = item.color;
    }
    for (id, line) in [
        (card.title, item.title),
        (card.power, format!("Power {}", item.power)),
        (card.weight, format!("Weight {}", item.weight)),
    ] {
        if let Ok(Some(text)) = world.get_mut::<UiText>(id) {
            text.text = line;
        }
    }
}

/// Disables a volume whose master is at 0, and writes each volume's tooltip.
fn write_volumes(world: &mut World) {
    let volumes: Vec<(EntityId, Volume)> = world
        .query_ids::<(&Volume,)>()
        .map(|(id, (volume,))| (id, volume.clone()))
        .collect();
    for (id, volume) in volumes {
        let silencer = volume.needs.and_then(|needed| {
            let value = world.get::<UiValue>(needed).ok().flatten()?;
            let name = &world.get::<Volume>(needed).ok().flatten()?.name;
            (value.value <= value.min).then(|| name.clone())
        });
        let Ok(Some(value)) = world.get::<UiValue>(id) else {
            continue;
        };
        let percent = value.fraction() * 100.0;
        if value.enabled != silencer.is_none()
            && let Ok(Some(value)) = world.get_mut::<UiValue>(id)
        {
            value.enabled = silencer.is_none();
        }
        let shown = match silencer {
            Some(master) => format!("{} is off while {master} is at 0", volume.name),
            // A dependent volume that works needs no explaining: an empty tooltip shows nothing.
            None if volume.needs.is_some() => String::new(),
            None => format!("{} {percent:.0}%", volume.name),
        };
        if let Ok(Some(tooltip)) = world.get::<UiTooltip>(id)
            && tooltip.text != shown
            && let Ok(Some(tooltip)) = world.get_mut::<UiTooltip>(id)
        {
            tooltip.text = shown;
        }
    }
}

/// Sets every master volume to its minimum.
fn mute(world: &mut World) {
    let masters: Vec<EntityId> = world
        .query_ids::<(&Volume,)>()
        .filter(|(_, (volume,))| volume.needs.is_none())
        .map(|(id, _)| id)
        .collect();
    for id in masters {
        if let Ok(Some(value)) = world.get_mut::<UiValue>(id) {
            value.value = value.min;
        }
    }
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

/// The `fill_group` rect behind a control or item.
fn backdrop_of(world: &World, item: EntityId) -> Option<EntityId> {
    world.entities().find(|&id| {
        world
            .get::<UiRect>(id)
            .ok()
            .flatten()
            .is_some_and(|rect| rect.fill_group && rect.group == Some(item))
    })
}

/// The menu's entities.
pub struct Menu {
    pub master: EntityId,
    pub voice: EntityId,
    pub items: Vec<EntityId>,
    pub card: Card,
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

/// A focusable box of `size` in `parent`'s layout, over a backdrop that shows the focus.
fn control(world: &mut World, parent: EntityId, size: [f32; 2]) -> EntityId {
    let id = spawn_with(
        world,
        UiGroup {
            size,
            group: Some(parent),
            ..UiGroup::default()
        },
    );
    put(world, id, UiFocusable {});
    spawn_with(
        world,
        UiRect {
            color: UNFOCUSED,
            order: -1,
            group: Some(id),
            fill_group: true,
            ..UiRect::default()
        },
    );
    id
}

fn volume(
    world: &mut World,
    column: EntityId,
    name: &str,
    needs: Option<EntityId>,
    value: f64,
) -> EntityId {
    let id = control(world, column, [400.0, 40.0]);
    put(
        world,
        id,
        UiValue {
            max: 1.0,
            step: 0.05,
            value,
            ..UiValue::default()
        },
    );
    put(world, id, UiSlider::default());
    let name = name.to_string();
    put(world, id, Volume { name, needs });
    // Its text is written by `write_volumes`.
    put(world, id, UiTooltip::default());
    id
}

/// The shared card. Hidden as authored: the tooltip shows it without writing `visible`.
fn spawn_card(world: &mut World) -> (EntityId, Card) {
    let panel = spawn_with(
        world,
        UiGroup {
            size: [200.0, 112.0],
            visible: false,
            ..UiGroup::default()
        },
    );
    spawn_with(
        world,
        UiRect {
            color: CARD_BACK,
            order: -1,
            group: Some(panel),
            fill_group: true,
            ..UiRect::default()
        },
    );
    let icon = spawn_with(
        world,
        UiRect {
            offset: [12.0, 12.0],
            size: [32.0, 32.0],
            group: Some(panel),
            ..UiRect::default()
        },
    );
    let mut line = |offset| {
        spawn_with(
            world,
            UiText {
                offset,
                size: 20.0,
                group: Some(panel),
                ..UiText::default()
            },
        )
    };
    let card = Card {
        icon,
        title: line([56.0, 18.0]),
        power: line([12.0, 56.0]),
        weight: line([12.0, 82.0]),
    };
    put(world, panel, card);
    (panel, card)
}

/// Spawns the settings column, the item grid at the right edge, their card and the cursor.
pub fn spawn_menu(world: &mut World) -> Menu {
    let column = spawn_with(
        world,
        UiGroup {
            anchor: Anchor::TopLeft,
            offset: [100.0, 100.0],
            size: [400.0, 88.0],
            ..UiGroup::default()
        },
    );
    put(
        world,
        column,
        UiLayout {
            gap: 8.0,
            ..UiLayout::default()
        },
    );
    put(world, column, UiFocusGroup::default());
    let master = volume(world, column, "Master volume", None, 0.5);
    let voice = volume(world, column, "Voice volume", Some(master), 0.8);

    let grid = spawn_with(
        world,
        UiGroup {
            anchor: Anchor::TopRight,
            offset: [0.0, 500.0],
            size: [208.0, 136.0],
            ..UiGroup::default()
        },
    );
    put(
        world,
        grid,
        UiLayout {
            direction: UiLayoutDirection::Grid,
            columns: 3,
            gap: 8.0,
            ..UiLayout::default()
        },
    );
    put(
        world,
        grid,
        UiFocusGroup {
            order: 1,
            last: None,
        },
    );

    let (panel, card) = spawn_card(world);
    let items = ITEMS
        .iter()
        .map(|&(title, power, weight, color)| {
            let id = control(world, grid, [64.0, 64.0]);
            spawn_with(
                world,
                UiRect {
                    anchor: Anchor::Center,
                    size: [40.0, 40.0],
                    color,
                    group: Some(id),
                    ..UiRect::default()
                },
            );
            let title = title.to_string();
            put(
                world,
                id,
                Item {
                    title,
                    power,
                    weight,
                    color,
                },
            );
            put(
                world,
                id,
                UiTooltip {
                    panel: Some(panel),
                    ..UiTooltip::default()
                },
            );
            id
        })
        .collect();

    let cursor = spawn_with(world, UiFocus::default());
    put(world, cursor, UiTooltipView::default());
    put(world, cursor, Highlight::default());
    Menu {
        master,
        voice,
        items,
        card,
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

fn add(script: &mut Script, label: &'static str, ticks: impl IntoIterator<Item = Tick>) {
    script.extend(ticks.into_iter().map(|tick| (label, tick)));
}

/// `events` in one tick, then `empty` ticks with none.
fn then_wait(events: Tick, empty: usize) -> Vec<Tick> {
    let mut ticks = vec![events];
    ticks.resize(1 + empty, Tick::new());
    ticks
}

/// The centres of the grid's first row, and of the two volumes.
const FIRST: [f32; 2] = [1744.0, 532.0];
const SECOND: [f32; 2] = [1816.0, 532.0];
const AT_THE_EDGE: [f32; 2] = [1888.0, 532.0];
const MASTER: [f32; 2] = [300.0, 120.0];
const VOICE: [f32; 2] = [300.0, 168.0];

/// The default delays in ticks: the first wait, and the one just after another tooltip.
const DELAY: usize = 30;
const NEXT: usize = 6;

/// The mouse's walk over the items and the volumes.
pub fn mouse_script() -> Script {
    let move_to = |position| InputEvent::MouseMove { position };
    let button = MouseButton::Left;
    let mut s = Script::new();
    add(
        &mut s,
        "rest on an item",
        then_wait(vec![move_to(FIRST)], DELAY),
    );
    add(
        &mut s,
        "move to its neighbour",
        then_wait(vec![move_to(SECOND)], NEXT),
    );
    add(
        &mut s,
        "move to the screen edge",
        then_wait(vec![move_to(AT_THE_EDGE)], NEXT),
    );
    add(
        &mut s,
        "press",
        then_wait(vec![InputEvent::MouseDown { button }], 8),
    );
    add(
        &mut s,
        "release",
        then_wait(vec![InputEvent::MouseUp { button }], 8),
    );
    add(
        &mut s,
        "rest on the master volume",
        then_wait(vec![move_to(MASTER)], DELAY),
    );
    add(
        &mut s,
        "rest on the voice volume",
        then_wait(vec![move_to(VOICE)], DELAY),
    );
    add(&mut s, "mute", [vec![InputEvent::KeyDown { key: Key::M }]]);
    add(
        &mut s,
        "key up",
        then_wait(vec![InputEvent::KeyUp { key: Key::M }], 8),
    );
    s
}

/// The same menu from a pad alone.
pub fn pad_script() -> Script {
    use GamepadButton::{DpadRight, RightShoulder};
    let down = |button| vec![InputEvent::GamepadButtonDown { button }];
    let up = |button| vec![InputEvent::GamepadButtonUp { button }];
    let mut s = Script::new();
    add(&mut s, "open", [Tick::new()]);
    add(&mut s, "turn the volume up", [down(DpadRight)]);
    add(
        &mut s,
        "turn the volume up",
        then_wait(up(DpadRight), DELAY - 1),
    );
    add(&mut s, "and again", [down(DpadRight), up(DpadRight)]);
    for (label, button) in [
        ("to the items", RightShoulder),
        ("to the neighbour", DpadRight),
        ("to the screen edge", DpadRight),
    ] {
        add(&mut s, label, [down(button)]);
        add(&mut s, label, then_wait(up(button), NEXT - 1));
    }
    s
}

/// What the card holds: its three lines and its icon's colour.
#[derive(Clone, Debug, PartialEq)]
pub struct CardText {
    pub lines: [String; 3],
    pub color: [f32; 4],
}

/// What one tick left behind.
#[derive(Clone, Debug, PartialEq)]
pub struct Sample {
    pub label: &'static str,
    /// The element whose tooltip is up.
    pub source: Option<EntityId>,
    /// Its text, for a text tooltip.
    pub text: Option<String>,
    /// The card's content, for a panel tooltip.
    pub card: Option<CardText>,
    pub focused: Option<EntityId>,
    /// The controls and items whose backdrop has the focused colour.
    pub highlighted: Vec<EntityId>,
    pub master: f64,
    pub voice_enabled: bool,
    pub hash: u64,
}

/// The game without its menu: what a snapshot is restored into.
pub fn boot() -> Result<Engine, String> {
    let mut engine = game().build().map_err(|d| d.to_string())?;
    engine.set_render_size(1920, 1080);
    engine
        .load_inline_scene(SCENE)
        .map_err(|ds| format!("{ds:?}"))?;
    Ok(engine)
}

/// The game with its menu spawned.
pub fn start() -> Result<(Engine, Menu), String> {
    let mut engine = boot()?;
    let menu = spawn_menu(engine.world_mut());
    Ok((engine, menu))
}

/// Injects `events` through `input.inject` — the route the window and the editor use — runs one tick
/// and reads it back.
pub fn tick(
    engine: &mut Engine,
    menu: &Menu,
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
    let source = world
        .get::<UiTooltipState>(menu.cursor)
        .ok()
        .flatten()
        .filter(|state| state.shown)
        .and_then(|state| state.source);
    let tooltip = source.and_then(|id| world.get::<UiTooltip>(id).ok().flatten());
    let line = |id| {
        let text = world.get::<UiText>(id).ok().flatten();
        text.map_or_else(String::new, |t| t.text.clone())
    };
    let card = tooltip.and_then(|t| t.panel).map(|_| CardText {
        lines: [menu.card.title, menu.card.power, menu.card.weight].map(line),
        color: world
            .get::<UiRect>(menu.card.icon)
            .ok()
            .flatten()
            .map_or([0.0; 4], |r| r.color),
    });
    Ok(Sample {
        label,
        source,
        text: tooltip
            .filter(|t| t.panel.is_none())
            .map(|t| t.text.clone()),
        card,
        focused: world
            .get::<UiFocusState>(menu.cursor)
            .ok()
            .flatten()
            .and_then(|state| state.focused),
        highlighted: world
            .entities()
            .filter_map(|id| world.get::<UiRect>(id).ok().flatten())
            .filter(|rect| rect.color == FOCUSED)
            .filter_map(|rect| rect.group)
            .collect(),
        master: world
            .get::<UiValue>(menu.master)
            .ok()
            .flatten()
            .map_or(f64::NAN, |v| v.value),
        voice_enabled: world
            .get::<UiValue>(menu.voice)
            .ok()
            .flatten()
            .is_some_and(|v| v.enabled),
        hash,
    })
}

/// Builds the game, spawns the menu and runs `script`, one tick per entry.
pub fn run(script: &[(&'static str, Tick)]) -> Result<(Menu, Vec<Sample>), String> {
    let (mut engine, menu) = start()?;
    let samples = script
        .iter()
        .map(|(label, events)| tick(&mut engine, &menu, label, events))
        .collect::<Result<_, _>>()?;
    Ok((menu, samples))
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
            let shown = match (&s.text, &s.card) {
                (Some(text), _) => text.clone(),
                (None, Some(card)) => format!("card: {}", card.lines.join(", ")),
                (None, None) => "nothing".to_string(),
            };
            if last.as_ref() == Some(&shown) {
                continue;
            }
            println!("tick {tick:3}: {:<26} {shown}", s.label);
            last = Some(shown);
        }
    }
    ExitCode::SUCCESS
}
