//! A palette of verb tiles dragged onto a timeline strip or onto the ground: the copyable pattern
//! for drag and drop over UI panels.
//!
//! The palette is a row of three `UiFocusable` tiles, each a `UiDraggable` naming its verb and one
//! shared hidden ghost `UiGroup`. The strip is a row of four cells, each a `UiDropTarget` that
//! accepts only `wait`. Two systems run, UI first. `ui_system` calls `ui_pointer_step` and acts on
//! its `drop`: onto a cell it writes the verb into the `Strip`, onto open screen it picks the ground
//! under the release (`math::camera_ray` onto `y = 0`), onto any other UI it does nothing; the cell
//! under a live drag is recoloured from `UiPointerState.drop_hover`. `ground_pick_system` runs after
//! it and records left presses and releases UI did not take, so a drop is never also a ground click.
//!
//! The headless `main` drives a scripted mouse over the engine's real input route — `wait` onto
//! cell 2, `shoot` onto the strip, `shoot` onto open ground — and prints each drop.
//!
//! ```text
//! cargo run -p ludion --example ui_drag_drop
//! ```

use ludion::prelude::*;
use std::process::ExitCode;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

// --- The game (copyable) -------------------------------------------------------------------------

/// The palette's verbs, in tile order.
pub const VERBS: [&str; 3] = ["shoot", "melee", "wait"];
/// A tile's and a cell's size.
const TILE: [f32; 2] = [140.0, 80.0];
const GAP: f32 = 8.0;
const PADDING: f32 = 12.0;
const PALETTE_AT: [f32; 2] = [24.0, 24.0];
const STRIP_AT: [f32; 2] = [24.0, 160.0];
const VERB: [f32; 4] = [0.3, 0.5, 0.9, 1.0];
const EMPTY: [f32; 4] = [0.12, 0.14, 0.2, 0.9];
const FILLED: [f32; 4] = [0.2, 0.6, 0.35, 1.0];
const HOVERED: [f32; 4] = [0.95, 0.75, 0.2, 1.0];

/// Game state on the strip: the verb each cell holds. A cell's index is its `UiSlot.order`.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, Default, PartialEq)]
pub struct Strip {
    pub cells: Vec<Option<String>>,
}

/// Game state on the cursor entity: the verbs dropped on the ground, and the last one with its
/// ground point `[x, z]`.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, Default, PartialEq)]
pub struct GroundDrops {
    pub count: u32,
    pub last_payload: Option<String>,
    pub last_point: Option<[f32; 2]>,
}

/// Game state on the cursor entity: how many left presses reached the ground, the last one's
/// ground point `[x, z]`, and how many left releases reached it.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, Default, PartialEq)]
pub struct GroundPicks {
    pub count: u32,
    pub last: Option<[f32; 2]>,
    pub releases: u32,
}

pub fn game() -> EngineBuilder {
    Engine::builder()
        .components(|reg| {
            reg.register::<Strip>("Strip")?;
            reg.register::<GroundDrops>("GroundDrops")?;
            reg.register::<GroundPicks>("GroundPicks")
        })
        // UI first: the ground pick reads the `consumed` flag the UI step wrote this tick.
        .system("ui_system", ui_system)
        .system("ground_pick_system", ground_pick_system)
}

/// Routes the mouse to every cursor for this tick, places what was dropped and colours the cells.
fn ui_system(world: &mut World, ctx: &SystemCtx) {
    // Copy the intent out so the input borrow ends before the step writes the world.
    let Some(input) = world.resource::<InputState>() else {
        return;
    };
    let extent = render_extent(world);
    let pointer = UiPointer::from_input(input, extent);
    let cursors: Vec<EntityId> = world.query_ids::<(&UiFocus,)>().map(|(id, _)| id).collect();
    for cursor in cursors {
        if let Some(drop) = ui_pointer_step(world, cursor, pointer, ctx.time).drop {
            match drop.target {
                Some(cell) => fill(world, cell, drop.payload),
                // No target and no UI under the release: the drop is the world's.
                None if !drop.over_ui => {
                    if let Some(point) = ground_at(world, drop.position, extent)
                        && let Ok(Some(drops)) = world.get_mut::<GroundDrops>(cursor)
                    {
                        drops.count += 1;
                        drops.last_payload = Some(drop.payload);
                        drops.last_point = Some(point);
                    }
                }
                // UI that does not take this verb: nothing happens.
                None => {}
            }
        }
        let hover = get::<UiPointerState>(world, cursor).and_then(|state| state.drop_hover);
        restyle(world, hover);
    }
}

