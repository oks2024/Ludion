//! A controller walks a 24-card grid and an order menu: the copyable pattern for focus across panels.
//!
//! The grid is a `UiGroup` showing two of its four rows (`clip: rect`, no `fit`), laid out by
//! `UiLayout { direction: grid, columns: 6 }`; the menu is a column of five buttons. Each panel carries
//! `UiFocusGroup` (the grid `order: 0`, the menu `order: 1`) and every card and button `UiFocusable`.
//! One cursor entity carries `UiFocus`. The game's `focus_system` builds a `UiFocusNav` from the input,
//! calls `ui_focus_step` once per tick, recolours the focused item only when the focus changed, and
//! counts activations. The engine scrolls the grid so the focused card shows whole.
//!
//! The headless `main` drives a scripted pad over the engine's real input route — d-pad taps through
//! every card, `RightShoulder` to the menu, d-pad down through the buttons, `South` on the last — and
//! prints each focus move with the grid's scroll.
//!
//! ```text
//! cargo run -p ludion --example ui_focus
//! ```

use ludion::prelude::*;
use std::process::ExitCode;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

// --- The game (copyable) -------------------------------------------------------------------------

/// A card's size; the grid shows two rows of them.
pub const CARD: [f32; 2] = [140.0, 180.0];
const GAP: f32 = 8.0;
const PADDING: f32 = 12.0;
/// Six cards across and two rows down, with the gaps and the padding.
const GRID_SIZE: [f32; 2] = [
    6.0 * CARD[0] + 5.0 * GAP + 2.0 * PADDING,
    2.0 * CARD[1] + GAP + 2.0 * PADDING,
];
const IDLE: [f32; 4] = [0.12, 0.14, 0.2, 0.9];
const BUTTON: [f32; 4] = [0.3, 0.5, 0.9, 1.0];
const FOCUSED: [f32; 4] = [0.95, 0.75, 0.2, 1.0];

/// Game state on the cursor entity: the item last highlighted, so the colours are written only
/// when the focus changes.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, Default, PartialEq)]
pub struct Highlight {
    #[schemars(with = "Option<EntityRefSchema>")]
    pub item: Option<EntityId>,
    /// The highlighted item's own colour, restored when the focus leaves it.
    pub restore: [f32; 4],
}

/// Game state on the cursor entity: how many activations fired and the last activated item.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, Default, PartialEq)]
pub struct Activated {
    pub count: u32,
    #[schemars(with = "Option<EntityRefSchema>")]
    pub last: Option<EntityId>,
}

pub fn game() -> EngineBuilder {
    Engine::builder()
        .components(|reg| {
            reg.register::<Highlight>("Highlight")?;
            reg.register::<Activated>("Activated")
        })
        .system("focus_system", focus_system)
}

/// Moves every cursor's focus for this tick, then styles the highlight and records an activation.
fn focus_system(world: &mut World, ctx: &SystemCtx) {
    // Copy the intent out so the input borrow ends before the step writes the world.
    let Some(nav) = world.resource::<InputState>().map(UiFocusNav::from_input) else {
        return;
    };
    let cursors: Vec<EntityId> = world.query_ids::<(&UiFocus,)>().map(|(id, _)| id).collect();
    for cursor in cursors {
        let activation = ui_focus_step(world, cursor, nav, ctx.time.rate()).activation;
        let focused = world
            .get::<UiFocusState>(cursor)
            .ok()
            .flatten()
            .and_then(|state| state.focused);
        restyle(world, cursor, focused);
        if let Some(activation) = activation
            && let Ok(Some(activated)) = world.get_mut::<Activated>(cursor)
        {
            activated.count += 1;
            activated.last = Some(activation.item);
        }
    }
}

