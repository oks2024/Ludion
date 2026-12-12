//! A mouse and a pad share a 24-card grid and an order menu, and a click on a card does not also
//! select the ground: the copyable pattern for pointer routing over UI panels.
//!
//! The panels are `ui_focus`'s: a `UiGroup` grid of cards showing two of its four rows, laid out by
//! `UiLayout`, and a menu of five buttons, each panel a `UiFocusGroup` of `UiFocusable` items, one
//! cursor entity carrying `UiFocus`. Two systems run, UI first. `ui_system` builds a `UiFocusNav` and
//! a `UiPointer` from the input, calls `ui_focus_step` then `ui_pointer_step`, recolours the focused
//! item when the focus changed and counts activations. `ground_pick_system` runs after it: on a left
//! press it skips when the cursor's `UiPointerState.consumed` says UI took the pointer, else records
//! the ground point under the mouse (`math::camera_ray` onto `y = 0`).
//!
//! The headless `main` drives a scripted pad and mouse over the engine's real input route — d-pad
//! taps across the first cards, the mouse onto card 7 and a click, then a click on open ground — and
//! prints each focus move, activation and ground pick.
//!
//! ```text
//! cargo run -p ludion --example ui_pointer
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

/// Game state on the cursor entity: how many activations fired and the last one.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, Default, PartialEq)]
pub struct Activated {
    pub count: u32,
    #[schemars(with = "Option<EntityRefSchema>")]
    pub last: Option<EntityId>,
    /// The activated `UiList` line, when the item is a list.
    pub index: Option<u32>,
}

/// Game state on the cursor entity: how many left presses reached the ground, and the last
/// ground point `[x, z]`.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, Default, PartialEq)]
pub struct GroundPicks {
    pub count: u32,
    pub last: Option<[f32; 2]>,
}

pub fn game() -> EngineBuilder {
    Engine::builder()
        .components(|reg| {
            reg.register::<Highlight>("Highlight")?;
            reg.register::<Activated>("Activated")?;
            reg.register::<GroundPicks>("GroundPicks")
        })
        // UI first: the ground pick reads the `consumed` flag the UI step wrote this tick.
        .system("ui_system", ui_system)
        .system("ground_pick_system", ground_pick_system)
}

/// Routes the pad and the mouse to every cursor for this tick, then styles the highlight and
/// records an activation.
fn ui_system(world: &mut World, ctx: &SystemCtx) {
    // Copy the intent out so the input borrow ends before the steps write the world.
    let Some(input) = world.resource::<InputState>() else {
        return;
    };
    let extent = world
        .resource::<RenderExtent>()
        .map_or((1920, 1080), |extent| extent.size());
    let nav = UiFocusNav::from_input(input);
    let pointer = UiPointer::from_input(input, extent);
    let cursors: Vec<EntityId> = world.query_ids::<(&UiFocus,)>().map(|(id, _)| id).collect();
    for cursor in cursors {
        let pad = ui_focus_step(world, cursor, nav, ctx.time.rate()).activation;
        let mouse = ui_pointer_step(world, cursor, pointer, ctx.time).activation;
        let focused = world
            .get::<UiFocusState>(cursor)
            .ok()
            .flatten()
            .and_then(|state| state.focused);
        restyle(world, cursor, focused);
        for activation in [pad, mouse].into_iter().flatten() {
            if let Ok(Some(activated)) = world.get_mut::<Activated>(cursor) {
                activated.count += 1;
                activated.last = Some(activation.item);
                activated.index = activation.index;
            }
        }
    }
}