/// Records the left presses and releases that meet the ground — unless UI took the pointer.
fn ground_pick_system(world: &mut World, _ctx: &SystemCtx) {
    let Some(input) = world.resource::<InputState>() else {
        return;
    };
    let pressed = input.mouse().was_pressed(MouseButton::Left);
    let released = input.mouse().was_released(MouseButton::Left);
    if !pressed && !released {
        return;
    }
    let position = input.mouse().position();
    let extent = render_extent(world);
    let ground = ground_at(world, position, extent);
    let cursors: Vec<EntityId> = world.query_ids::<(&UiFocus,)>().map(|(id, _)| id).collect();
    for cursor in cursors {
        if get::<UiPointerState>(world, cursor).is_some_and(|state| state.consumed) {
            continue;
        }
        if let Some(point) = ground
            && let Ok(Some(picks)) = world.get_mut::<GroundPicks>(cursor)
        {
            if pressed {
                picks.count += 1;
                picks.last = Some(point);
            }
            picks.releases += u32::from(released);
        }
    }
}

fn get<C: Component>(world: &World, id: EntityId) -> Option<&C> {
    world.get::<C>(id).ok().flatten()
}

fn render_extent(world: &World) -> (u32, u32) {
    world
        .resource::<RenderExtent>()
        .map_or((1920, 1080), |extent| extent.size())
}

/// The ground point `[x, z]` under the render pixel `position`.
fn ground_at(world: &mut World, position: [f32; 2], extent: (u32, u32)) -> Option<[f32; 2]> {
    let (camera, eye) = world.query::<(&Camera, &Transform)>().next()?;
    let projection = match camera.projection {
        Projection::Perspective { fov_y_deg } => math::Projection::Perspective { fov_y_deg },
        Projection::Orthographic { height, .. } => math::Projection::Orthographic { height },
    };
    let ray = math::camera_ray(
        eye.translation,
        eye.rotation,
        projection,
        camera.near,
        camera.far,
        position,
        extent,
    )?;
    math::ray_ground_plane(&ray)
}

/// The strip a cell sits in, and the cell's index in it.
fn place_of(world: &World, cell: EntityId) -> Option<(EntityId, usize)> {
    let strip = get::<UiRect>(world, cell)?.group?;
    Some((strip, get::<UiSlot>(world, cell)?.order as usize))
}

/// Writes `verb` into the strip cell `cell`.
fn fill(world: &mut World, cell: EntityId, verb: String) {
    if let Some((strip, index)) = place_of(world, cell)
        && let Ok(Some(strip)) = world.get_mut::<Strip>(strip)
        && let Some(held) = strip.cells.get_mut(index)
    {
        *held = Some(verb);
    }
}

/// Colours each cell by what it holds, and the one a live drag would drop into.
fn restyle(world: &mut World, hover: Option<EntityId>) {
    let cells: Vec<EntityId> = world
        .query_ids::<(&UiDropTarget,)>()
        .map(|(id, _)| id)
        .collect();
    for cell in cells {
        let filled = place_of(world, cell).is_some_and(|(strip, index)| {
            get::<Strip>(world, strip).is_some_and(|s| matches!(s.cells.get(index), Some(Some(_))))
        });
        let color = match (hover == Some(cell), filled) {
            (true, _) => HOVERED,
            (false, true) => FILLED,
            (false, false) => EMPTY,
        };
        // Written only on change, so an idle strip leaves the world hash alone.
        if get::<UiRect>(world, cell).is_some_and(|rect| rect.color != color)
            && let Ok(Some(rect)) = world.get_mut::<UiRect>(cell)
        {
            rect.color = color;
        }
    }
}

