//! A mouse wheel scrolls a 200-row list, and a wheel over empty screen zooms the world instead:
//! the copyable pattern for wheel scrolling over a clipped `UiLayout` column.
//!
//! The list is a `UiGroup` that clips with a `UiLayout` column of 200 rows, 40 canvas units tall,
//! in a 400-tall box. Nothing scrolls it by hand: `ui_system` builds a `UiPointer` from the input
//! and calls `ui_pointer_step`, which moves `UiLayout.scroll` for a wheel over the list and reports
//! `wheel_consumed`. The background value (a camera zoom stand-in) changes only on a tick where UI
//! did not take the wheel, even when the list is already at its end. Page Down scrolls one page
//! with `ui_scroll_by`.
//!
//! The headless `main` drives a scripted wheel over the engine's real input route and prints the
//! scroll, the rows in view and the background value after each step.
//!
//! ```text
//! cargo run -p ludion --example ui_scroll
//! ```

use ludion::prelude::*;
use std::process::ExitCode;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

// --- The game (copyable) -------------------------------------------------------------------------

pub const ROWS: usize = 200;
/// A row's height and the list box's, in canvas units.
pub const ROW: f32 = 40.0;
pub const VIEW: f32 = 400.0;
/// The most the list scrolls: its content minus its box.
pub const MAX_SCROLL: f32 = ROWS as f32 * ROW - VIEW;
const LIST_OFFSET: [f32; 2] = [100.0, 100.0];

/// Game state on the cursor entity: the world's zoom, moved by a wheel UI did not take.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, Default, PartialEq)]
pub struct Background {
    pub value: f32,
}

pub fn game() -> EngineBuilder {
    Engine::builder()
        .components(|reg| reg.register::<Background>("Background"))
        .system("ui_system", ui_system)
}

/// Routes the wheel to the list, then gives the zoom whatever UI left; Page Down scrolls a page.
fn ui_system(world: &mut World, ctx: &SystemCtx) {
    let Some(input) = world.resource::<InputState>() else {
        return;
    };
    let extent = world
        .resource::<RenderExtent>()
        .map_or((1920, 1080), |extent| extent.size());
    let pointer = UiPointer::from_input(input, extent);
    let page_down = input.was_pressed(Key::PageDown);
    let cursors: Vec<EntityId> = world.query_ids::<(&UiFocus,)>().map(|(id, _)| id).collect();
    let lists: Vec<EntityId> = world
        .query_ids::<(&UiLayout,)>()
        .map(|(id, _)| id)
        .collect();
    for cursor in cursors {
        let result = ui_pointer_step(world, cursor, pointer, ctx.time);
        if !result.wheel_consumed
            && let Ok(Some(background)) = world.get_mut::<Background>(cursor)
        {
            background.value += pointer.wheel[1];
        }
        if page_down {
            for &list in &lists {
                ui_scroll_by(world, list, VIEW);
            }
        }
    }
}

/// The panel's entities.
pub struct Panel {
    pub list: EntityId,
    pub cursor: EntityId,
}

fn spawn_with<C: Component>(world: &mut World, component: C) -> EntityId {
    let id = world.spawn();
    world.insert(id, component).unwrap();
    id
}