/// On a left press, records where the mouse meets the ground — unless UI took the pointer.
fn ground_pick_system(world: &mut World, _ctx: &SystemCtx) {
    let Some(input) = world.resource::<InputState>() else {
        return;
    };
    if !input.mouse().was_pressed(MouseButton::Left) {
        return;
    }
    let position = input.mouse().position();
    let extent = world
        .resource::<RenderExtent>()
        .map_or((1920, 1080), |extent| extent.size());
    let Some((camera, eye)) = world
        .query::<(&Camera, &Transform)>()
        .next()
        .map(|(camera, eye)| (camera.clone(), *eye))
    else {
        return;
    };
    let projection = match camera.projection {
        Projection::Perspective { fov_y_deg } => math::Projection::Perspective { fov_y_deg },
        Projection::Orthographic { height, .. } => math::Projection::Orthographic { height },
    };
    let ground = math::camera_ray(
        eye.translation,
        eye.rotation,
        projection,
        camera.near,
        camera.far,
        position,
        extent,
    )
    .and_then(|ray| math::ray_ground_plane(&ray));
    let cursors: Vec<EntityId> = world.query_ids::<(&UiFocus,)>().map(|(id, _)| id).collect();
    for cursor in cursors {
        let consumed = world
            .get::<UiPointerState>(cursor)
            .ok()
            .flatten()
            .is_some_and(|state| state.consumed);
        if consumed {
            continue;
        }
        if let Some(point) = ground
            && let Ok(Some(picks)) = world.get_mut::<GroundPicks>(cursor)
        {
            picks.count += 1;
            picks.last = Some(point);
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
    world.insert(cursor, GroundPicks::default()).unwrap();
    Panels {
        grid,
        cards,
        buttons,
        cursor,
    }
}

// --- Headless demo `main` ------------------------------------------------------------------------

/// A camera above and behind the origin looking down at the ground.
const SCENE: &str = concat!(
    "format: 1\n",
    "seed: 1\n",
    "entities:\n",
    "  - name: camera\n",
    "    components:\n",
    "      Transform:\n",
    "        translation:\n",
    "          - 0.0\n",
    "          - 25.0\n",
    "          - 16.0\n",
    "        rotation:\n",
    "          - -58.0\n",
    "          - 0.0\n",
    "          - 0.0\n",
    "      Camera:\n",
    "        projection:\n",
    "          type: perspective\n",
    "          fov_y_deg: 50.0\n",
);

/// Card 7 (row 1, column 1) at its centre: the grid sits at `[24, 24]` from the top-left corner, the
/// canvas is 1080 tall, so canvas units are pixels at 1920 × 1080 and 2560 × 1080 alike.
pub const CARD_7: [f32; 2] = [
    24.0 + PADDING + (CARD[0] + GAP) + CARD[0] / 2.0,
    24.0 + PADDING + (CARD[1] + GAP) + CARD[1] / 2.0,
];
/// Open ground, below the grid and left of the menu.
pub const GROUND: [f32; 2] = [1100.0, 700.0];

/// One tick of the script: the input events injected before it runs.
pub type Tick = Vec<InputEvent>;

/// A d-pad or face-button tap: pressed for one tick, released the next.
pub fn tap(button: GamepadButton) -> [Tick; 2] {
    [
        vec![InputEvent::GamepadButtonDown { button }],
        vec![InputEvent::GamepadButtonUp { button }],
    ]
}

/// The mouse moved to `position`, held still for one tick.
pub fn move_to(position: [f32; 2]) -> Tick {
    vec![InputEvent::MouseMove { position }]
}

/// A left click at `position`: moved and pressed on one tick, released the next.
pub fn click(position: [f32; 2]) -> [Tick; 2] {
    [
        vec![
            InputEvent::MouseMove { position },
            InputEvent::MouseDown {
                button: MouseButton::Left,
            },
        ],
        vec![InputEvent::MouseUp {
            button: MouseButton::Left,
        }],
    ]
}

/// A press at `from` dragged to `to` and released there.
pub fn drag(from: [f32; 2], to: [f32; 2]) -> Vec<Tick> {
    let [press, _] = click(from);
    vec![
        press,
        move_to(to),
        vec![InputEvent::MouseUp {
            button: MouseButton::Left,
        }],
    ]
}

/// The acceptance script: three d-pad taps across the first row, the mouse onto card 7 and a
/// click, then a click on open ground.
pub fn acceptance() -> Vec<Tick> {
    // The mouse starts parked on open ground so the first tick's focus is the pad's.
    let mut script = vec![move_to(GROUND)];
    for _ in 0..3 {
        script.extend(tap(GamepadButton::DpadRight));
    }
    script.push(move_to(CARD_7));
    script.extend(click(CARD_7));
    script.extend(click(GROUND));
    script
}

/// What one tick left behind.
#[derive(Clone, Debug, PartialEq)]
pub struct Sample {
    pub focused: Option<EntityId>,
    pub activated: Activated,
    pub picks: GroundPicks,
    pub consumed: bool,
    pub hash: u64,
}

/// A scripted run: the panels and one sample per tick.
pub struct Report {
    pub panels: Panels,
    pub samples: Vec<Sample>,
}

/// Builds the game at render extent `extent`, spawns the panels and runs `script` one tick per
/// entry, injecting each tick's events through `input.inject` — the route the window and the
/// editor use.
pub fn run(script: &[Tick], extent: (u32, u32)) -> Result<Report, String> {
    let mut engine = game().build().map_err(|d| d.to_string())?;
    engine.set_render_size(extent.0, extent.1);
    engine
        .load_inline_scene(SCENE)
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
        let consumed = world
            .get::<UiPointerState>(panels.cursor)
            .ok()
            .flatten()
            .is_some_and(|state| state.consumed);
        let activated = world
            .get::<Activated>(panels.cursor)
            .ok()
            .flatten()
            .copied()
            .unwrap_or_default();
        let picks = world
            .get::<GroundPicks>(panels.cursor)
            .ok()
            .flatten()
            .copied()
            .unwrap_or_default();
        let hash = engine.world_hash().map_err(|d| d.to_string())?.as_u64();
        samples.push(Sample {
            focused,
            activated,
            picks,
            consumed,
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
    let report = match run(&acceptance(), (1920, 1080)) {
        Ok(report) => report,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    let named = |item: Option<EntityId>| {
        item.map_or("nothing".to_string(), |item| name(&report.panels, item))
    };
    let mut last = Sample {
        focused: None,
        activated: Activated::default(),
        picks: GroundPicks::default(),
        consumed: false,
        hash: 0,
    };
    for (tick, sample) in report.samples.iter().enumerate() {
        if sample.focused != last.focused {
            println!("tick {tick:2}: focus {}", named(sample.focused));
        }
        if sample.activated.count != last.activated.count {
            println!("tick {tick:2}: activated {}", named(sample.activated.last));
        }
        if sample.picks.count != last.picks.count {
            println!("tick {tick:2}: ground pick at {:?}", sample.picks.last);
        }
        last = sample.clone();
    }
    let end = report.samples.last().cloned().unwrap_or(last);
    println!(
        "activations: {}, ground picks: {}",
        end.activated.count, end.picks.count
    );
    ExitCode::SUCCESS
}