/// Moves the highlight colour to `focused` when it is not already there.
fn restyle(world: &mut World, cursor: EntityId, focused: Option<EntityId>) {
    let Some(highlight) = world.get::<Highlight>(cursor).ok().flatten().copied() else {
        return;
    };
    if highlight.item == focused {
        return;
    }
    if let Some(rect) = highlight.item.and_then(|item| backdrop(world, item))
        && let Ok(Some(ui)) = world.get_mut::<UiRect>(rect)
    {
        ui.color = highlight.restore;
    }
    let mut next = Highlight {
        item: focused,
        restore: highlight.restore,
    };
    if let Some(rect) = focused.and_then(|item| backdrop(world, item))
        && let Ok(Some(ui)) = world.get_mut::<UiRect>(rect)
    {
        next.restore = ui.color;
        ui.color = FOCUSED;
    }
    world.insert(cursor, next).unwrap();
}

/// The rect that shows `item`: a button is its own `UiRect`, a card the `fill_group` rect inside it.
fn backdrop(world: &World, item: EntityId) -> Option<EntityId> {
    if world.get::<UiRect>(item).ok().flatten().is_some() {
        return Some(item);
    }
    world.entities().find(|&id| {
        world
            .get::<UiRect>(id)
            .ok()
            .flatten()
            .is_some_and(|rect| rect.fill_group && rect.group == Some(item))
    })
}

/// The panels' entities.
pub struct Panels {
    pub grid: EntityId,
    pub cards: Vec<EntityId>,
    pub buttons: Vec<EntityId>,
    pub cursor: EntityId,
}

fn spawn_with<C: Component>(world: &mut World, component: C) -> EntityId {
    let id = world.spawn();
    world.insert(id, component).unwrap();
    id
}

/// Spawns the card grid, the order menu and the cursor.
pub fn spawn_panels(world: &mut World) -> Panels {
    let grid = spawn_with(
        world,
        UiGroup {
            anchor: Anchor::TopLeft,
            offset: [24.0, 24.0],
            size: GRID_SIZE,
            clip: UiClipShape::Rect,
            ..UiGroup::default()
        },
    );
    world
        .insert(
            grid,
            UiLayout {
                direction: UiLayoutDirection::Grid,
                columns: 6,
                gap: GAP,
                padding: PADDING,
                ..UiLayout::default()
            },
        )
        .unwrap();
    world.insert(grid, UiFocusGroup::default()).unwrap();
    let cards = (0..24)
        .map(|_| {
            let card = spawn_with(
                world,
                UiGroup {
                    size: CARD,
                    group: Some(grid),
                    ..UiGroup::default()
                },
            );
            world.insert(card, UiFocusable {}).unwrap();
            spawn_with(
                world,
                UiRect {
                    color: IDLE,
                    fill_group: true,
                    group: Some(card),
                    ..UiRect::default()
                },
            );
            card
        })
        .collect();

    let menu = spawn_with(
        world,
        UiGroup {
            anchor: Anchor::BottomRight,
            offset: [-24.0, -24.0],
            ..UiGroup::default()
        },
    );
    world
        .insert(
            menu,
            UiLayout {
                gap: 4.0,
                padding: 12.0,
                fit: UiLayoutFit::Both,
                ..UiLayout::default()
            },
        )
        .unwrap();
    world
        .insert(
            menu,
            UiFocusGroup {
                order: 1,
                last: None,
            },
        )
        .unwrap();
    let buttons = (0..5)
        .map(|_| {
            let button = spawn_with(
                world,
                UiRect {
                    size: [280.0, 48.0],
                    color: BUTTON,
                    group: Some(menu),
                    ..UiRect::default()
                },
            );
            world.insert(button, UiFocusable {}).unwrap();
            button
        })
        .collect();

    let cursor = spawn_with(world, UiFocus::default());
    world.insert(cursor, Highlight::default()).unwrap();
    world.insert(cursor, Activated::default()).unwrap();
    Panels {
        grid,
        cards,
        buttons,
        cursor,
    }
}

// --- Headless demo `main` ------------------------------------------------------------------------

/// One tick of the script: the input events injected before it runs.
pub type Tick = Vec<InputEvent>;

/// A d-pad or face-button tap: pressed for one tick, released the next.
pub fn tap(button: GamepadButton) -> [Tick; 2] {
    [
        vec![InputEvent::GamepadButtonDown { button }],
        vec![InputEvent::GamepadButtonUp { button }],
    ]
}