/// Spawns the clipped list, its rows and the cursor.
pub fn spawn_panel(world: &mut World) -> Panel {
    let list = spawn_with(
        world,
        UiGroup {
            anchor: Anchor::TopLeft,
            offset: LIST_OFFSET,
            size: [300.0, VIEW],
            clip: UiClipShape::Rect,
            ..UiGroup::default()
        },
    );
    // `wheel_step` keeps its default of 40 canvas units per notch.
    world.insert(list, UiLayout::default()).unwrap();
    for n in 1..=ROWS {
        let row = spawn_with(
            world,
            UiGroup {
                size: [300.0, ROW],
                group: Some(list),
                ..UiGroup::default()
            },
        );
        spawn_with(
            world,
            UiText {
                text: format!("Row {n}"),
                group: Some(row),
                ..UiText::default()
            },
        );
    }
    let cursor = spawn_with(world, UiFocus::default());
    world.insert(cursor, Background::default()).unwrap();
    Panel { list, cursor }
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

/// Over the list, and over empty screen to its right.
pub const OVER_LIST: [f32; 2] = [250.0, 300.0];
pub const EMPTY: [f32; 2] = [1200.0, 600.0];

/// One tick of the script: the input events injected before it runs.
pub type Tick = Vec<InputEvent>;

pub fn move_to(position: [f32; 2]) -> Tick {
    vec![InputEvent::MouseMove { position }]
}

/// A wheel of `[x, y]` notches; negative `y` scrolls the content up.
pub fn wheel(delta: [f32; 2]) -> Tick {
    vec![InputEvent::MouseWheel { delta }]
}

pub fn page_down() -> Tick {
    vec![
        InputEvent::KeyDown { key: Key::PageDown },
        InputEvent::KeyUp { key: Key::PageDown },
    ]
}

/// The scripted run: a notch, a fractional notch, a long wheel to the end and past it, the wheel
/// over empty screen, then a page by key.
pub fn script() -> Vec<(&'static str, Tick)> {
    vec![
        ("hover the list", move_to(OVER_LIST)),
        ("wheel down 1", wheel([0.0, -1.0])),
        ("wheel down 0.25", wheel([0.0, -0.25])),
        ("wheel down 500", wheel([0.0, -500.0])),
        ("wheel down 3, at the end", wheel([0.0, -3.0])),
        ("wheel up 2", wheel([0.0, 2.0])),
        ("hover empty screen", move_to(EMPTY)),
        ("wheel down 2, off the list", wheel([0.0, -2.0])),
        ("hover the list", move_to(OVER_LIST)),
        ("wheel up 100", wheel([0.0, 100.0])),
        ("page down", page_down()),
    ]
}

/// What one tick left behind.
#[derive(Clone, Debug, PartialEq)]
pub struct Sample {
    pub label: &'static str,
    pub scroll: f32,
    /// The 1-based first and last rows at least partly in view.
    pub rows: (usize, usize),
    pub background: f32,
    pub wheel_consumed: bool,
    pub hash: u64,
}

/// Builds the game, spawns the panel and runs `script`, one tick per entry, injecting events through
/// `input.inject` — the route the window and the editor use.
pub fn run(script: &[(&'static str, Tick)]) -> Result<(Panel, Vec<Sample>), String> {
    let mut engine = game().build().map_err(|d| d.to_string())?;
    engine.set_render_size(1920, 1080);
    engine
        .load_inline_scene(SCENE)
        .map_err(|ds| format!("{ds:?}"))?;
    let panel = spawn_panel(engine.world_mut());
    let mut samples = Vec::new();
    for (label, events) in script {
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
        let scroll = world
            .get::<UiLayout>(panel.list)
            .ok()
            .flatten()
            .map_or(0.0, |layout| layout.scroll);
        let consumed = world
            .get::<UiPointerState>(panel.cursor)
            .ok()
            .flatten()
            .is_some_and(|state| state.wheel_consumed);
        let background = world
            .get::<Background>(panel.cursor)
            .ok()
            .flatten()
            .map_or(0.0, |b| b.value);
        let first = (scroll / ROW).floor() as usize + 1;
        let last = (((scroll + VIEW) / ROW).ceil() as usize).min(ROWS);
        let hash = engine.world_hash().map_err(|d| d.to_string())?.as_u64();
        samples.push(Sample {
            label,
            scroll,
            rows: (first, last),
            background,
            wheel_consumed: consumed,
            hash,
        });
    }
    Ok((panel, samples))
}

fn main() -> ExitCode {
    let (_, samples) = match run(&script()) {
        Ok(run) => run,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    for (tick, s) in samples.iter().enumerate() {
        println!(
            "tick {tick:2}: {:<28} scroll {:7.1}  rows {:3}..{:3}  background {:5.2}  wheel taken by UI: {}",
            s.label, s.scroll, s.rows.0, s.rows.1, s.background, s.wheel_consumed
        );
    }
    ExitCode::SUCCESS
}