/// The panels' entities.
pub struct Panels {
    pub tiles: Vec<EntityId>,
    pub strip: EntityId,
    pub cells: Vec<EntityId>,
    pub ghost: EntityId,
    pub cursor: EntityId,
}

fn spawn_with<C: Component>(world: &mut World, component: C) -> EntityId {
    let id = world.spawn();
    world.insert(id, component).unwrap();
    id
}

/// A panel at `offset` from the top-left corner, sized to its row of children.
fn spawn_row(world: &mut World, offset: [f32; 2]) -> EntityId {
    let panel = spawn_with(
        world,
        UiGroup {
            anchor: Anchor::TopLeft,
            offset,
            ..UiGroup::default()
        },
    );
    world
        .insert(
            panel,
            UiLayout {
                direction: UiLayoutDirection::Row,
                gap: GAP,
                padding: PADDING,
                fit: UiLayoutFit::Both,
                ..UiLayout::default()
            },
        )
        .unwrap();
    panel
}

/// Spawns the palette, the strip, the ghost and the cursor.
pub fn spawn_panels(world: &mut World) -> Panels {
    // One ghost for every tile: top-level, hidden until the engine shows it under the pointer.
    let ghost = spawn_with(
        world,
        UiGroup {
            size: TILE,
            visible: false,
            ..UiGroup::default()
        },
    );
    spawn_with(
        world,
        UiRect {
            color: [0.3, 0.5, 0.9, 0.6],
            fill_group: true,
            group: Some(ghost),
            order: 10,
            ..UiRect::default()
        },
    );

    let palette = spawn_row(world, PALETTE_AT);
    world.insert(palette, UiFocusGroup::default()).unwrap();
    let tiles = VERBS
        .iter()
        .map(|&verb| {
            let tile = spawn_with(
                world,
                UiRect {
                    size: TILE,
                    color: VERB,
                    group: Some(palette),
                    ..UiRect::default()
                },
            );
            world.insert(tile, UiFocusable {}).unwrap();
            world
                .insert(
                    tile,
                    UiDraggable {
                        payload: verb.to_string(),
                        threshold: 8.0,
                        ghost: Some(ghost),
                    },
                )
                .unwrap();
            tile
        })
        .collect();

    let strip = spawn_row(world, STRIP_AT);
    world
        .insert(
            strip,
            Strip {
                cells: vec![None; 4],
            },
        )
        .unwrap();
    let cells = (0..4)
        .map(|order| {
            let cell = spawn_with(
                world,
                UiRect {
                    size: TILE,
                    color: EMPTY,
                    group: Some(strip),
                    ..UiRect::default()
                },
            );
            world.insert(cell, UiSlot { order, grow: 0.0 }).unwrap();
            world
                .insert(
                    cell,
                    UiDropTarget {
                        accepts: vec!["wait".to_string()],
                    },
                )
                .unwrap();
            cell
        })
        .collect();

    let cursor = spawn_with(world, UiFocus::default());
    world.insert(cursor, GroundDrops::default()).unwrap();
    world.insert(cursor, GroundPicks::default()).unwrap();
    Panels {
        tiles,
        strip,
        cells,
        ghost,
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

/// The centre of the `k`-th box of a row panel at `at`. The canvas is 1080 tall, so canvas units
/// are pixels at 1920 × 1080.
const fn centre(at: [f32; 2], k: usize) -> [f32; 2] {
    [
        at[0] + PADDING + k as f32 * (TILE[0] + GAP) + TILE[0] / 2.0,
        at[1] + PADDING + TILE[1] / 2.0,
    ]
}

/// The centre of palette tile `k`.
pub const fn tile(k: usize) -> [f32; 2] {
    centre(PALETTE_AT, k)
}

/// The centre of strip cell `k`.
pub const fn cell(k: usize) -> [f32; 2] {
    centre(STRIP_AT, k)
}

/// Open ground, clear of both panels.
pub const GROUND: [f32; 2] = [1100.0, 700.0];

/// One tick of the script: the input events injected before it runs.
pub type Tick = Vec<InputEvent>;

/// The mouse moved to `position`, held still for one tick.
pub fn move_to(position: [f32; 2]) -> Tick {
    vec![InputEvent::MouseMove { position }]
}

/// The left button pressed at `position`.
pub fn press(position: [f32; 2]) -> Tick {
    vec![
        InputEvent::MouseMove { position },
        InputEvent::MouseDown {
            button: MouseButton::Left,
        },
    ]
}

/// A press at `from`, held through `via` and `to`, and released at `to`.
pub fn drag(from: [f32; 2], via: [f32; 2], to: [f32; 2]) -> [Tick; 4] {
    [
        press(from),
        move_to(via),
        move_to(to),
        vec![InputEvent::MouseUp {
            button: MouseButton::Left,
        }],
    ]
}

/// The acceptance script: `wait` onto cell 2, `shoot` onto the strip (refused) and `shoot` onto
/// open ground.
pub fn acceptance() -> Vec<Tick> {
    let via = [600.0, 140.0];
    [
        drag(tile(2), via, cell(2)),
        drag(tile(0), via, cell(0)),
        drag(tile(0), via, GROUND),
    ]
    .concat()
}

/// What one tick left behind.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sample {
    /// The tile being dragged.
    pub dragging: Option<EntityId>,
    pub ghost_visible: bool,
    pub cells: Vec<Option<String>>,
    pub drops: GroundDrops,
    pub picks: GroundPicks,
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
        let hash = engine.world_hash().map_err(|d| d.to_string())?.as_u64();
        let world = engine.world();
        let cursor = panels.cursor;
        samples.push(Sample {
            dragging: get::<UiPointerState>(world, cursor)
                .filter(|state| state.dragging)
                .and_then(|state| state.drag_source),
            ghost_visible: get::<UiGroup>(world, panels.ghost).is_some_and(|g| g.visible),
            cells: get::<Strip>(world, panels.strip).map_or_else(Vec::new, |s| s.cells.clone()),
            drops: get::<GroundDrops>(world, cursor)
                .cloned()
                .unwrap_or_default(),
            picks: get::<GroundPicks>(world, cursor)
                .copied()
                .unwrap_or_default(),
            hash,
        });
    }
    Ok(Report { panels, samples })
}

fn main() -> ExitCode {
    let report = match run(&acceptance(), (1920, 1080)) {
        Ok(report) => report,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    for (tick, pair) in report.samples.windows(2).enumerate() {
        let [before, after] = pair else { continue };
        // A drag that ended this tick was dropped.
        let Some(source) = before.dragging.filter(|_| after.dragging.is_none()) else {
            continue;
        };
        let verb = report
            .panels
            .tiles
            .iter()
            .position(|&t| t == source)
            .map_or("?", |k| VERBS[k]);
        let landed =
            if let Some(k) = (0..after.cells.len()).find(|&k| after.cells[k] != before.cells[k]) {
                format!("into cell {k}")
            } else if after.drops.count != before.drops.count {
                format!("on the ground at {:?}", after.drops.last_point)
            } else {
                "refused".to_string()
            };
        println!("tick {:2}: dropped {verb} {landed}", tick + 1);
    }
    if let Some(end) = report.samples.last() {
        println!(
            "strip: {:?}, ground drops: {}, ground picks: {}",
            end.cells, end.drops.count, end.picks.count
        );
    }
    ExitCode::SUCCESS
}