/// The left stick pushed right for `ticks` ticks, then released.
pub fn hold_stick_right(ticks: usize) -> Vec<Tick> {
    let axis = |value| InputEvent::GamepadAxis {
        axis: GamepadAxis::LeftStickX,
        value,
    };
    let mut script = vec![vec![axis(1.0)]];
    script.extend(std::iter::repeat_n(Vec::new(), ticks - 1));
    script.push(vec![axis(0.0)]);
    script
}

/// The acceptance walk: a snake through the grid's rows, `RightShoulder` into the menu, down
/// through its buttons, and `South` on the last.
pub fn walk() -> Vec<Tick> {
    let mut script = vec![Vec::new()]; // the first tick focuses card 0
    for row in 0..4 {
        let across = if row % 2 == 0 {
            GamepadButton::DpadRight
        } else {
            GamepadButton::DpadLeft
        };
        for _ in 0..5 {
            script.extend(tap(across));
        }
        if row < 3 {
            script.extend(tap(GamepadButton::DpadDown));
        }
    }
    script.extend(tap(GamepadButton::RightShoulder));
    for _ in 0..4 {
        script.extend(tap(GamepadButton::DpadDown));
    }
    script.extend(tap(GamepadButton::South));
    script
}

/// What one tick left behind.
#[derive(Clone, Debug, PartialEq)]
pub struct Sample {
    pub focused: Option<EntityId>,
    pub grid_scroll: f32,
    pub activated: Activated,
    pub hash: u64,
}

/// A scripted run: the panels and one sample per tick.
pub struct Report {
    pub panels: Panels,
    pub samples: Vec<Sample>,
}

/// Builds the game, spawns the panels and runs `script` one tick per entry, injecting each tick's
/// events through `input.inject` — the route the window and the editor use.
pub fn run(script: &[Tick]) -> Result<Report, String> {
    let mut engine = game().build().map_err(|d| d.to_string())?;
    engine
        .load_inline_scene("format: 1\nseed: 1\nentities: []\n")
        .map_err(|ds| format!("{ds:?}"))?;
    let panels = spawn_panels(engine.world_mut());
    let mut samples = Vec::new();
    for events in script {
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
        let world = engine.world();
        let focused = world
            .get::<UiFocusState>(panels.cursor)
            .ok()
            .flatten()
            .and_then(|state| state.focused);
        let grid_scroll = world
            .get::<UiLayout>(panels.grid)
            .ok()
            .flatten()
            .map_or(0.0, |layout| layout.scroll);
        let activated = world
            .get::<Activated>(panels.cursor)
            .ok()
            .flatten()
            .copied()
            .unwrap_or_default();
        let hash = engine.world_hash().map_err(|d| d.to_string())?.as_u64();
        samples.push(Sample {
            focused,
            grid_scroll,
            activated,
            hash,
        });
    }
    Ok(Report { panels, samples })
}

/// Names an item: `card k` or `button k`.
pub fn name(panels: &Panels, item: EntityId) -> String {
    if let Some(k) = panels.cards.iter().position(|&c| c == item) {
        format!("card {k}")
    } else if let Some(k) = panels.buttons.iter().position(|&b| b == item) {
        format!("button {k}")
    } else {
        format!("{item:?}")
    }
}

fn main() -> ExitCode {
    let report = match run(&walk()) {
        Ok(report) => report,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    let mut last = None;
    for (tick, sample) in report.samples.iter().enumerate() {
        if sample.focused != last {
            last = sample.focused;
            let at = sample
                .focused
                .map_or("nothing".to_string(), |item| name(&report.panels, item));
            println!(
                "tick {tick:3}: focus {at:<9} grid scroll {}",
                sample.grid_scroll
            );
        }
    }
    let activated = report
        .samples
        .last()
        .map(|s| s.activated)
        .unwrap_or_default();
    let on = activated
        .last
        .map_or("nothing".to_string(), |item| name(&report.panels, item));
    println!("activations: {} (last on {on})", activated.count);
    ExitCode::SUCCESS
}
